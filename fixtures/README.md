# Test fixtures

Small, real inputs for Devils Lake State Park, WI, so tests run offline and
deterministically. Refresh the snapshot with `scripts/fetch_fixtures.sh`. The
OpenBeta root matches `areas/devils_lake.toml`.

| File | Source | License | Notes |
| --- | --- | --- | --- |
| `openbeta/devils_lake.json` | [OpenBeta](https://openbeta.io) GraphQL API | CC0-1.0 | Raw `area` responses keyed by UUID, same query as climbid's `openbeta_export.py`. `fetched_at` records the snapshot time |
| `openbeta/devils_lake.python.db` | climbid's `tools/openbeta_export.py` (commit `ec79b84`) run offline on the snapshot by `scripts/python_reference_db.py` | CC0-1.0 | Parity reference: the Rust ingest must produce the same database (`tests/parity.rs`). Regenerate after refreshing the snapshot |
