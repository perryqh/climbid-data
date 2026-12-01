#!/usr/bin/env python3
"""Serve the demo site locally, with HTTP Range support.

PMTiles basemaps are read with range requests, which Python's built-in
`http.server` doesn't support, so the demo won't load through it.

Usage: python3 scripts/serve_demo.py [site-dir] [port]   (default: site 8000)
"""
import os
import re
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer


class RangeHandler(SimpleHTTPRequestHandler):
    def send_head(self):
        path = self.translate_path(self.path)
        rng = self.headers.get("Range")
        match = re.match(r"bytes=(\d+)-(\d*)$", rng or "")
        if not match or not os.path.isfile(path):
            return super().send_head()
        size = os.path.getsize(path)
        start = int(match.group(1))
        end = min(int(match.group(2)) if match.group(2) else size - 1, size - 1)
        if start > end:
            self.send_error(416, "Range Not Satisfiable")
            return None
        f = open(path, "rb")
        f.seek(start)
        self.send_response(206)
        self.send_header("Content-Type", self.guess_type(path))
        self.send_header("Content-Range", f"bytes {start}-{end}/{size}")
        self.send_header("Content-Length", str(end - start + 1))
        self.send_header("Accept-Ranges", "bytes")
        self.end_headers()
        self._remaining = end - start + 1
        return f

    def copyfile(self, source, outputfile):
        remaining = getattr(self, "_remaining", None)
        if remaining is None:
            return super().copyfile(source, outputfile)
        outputfile.write(source.read(remaining))
        self._remaining = None


def main():
    site = sys.argv[1] if len(sys.argv) > 1 else "site"
    port = int(sys.argv[2]) if len(sys.argv) > 2 else 8000
    os.chdir(site)
    print(f"serving {site} at http://127.0.0.1:{port}")
    ThreadingHTTPServer(("127.0.0.1", port), RangeHandler).serve_forever()


if __name__ == "__main__":
    main()
