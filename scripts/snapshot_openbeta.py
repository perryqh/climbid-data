#!/usr/bin/env python3
"""Snapshot an OpenBeta area tree as raw GraphQL responses, one entry per area.

This is a test fixture, not the real ingest (that's M1, in Rust). It uses the
same query as climbid's tools/openbeta_export.py so the Rust port can be
checked against identical input, offline.

Usage:
    python3 scripts/snapshot_openbeta.py <root-uuid> <output.json>
"""
import json
import sys
import time
import urllib.error
import urllib.request
from datetime import datetime, timezone

API_URL = "https://api.openbeta.io/"
THROTTLE_SECONDS = 0.2
USER_AGENT = "climbid-data-fixtures/0.1"

QUERY = """
query AreaTree($uuid: ID!) {
  area(uuid: $uuid) {
    uuid
    areaName
    totalClimbs
    metadata { lat lng mp_id }
    climbs {
      uuid
      name
      grades { yds }
      type { trad sport bouldering tr aid mixed }
      safety
      content { description }
      metadata { leftRightIndex mp_id }
    }
    children { uuid }
  }
}
"""


def query_area(uuid, retries=6):
    payload = json.dumps({"query": QUERY, "variables": {"uuid": uuid}}).encode("utf-8")
    req = urllib.request.Request(
        API_URL,
        data=payload,
        headers={"Content-Type": "application/json", "User-Agent": USER_AGENT},
    )
    last_err = None
    for attempt in range(retries):
        try:
            with urllib.request.urlopen(req, timeout=60) as resp:
                body = json.loads(resp.read().decode("utf-8"))
            if "errors" in body:
                raise RuntimeError(f"GraphQL error for {uuid}: {body['errors']}")
            return body["data"]["area"]
        # OSError covers HTTPError/URLError and, on Python 3.9, socket.timeout
        # (which only became an alias of TimeoutError in 3.10).
        except OSError as e:
            last_err = e
            wait = 2 ** attempt
            print(f"  retrying {uuid} after {e}; sleeping {wait}s", file=sys.stderr)
            time.sleep(wait)
    raise RuntimeError(f"giving up on {uuid} after {retries} attempts: {last_err}")


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    root, out_path = sys.argv[1], sys.argv[2]

    areas = {}
    queue = [root]
    while queue:
        uuid = queue.pop(0)
        if uuid in areas:
            continue
        area = query_area(uuid)
        if area is None:
            sys.exit(f"area {uuid} not found")
        areas[uuid] = area
        queue.extend(child["uuid"] for child in area["children"])
        print(f"{len(areas):4d}  {area['areaName']}", file=sys.stderr)
        time.sleep(THROTTLE_SECONDS)

    snapshot = {
        "source": API_URL,
        "license": "CC0-1.0",
        "fetched_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "root": root,
        "areas": areas,
    }
    with open(out_path, "w", encoding="utf-8") as f:
        # Sorted keys + indentation so refreshes produce readable diffs.
        json.dump(snapshot, f, indent=1, sort_keys=True, ensure_ascii=False)
        f.write("\n")
    climbs = sum(len(a["climbs"]) for a in areas.values())
    print(f"wrote {len(areas)} areas, {climbs} climbs to {out_path}", file=sys.stderr)


if __name__ == "__main__":
    main()
