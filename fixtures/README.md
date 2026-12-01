# Test fixtures

Small, real inputs for Devils Lake State Park, WI, so tests run offline and
deterministically. Refresh them with `scripts/fetch_fixtures.sh` (all) or
`scripts/fetch_fixtures.sh openbeta|dem|osm` (one). The bbox and OpenBeta root
match `areas/devils_lake.toml`.

| File | Source | License | Notes |
| --- | --- | --- | --- |
| `openbeta/devils_lake.json` | [OpenBeta](https://openbeta.io) GraphQL API | CC0-1.0 | Raw `area` responses keyed by UUID, same query as crag-map's `openbeta_export.py`. `fetched_at` records the snapshot time |
| `openbeta/devils_lake.python.db` | crag-map's `tools/openbeta_export.py` (commit `ec79b84`) run offline on the snapshot by `scripts/python_reference_db.py` | CC0-1.0 | Parity reference: the Rust ingest must produce the same database (`tests/parity.rs`). Regenerate after refreshing the snapshot |
| `dem/devils_lake.tif` | [USGS 3DEP](https://www.usgs.gov/3d-elevation-program) ImageServer `exportImage` | Public domain | 1100 x 550 float32 GeoTIFF, EPSG:4326, 0.0001 deg pixels (about 8 m x 11 m), elevation in meters |
| `osm/devils_lake.osm.pbf` | [Overpass API](https://overpass-api.de/): everything in the bbox plus complete ways and relation members, converted with `osmium sort` | [ODbL 1.0](https://opendatacommons.org/licenses/odbl/), © OpenStreetMap contributors | Needs `osmium` (`brew install osmium-tool`) to regenerate |

`cache/` is gitignored. It holds the raw Overpass XML and, after
`scripts/fetch_fixtures.sh state`, the full Geofabrik Wisconsin extract (about
300 MB) used for benchmarks.
