# Test fixtures

Small, real inputs for Devils Lake State Park, WI, so tests run offline and
deterministically. Refresh the snapshot with `scripts/fetch_fixtures.sh`. The
OpenBeta root matches `areas/devils_lake.toml`.

| File | Source | License | Notes |
| --- | --- | --- | --- |
| `openbeta/devils_lake.json` | [OpenBeta](https://openbeta.io) GraphQL API | CC0-1.0 | Raw `area` responses keyed by UUID, written by `climbid-data snapshot`. `fetched_at` records the snapshot time |
| `openbeta/devils_lake.python.db` | The retired app's Python exporter (climbid `tools/openbeta_export.py`, commit `ec79b84`) run offline on the snapshot | CC0-1.0 | Frozen parity reference: the Rust ingest must write the same `area`, `climb` and `pack_meta` rows (`tests/parity.rs`). Nothing regenerates it, so a snapshot refresh deletes the parity test and this file |
