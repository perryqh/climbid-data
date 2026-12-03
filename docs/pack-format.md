# Pack format

A pack is the directory `climbid-data build` writes. This page is the contract
for anyone reading one: the ClimbID app and any other consumer. The
`pack.db` tables are published as SQL in [`schema/pack-v1.sql`](../schema/pack-v1.sql).

## Files

| File | Contents |
| --- | --- |
| `pack.db` | SQLite: areas, climbs, search index, trail graph, parking, approaches, `pack_meta` |
| `<basemap>.pmtiles` | One PMTiles v3 archive per configured basemap (for Devils Lake: `imagery.pmtiles`, `topo.pmtiles`). Absent when built with `--skip-tiles` |
| `manifest.json` | What the pack is, what it was built from, and a checksum for every file |

## Schema version

One number, `schema_version`, covers the whole pack: the file layout,
`manifest.json`'s fields and every `pack.db` table. It is written twice, so a
reader holding only one file can still check it:

- `manifest.json`: `"schema_version": 1`
- `pack.db`: `SELECT value FROM pack_meta WHERE key = 'schema_version'` returns `'1'` (text)

The current version is **1**.

### When it changes

The version goes up when a change could break a reader that knows the old one:

- adding, removing, renaming or retyping a column of an existing table, or
  changing its nullability or primary key (the app's Room database validates
  `area` and `climb` exactly, so even an added column there breaks it);
- removing or renaming a table, a `pack_meta` key or a manifest field;
- changing what a value means (units, encoding, coordinate order).

Adding a new table, a new `pack_meta` key or a new manifest field does not
change the version. Readers must name the columns they select rather than
rely on `SELECT *`.

Each version gets its own `schema/pack-v<N>.sql`. Old files stay, so a reader
can see exactly what changed.

### What readers should do

1. Accept only the versions you were written for. Treat an unknown
   `schema_version` as an error with a clear message ("pack schema 2, this
   reader supports 1"), not as a pack to open anyway. Packs built before
   2026-12-03 have the version only in `manifest.json`, not in `pack_meta`;
   read the manifest when the row is missing.
2. Pin a copy of `schema/pack-v<N>.sql` in your repo and test your queries
   against a database created from it. When the version bumps, the pinned
   copy is what you diff against the new file.
3. Verify each file in `manifest.json`'s `files` list against its `bytes` and
   `sha256` before installing a pack.

In this repo, `crates/climbid-data-core/tests/schema_contract.rs` builds a pack
from the fixtures and checks it table by table against the published SQL, and
checks that both copies of `schema_version` agree.

## `pack.db`

See [`schema/pack-v1.sql`](../schema/pack-v1.sql) for the column definitions.

| Table | Contents |
| --- | --- |
| `area` | OpenBeta areas below the pack's root: name, parent, depth, leaf flag, centroid, climb count |
| `climb` | Climbs in leaf areas: name, grade, type, description, left-to-right order, location, safety rating |
| `climb_fts` | FTS4 index over `climb.name` and `climb.yds_grade` (external content, rowid = `climb.rowid`) |
| `pack_meta` | Key/value rows (below) |
| `trail_nodes`, `trail_edges` | The routable graph from OSM walkable ways. Geometry is an encoded polyline (precision 5) |
| `pois` | Public parking lots inside the bbox |
| `approaches` | Up to `parkings_per_area` walks per leaf area, best first by `rank`. An area with none has one row whose `status` says why (`no_trail_nearby`, `no_route`) |

`pack_meta` keys:

| Key | Value |
| --- | --- |
| `schema_version` | The pack schema version, as text |
| `root_uuid` | The OpenBeta area the pack was built from |
| `max_depth` | Deepest area depth below the root |
| `osm_attribution` | `© OpenStreetMap contributors, ODbL 1.0` (present once approaches are added) |

Area and climb ids are OpenBeta UUIDs, stable across builds. Use them, not
names or rowids, to refer to an area or climb from outside the pack.

## `manifest.json`

```json
{
  "schema_version": 1,
  "pack_id": "devils_lake",
  "name": "Devils Lake",
  "generator": "climbid-data 0.1.0",
  "bbox": [-89.765, 43.385, -89.655, 43.44],
  "inputs": { "openbeta_root": "…", "openbeta": "…", "osm": {…}, "dem": {…}, "basemaps": […], "approach": {…} },
  "files": [
    { "path": "pack.db", "kind": "database", "sha256": "…", "bytes": 1234567 },
    { "path": "imagery.pmtiles", "kind": "tiles", "sha256": "…", "bytes": 1234567,
      "tiles": { "basemap": "imagery", "min_zoom": 13, "max_zoom": 18, "tiles": 4321, "missing": 0 } }
  ],
  "stats": { "areas": 529, "climbs": 2642, "leaf_areas": 438, "areas_with_approach": 400, "trail_edges": 1234, "parking_lots": 12 },
  "attribution": ["© OpenStreetMap contributors, ODbL 1.0", "…"]
}
```

`bbox` is `[west, south, east, north]` in degrees. `files` lists `pack.db`
first, then basemaps in config order. Builds are reproducible: nothing in the
pack records the build time, so the same inputs give the same checksums.

## Licensing

Trail, parking and approach data derive from OpenStreetMap and are under the
ODbL. Climb and area data come from OpenBeta. Carry `attribution` with any
display of the pack's data.
