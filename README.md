# climbid-data

Build climbing packs from [OpenBeta](https://openbeta.io): every area and
climb below one OpenBeta root, in a SQLite `pack.db`, plus a `manifest.json`
with checksums.

Built to feed [ClimbID](https://climbid.app), which identifies climbs from a
photo of the wall. ClimbID reads climb names, grades and areas from the pack.

## Usage

```sh
# Build a pack: pack.db and manifest.json. API responses are cached under
# .climbid-data-cache, so rebuilds are fast and work offline.
climbid-data build areas/devils_lake.toml --out-dir packs/devils_lake

# Same, from the checked-in OpenBeta snapshot (no network)
climbid-data build areas/devils_lake.toml --out-dir packs/devils_lake \
    --snapshot fixtures/openbeta/devils_lake.json

# Validate an area config
climbid-data check-config areas/devils_lake.toml

# Snapshot the area's OpenBeta tree for offline builds and tests
climbid-data snapshot areas/devils_lake.toml -o devils_lake.json

# Just the database, from the API, the cache only, or a snapshot
climbid-data openbeta areas/devils_lake.toml -o devils_lake.db
climbid-data openbeta areas/devils_lake.toml -o devils_lake.db --offline
climbid-data openbeta areas/devils_lake.toml -o devils_lake.db \
    --snapshot fixtures/openbeta/devils_lake.json
```

An area config names the area, its OpenBeta root and a bounding box:

```toml
name = "Devils Lake"
slug = "devils_lake"
openbeta_root = "bf4481e8-d698-5b5f-a46d-81f807c26d7d"

[bbox]
south = 43.385
west = -89.765
north = 43.440
east = -89.655
```

## The pack

```text
pack.db         areas, climbs, Mountain Project ids, pack_meta
manifest.json   inputs, files (with checksums), stats, attribution
```

For Devils Lake: 529 areas, 438 of them with climbs, and 2,642 climbs.
Builds are reproducible: the same inputs give byte-identical files, so the
manifest's checksums match too. Nothing records the build time.

The format, including the `schema_version` readers should check, is in
[`docs/pack-format.md`](docs/pack-format.md). The `pack.db` tables are
published as [`schema/pack-v3.sql`](schema/pack-v3.sql). Older versions also
held a full-text search index (removed in version 3) and a trail graph,
approach routes from parking and PMTiles basemaps (removed in version 2); they
live on in the git history.

## Layout

| Path | What |
| --- | --- |
| `crates/climbid-data-core` | Library: OpenBeta ingest, `pack.db` writer, build and manifest |
| `crates/climbid-data` | CLI over the library |
| `areas/` | One TOML config per area |
| `schema/` | The published `pack.db` schema, one file per version |
| `fixtures/` | The OpenBeta snapshot and parity reference for offline tests, see [fixtures/README.md](fixtures/README.md) |
| `scripts/` | Fixture refresh and the boundary check |

## Development

Git hooks are managed by [rusty-hook](https://github.com/swellaby/rusty-hook): the first
`cargo test` installs a pre-commit hook that runs fmt, clippy and the tests (see
`.rusty-hook.toml`).

```sh
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test
scripts/fetch_fixtures.sh        # refresh the OpenBeta snapshot (needs network)
cargo deny check                 # advisories, licenses, sources (cargo install cargo-deny)
```

CI runs `cargo deny` (rules in `deny.toml`) on every push and pull request, and
Dependabot opens weekly update PRs for crates and GitHub Actions.

## License

Code: MIT or Apache-2.0, at your option. Pack and fixture data come from
OpenBeta and are CC0.
