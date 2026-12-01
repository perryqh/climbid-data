#!/usr/bin/env python3
"""Render a pack's trail graph and approaches to SVG, for spot checks.

Draws trails (brown), roads (grey), best approaches (blue), parking (blue
squares) and areas (green with an approach, red without). Standard library
only. Open the SVG in a browser; on macOS `qlmanage -t -s 1600 -o . out.svg`
makes a PNG.

Usage:
    python3 scripts/render_approaches.py <pack.db> <approaches.geojson> <out.svg> \\
        [south,west,north,east]      (default: the extent of the trail graph)
"""
import json
import math
import sqlite3
import sys

WIDTH = 1600
TRAILS = {"path", "footway", "steps", "track", "bridleway", "pedestrian"}


def decode(s):
    """Google polyline, precision 5."""
    pts, lat, lon, i = [], 0, 0, 0
    while i < len(s):
        vals = []
        for _ in range(2):
            result = shift = 0
            while True:
                b = ord(s[i]) - 63
                i += 1
                result |= (b & 0x1F) << shift
                shift += 5
                if b < 0x20:
                    break
            vals.append(~(result >> 1) if result & 1 else result >> 1)
        lat += vals[0]
        lon += vals[1]
        pts.append((lat / 1e5, lon / 1e5))
    return pts


def main():
    if len(sys.argv) not in (4, 5):
        sys.exit(__doc__)
    db_path, gj_path, out = sys.argv[1:4]
    conn = sqlite3.connect(db_path)
    edges = [(hw, decode(g)) for hw, g in conn.execute("SELECT highway, geometry FROM trail_edges")]
    if len(sys.argv) == 5:
        south, west, north, east = map(float, sys.argv[4].split(","))
    else:
        lats = [p[0] for _, pts in edges for p in pts]
        lons = [p[1] for _, pts in edges for p in pts]
        south, west, north, east = min(lats), min(lons), max(lats), max(lons)
    # Equal meters per pixel on both axes.
    cos_lat = math.cos(math.radians((south + north) / 2))
    height = int(WIDTH * (north - south) / ((east - west) * cos_lat))

    def xy(lat, lon):
        return (lon - west) / (east - west) * WIDTH, (north - lat) / (north - south) * height

    def poly(points, color, width, opacity=1.0):
        coords = " ".join("%.1f,%.1f" % xy(*p) for p in points)
        return (f'<polyline points="{coords}" fill="none" stroke="{color}" '
                f'stroke-width="{width}" stroke-opacity="{opacity}"/>')

    svg = [f'<svg xmlns="http://www.w3.org/2000/svg" width="{WIDTH}" height="{height}">',
           '<rect width="100%" height="100%" fill="white"/>']
    for hw, pts in edges:
        trail = hw in TRAILS
        svg.append(poly(pts, "#7a5c2e" if trail else "#bbbbbb", 2 if trail else 1.5))

    features = json.load(open(gj_path, encoding="utf-8"))["features"]
    for f in features:
        p = f["properties"]
        if p["kind"] == "approach" and p["rank"] == 1:
            pts = [(lat, lon) for lon, lat in f["geometry"]["coordinates"]]
            svg.append(poly(pts, "#1f77b4", 2.2, 0.55))
    for f in features:
        p, g = f["properties"], f["geometry"]
        if g["type"] != "Point":
            continue
        x, y = xy(g["coordinates"][1], g["coordinates"][0])
        if p["kind"] == "parking":
            svg.append(f'<rect x="{x - 4.5:.1f}" y="{y - 4.5:.1f}" width="9" height="9" '
                       'fill="#2a4bd7" stroke="white"/>')
        else:
            color = "#2ca02c" if p["status"] == "ok" else "#d62728"
            svg.append(f'<circle cx="{x:.1f}" cy="{y:.1f}" r="3.5" fill="{color}" '
                       'stroke="white" stroke-width="0.8"/>')
    svg.append("</svg>")
    with open(out, "w", encoding="utf-8") as fh:
        fh.write("\n".join(svg))
    print(f"wrote {out} ({WIDTH}x{height})")


if __name__ == "__main__":
    main()
