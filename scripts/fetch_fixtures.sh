#!/usr/bin/env bash
# Fetch (or refresh) the Devils Lake OpenBeta snapshot under fixtures/.
#
#   fixtures/openbeta/devils_lake.json   OpenBeta area tree snapshot (CC0)
#
# Refreshing it breaks tests/parity.rs, whose Python reference can't be
# regenerated any more: delete that test and fixtures/openbeta/devils_lake.python.db
# in the same PR (see fixtures/README.md).
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p fixtures/openbeta
echo "==> OpenBeta snapshot"
cargo run --release --locked -p climbid-data -- snapshot areas/devils_lake.toml \
  -o fixtures/openbeta/devils_lake.json
