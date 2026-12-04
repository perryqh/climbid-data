# Pack format

A pack is the directory `climbid-data build` writes. This page is the contract
for anyone reading one. The `pack.db` tables are published as SQL in
[`schema/pack-v2.sql`](../schema/pack-v2.sql).

## Files

| File | Contents |
| --- | --- |
| `pack.db` | SQLite: areas, climbs, search index, `pack_meta` |
| `manifest.json` | What the pack is, what it was built from, and a checksum for every file |

## Schema version

One number, `schema_version`, covers the whole pack: the file layout,
`manifest.json`'s fields and every `pack.db` table. It is written twice, so a
reader holding only one file can still check it:

- `manifest.json`: `"schema_version": 2`
- `pack.db`: `SELECT value FROM pack_meta WHERE key = 'schema_version'` returns `'2'` (text)

The current version is **2**. Version 2 removed version 1's trail graph,
parking, approaches and `.pmtiles` basemaps, and their manifest fields. The
`area`, `climb`, `climb_fts` and `pack_meta` tables did not change, so a reader
that only used those can accept both versions.

### When it changes

The version goes up when a change could break a reader that knows the old one:

- adding, removing, renaming or retyping a column of an existing table, or
  changing its nullability or primary key;
- removing or renaming a table, a `pack_meta` key or a manifest field;
- changing what a value means (units, encoding, coordinate order).

Adding a new table, a new `pack_meta` key or a new manifest field does not
change the version. Readers must name the columns they select rather than
rely on `SELECT *`.

Each version gets its own `schema/pack-v<N>.sql`. Old files stay, so a reader
can see exactly what changed.

### What readers should do

1. Accept only the versions you were written for. Treat an unknown
   `schema_version` as an error with a clear message ("pack schema 3, this
   reader supports 2"), not as a pack to open anyway. Packs built before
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

See [`schema/pack-v2.sql`](../schema/pack-v2.sql) for the column definitions.

| Table | Contents |
| --- | --- |
| `area` | OpenBeta areas below the pack's root: name, parent, depth, leaf flag, centroid, climb count |
| `climb` | Climbs in leaf areas: name, grade, type, description, left-to-right order, location, safety rating |
| `climb_fts` | FTS4 index over `climb.name` and `climb.yds_grade` (external content, rowid = `climb.rowid`) |
| `pack_meta` | Key/value rows (below) |
| `mountain_project` | Mountain Project id for each area and climb that has one (`kind` is `area` or `climb`). Added within version 2, so older packs lack it; check `sqlite_master` before reading |

`pack_meta` keys:

| Key | Value |
| --- | --- |
| `schema_version` | The pack schema version, as text |
| `root_uuid` | The OpenBeta area the pack was built from |
| `max_depth` | Deepest area depth below the root |

Area and climb ids are OpenBeta UUIDs, stable across builds. Use them, not
names or rowids, to refer to an area or climb from outside the pack.

## `manifest.json`

```json
{
  "schema_version": 2,
  "pack_id": "devils_lake",
  "name": "Devils Lake",
  "generator": "climbid-data 0.1.0",
  "bbox": [-89.765, 43.385, -89.655, 43.44],
  "inputs": { "openbeta_root": "…", "openbeta": "…" },
  "files": [
    { "path": "pack.db", "kind": "database", "sha256": "…", "bytes": 1234567 }
  ],
  "stats": { "areas": 529, "climbs": 2642, "leaf_areas": 438 },
  "attribution": ["OpenBeta contributors (CC0)"]
}
```

`bbox` is `[west, south, east, north]` in degrees. Builds are reproducible: nothing in the
pack records the build time, so the same inputs give the same checksums.

## Licensing

Climb and area data come from OpenBeta (CC0). Carry `attribution` with any
display of the pack's data.
