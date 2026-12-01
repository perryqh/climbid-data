#!/usr/bin/env python3
"""Build the parity reference DB by running crag-map's real exporter offline.

Imports crag-map's tools/openbeta_export.py unchanged and swaps its network
call for a lookup in an OpenBeta snapshot, so the Python and Rust exporters
read identical input. The Rust parity test compares its output to this DB
row for row.

Usage:
    python3 scripts/python_reference_db.py <crag-map/tools> <snapshot.json> <out.db>

Example:
    python3 scripts/python_reference_db.py ../crag-map/tools \\
        fixtures/openbeta/devils_lake.json fixtures/openbeta/devils_lake.python.db
"""
import io
import json
import os
import sys
from contextlib import redirect_stdout


def main():
    if len(sys.argv) != 4:
        sys.exit(__doc__)
    tools_dir, snapshot_path, out_path = sys.argv[1:]

    sys.path.insert(0, os.path.abspath(tools_dir))
    import openbeta_export as exporter  # noqa: E402  (path set just above)

    with open(snapshot_path, encoding="utf-8") as f:
        snapshot = json.load(f)
    areas = snapshot["areas"]

    def from_snapshot(uuid, retries=4):
        return areas[uuid]

    exporter.query_openbeta = from_snapshot
    exporter.THROTTLE_SECONDS = 0

    rows_area, rows_climb, max_depth = [], [], [0]
    with redirect_stdout(io.StringIO()):  # the walk prints the whole tree
        exporter.walk(snapshot["root"], None, 0, rows_area, rows_climb, max_depth)
    if os.path.exists(out_path):
        os.remove(out_path)
    exporter.build_db(out_path, rows_area, rows_climb, max_depth[0])
    print(f"wrote {len(rows_area)} areas, {len(rows_climb)} climbs to {out_path}")


if __name__ == "__main__":
    main()
