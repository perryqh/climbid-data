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

> Status: early. The workspace, area configs and test fixtures are in place;
> OpenBeta ingest, approach routing and pack output are next.

## Layout

| Path | What |
| --- | --- |
| `crates/crag-pack-core` | Library: all pipeline logic |
| `crates/crag-pack` | CLI over the library |
| `areas/` | One TOML config per area (OpenBeta root, bbox, raster zooms) |
| `fixtures/` | Small real inputs for offline tests, see [fixtures/README.md](fixtures/README.md) |
| `scripts/` | Fixture fetching |

## Usage

```sh
cargo run -p crag-pack -- check-config areas/devils_lake.toml
```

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
