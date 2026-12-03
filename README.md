# climbid-data

Build offline climbing packs from open data: climbs from
[OpenBeta](https://openbeta.io), trails and parking from
[OpenStreetMap](https://www.openstreetmap.org), elevation from
[USGS 3DEP](https://www.usgs.gov/3d-elevation-program), and NAIP / USGS
imagery. A pack contains a raster basemap (PMTiles), a SQLite database of
climbs, a routable trail graph, and precomputed approach routes from parking
to every crag.

Built to feed [ClimbID](https://github.com/perryqh/climbid), an offline
Android climbing map.

**[Live demo →](https://hertler.org/climbid-data/)** Click any crag at
Devils Lake to see its approach from parking: walking time, distance, climb,
the route, and the climbs on the wall. The page is static: it reads the pack's
exported data and streams the basemaps straight out of the `.pmtiles` files
with HTTP range requests.

## Numbers

- **One command, reproducible:** `climbid-data build` produces Devils Lake's
  whole pack (2,642 climbs, 438 crags, approaches for 389, 71 MB of
  basemaps) in 0.3 s from cache. Identical inputs give byte-identical files.
- **Statewide input, park-sized memory:** reading OSM for one park from the
  283 MB Wisconsin extract takes 1.8 s at 124 MB peak (40 MB on one thread),
  down from 10.8 s and 1,078 MB.
- **10× the Python pipeline:** the OpenBeta ingest is 10× faster than the
  Python exporter it replaced, at under half the memory, and matches it row
  for row.
- **Routing:** all 438 crags in 4 ms.

Method and the full tables: [docs/benchmarks.md](docs/benchmarks.md).

> Status: the full pipeline works end to end: OpenBeta ingest (matching
> climbid's Python exporter row for row), approach routing, and raster
> basemaps packed as PMTiles, built by one command.

## Layout

| Path | What |
| --- | --- |
| `crates/climbid-data-core` | Library: all pipeline logic |
| `crates/climbid-data` | CLI over the library |
| `areas/` | One TOML config per area (OpenBeta root, bbox, raster zooms) |
| `fixtures/` | Small real inputs for offline tests, see [fixtures/README.md](fixtures/README.md) |
| `scripts/` | Fixture fetching, the Python parity reference, an SVG renderer for spot-checking approaches, and demo build/serve helpers |
| `demo/` | The static web demo |
| `docs/` | Benchmarks and the write-up draft |

## Usage

```sh
# Build a complete pack: pack.db, one .pmtiles per basemap, manifest.json.
# Inputs come from the area config; API responses and tiles are cached
# under .climbid-data-cache, so rebuilds are fast and work offline.
climbid-data build areas/devils_lake.toml --out-dir packs/devils_lake

# Same, from the checked-in OpenBeta snapshot and without fetching tiles
climbid-data build areas/devils_lake.toml --out-dir packs/devils_lake \
    --snapshot fixtures/openbeta/devils_lake.json --skip-tiles
```

The steps can also run one at a time:

```sh
# Validate an area config
climbid-data check-config areas/devils_lake.toml

# Walk the area's OpenBeta tree and write areas + climbs to a pack database.
# Responses are cached under .climbid-data-cache/openbeta, so reruns are fast
# and don't hit the API.
climbid-data openbeta areas/devils_lake.toml -o devils_lake.db

# Build without the network: from the cache only, or from a snapshot file
climbid-data openbeta areas/devils_lake.toml -o devils_lake.db --offline
climbid-data openbeta areas/devils_lake.toml -o devils_lake.db \
    --snapshot fixtures/openbeta/devils_lake.json

# Build the trail graph and compute approaches from parking to every leaf
# area, adding them to the pack (--geojson writes them for a map viewer too)
climbid-data approaches areas/devils_lake.toml --pack devils_lake.db \
    --osm fixtures/osm/devils_lake.osm.pbf --dem fixtures/dem/devils_lake.tif \
    --geojson approaches.geojson
```

`pack.db` uses the same `area` / `climb` / `climb_fts` / `pack_meta` schema as
ClimbID's Room database, so the app can use it as-is. `approaches` adds:

| Table | Contents |
| --- | --- |
| `trail_nodes`, `trail_edges` | The routable graph from OSM walkable ways: per-edge length, elevation gain and loss, and walking time in each direction; geometry as an encoded polyline |
| `pois` | Public parking lots inside the bbox |
| `approaches` | Up to `parkings_per_area` best walks per leaf area from distinct lots: length, off-trail meters, gain, loss, estimated minutes, geometry. One `status` row (`no_trail_nearby` / `no_route`) for areas with none |

### Web demo

`demo/` is a static page (MapLibre GL JS and the PMTiles protocol from a CDN,
no build step). `climbid-data export-web <pack-dir> -o site/data` writes its data
from a built pack: `pack.geojson` (trails, parking, crags, approach lines),
`areas.json` (approaches and climbs per crag) and `pack.json` (name, bbox,
stats, attribution).

```sh
scripts/build_demo.sh packs/devils_lake site   # export + copy + verify tile checksums
python3 scripts/serve_demo.py site             # http://127.0.0.1:8000 (supports Range)
```

The `Demo site` workflow publishes it to GitHub Pages. It rebuilds the pack
data from the checked-in fixtures, and takes the basemaps (too large for the
repo) from a GitHub Release, checked against that build's manifest.

### The pack

```text
pack.db           areas, climbs, search index, trail graph, approaches
imagery.pmtiles   one PMTiles v3 archive per configured basemap
topo.pmtiles
manifest.json     inputs (with checksums), files (with checksums), stats, attribution
```

Builds are reproducible: the same inputs (snapshot or cached API responses,
OSM and DEM files, cached tiles) produce byte-identical files, so the
manifest's checksums match too. Nothing records the build time.

The format, including the `schema_version` readers should check, is in
[`docs/pack-format.md`](docs/pack-format.md). The `pack.db` tables are
published as [`schema/pack-v1.sql`](schema/pack-v1.sql).

Basemaps are configured per area as `[[basemap]]` entries, each with one or
more sources by zoom range: USGS National Map XYZ services (`usgs_xyz`) and
NAIP imagery (`naip`). Tiles are fetched in parallel under one shared rate
limit (20 requests/second by default), with retries, into a cache that also
records tiles the server confirmed missing. A build stops if tiles fail to
download (rerun to retry just those) or if a source returns no tiles at all.

The PMTiles writer is implemented here (Hilbert tile ids, varint
directories, leaf directories, deduplication, run-length encoding), and the
tests check its output with an independent reader, the `pmtiles` crate.

### How approaches are computed

1. **Graph:** walkable OSM ways (trails, plus public roads up to `primary`; not
   motorways, trunk roads, or ways closed to pedestrians) are trimmed to the
   bbox and split where they meet. Elevation is sampled from the DEM every
   10 m, and each edge gets a walking time in both directions.
2. **Snapping:** areas and parking lots attach to the nearest edge segment (an
   R-tree), within `max_snap_m`. The connecting stretch is costed as
   off-trail walking. Areas only snap to trails that some lot connects to.
3. **Search:** one Dijkstra search per area, outward over reversed edge costs,
   gives the walking time *to* the area from every node, and so from every lot.
4. **Time model:** Tobler's hiking function (default) or Naismith's rule, set in
   the area config's `[approach]` section.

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
