# crag-pack

Build offline climbing packs from open data: climbs from
[OpenBeta](https://openbeta.io), trails and parking from
[OpenStreetMap](https://www.openstreetmap.org), elevation from
[USGS 3DEP](https://www.usgs.gov/3d-elevation-program), and NAIP / USGS
imagery. A pack contains a raster basemap (PMTiles), a SQLite database of
climbs, a routable trail graph, and precomputed approach routes from parking
to every crag.

Built to feed [Crag Atlas](https://github.com/perryqh/crag-map), an offline
Android climbing map.

> Status: early. OpenBeta ingest works and matches crag-map's Python exporter
> row for row; approach routing and tile packing are next.

## Layout

| Path | What |
| --- | --- |
| `crates/crag-pack-core` | Library: all pipeline logic |
| `crates/crag-pack` | CLI over the library |
| `areas/` | One TOML config per area (OpenBeta root, bbox, raster zooms) |
| `fixtures/` | Small real inputs for offline tests, see [fixtures/README.md](fixtures/README.md) |
| `scripts/` | Fixture fetching and the Python parity reference |

## Usage

```sh
# Validate an area config
crag-pack check-config areas/devils_lake.toml

# Walk the area's OpenBeta tree and write areas + climbs to a pack database.
# Responses are cached under .crag-pack-cache/openbeta, so reruns are fast
# and don't hit the API.
crag-pack openbeta areas/devils_lake.toml -o devils_lake.db

# Build without the network: from the cache only, or from a snapshot file
crag-pack openbeta areas/devils_lake.toml -o devils_lake.db --offline
crag-pack openbeta areas/devils_lake.toml -o devils_lake.db \
    --snapshot fixtures/openbeta/devils_lake.json
```

`pack.db` uses the same `area` / `climb` / `climb_fts` / `pack_meta` schema as
Crag Atlas's Room database, so the app can use it as-is.

## Development

Git hooks are managed by [rusty-hook](https://github.com/swellaby/rusty-hook): the first
`cargo test` installs a pre-commit hook that runs fmt, clippy and the tests (see
`.rusty-hook.toml`).

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
scripts/fetch_fixtures.sh        # refresh fixtures (needs network, osmium for OSM)
```

## License

Code: MIT or Apache-2.0, at your option. Data in packs and fixtures keeps its
source license: OpenBeta is CC0, USGS data is public domain, and OpenStreetMap
data is ODbL (© OpenStreetMap contributors).
