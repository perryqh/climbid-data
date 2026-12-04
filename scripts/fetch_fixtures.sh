#!/usr/bin/env bash
# Fetch (or refresh) the Devils Lake OpenBeta snapshot under fixtures/.
#
#   fixtures/openbeta/devils_lake.json   OpenBeta area tree snapshot (CC0)
#
# After refreshing, regenerate the parity reference with
# scripts/python_reference_db.py (see fixtures/README.md).
#
# The root below must match areas/devils_lake.toml.
set -euo pipefail

ROOT_UUID="bf4481e8-d698-5b5f-a46d-81f807c26d7d"

cd "$(dirname "$0")/.."
mkdir -p fixtures/openbeta
echo "==> OpenBeta snapshot"
python3 scripts/snapshot_openbeta.py "$ROOT_UUID" fixtures/openbeta/devils_lake.json
