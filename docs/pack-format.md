# Pack format

A pack is the directory `climbid-data build` writes. This page is the contract
for anyone reading one. The `pack.db` tables are published as SQL in
[`schema/pack-v3.sql`](../schema/pack-v3.sql).

## Files

| File | Contents |
| --- | --- |
| `pack.db` | SQLite: areas, climbs, Mountain Project ids, `pack_meta` |
| `manifest.json` | What the pack is, what it was built from, and a checksum for every file |

## Schema version

One number, `schema_version`, covers the whole pack: the file layout,
`manifest.json`'s fields and every `pack.db` table. It is written twice, so a
reader holding only one file can still check it:

- `manifest.json`: `"schema_version": 3`
- `pack.db`: `SELECT value FROM pack_meta WHERE key = 'schema_version'` returns `'3'` (text)

The current version is **3**. Version 3 removed the `climb_fts` full-text
index; nothing else changed, so a reader that never queried `climb_fts` can
accept versions 2 and 3. Version 2 removed version 1's trail graph, parking,
approaches and `.pmtiles` basemaps, and their manifest fields; its `area`,
`climb` and `pack_meta` tables are the same as version 1's.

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
   `schema_version` as an error with a clear message ("pack schema 4, this
   reader supports 3"), not as a pack to open anyway. Packs built before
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

See [`schema/pack-v3.sql`](../schema/pack-v3.sql) for the column definitions.

| Table | Contents |
| --- | --- |
| `area` | OpenBeta areas below the pack's root: name, parent, depth, leaf flag, centroid, climb count |
| `climb` | Climbs in leaf areas: name, grade, type, description, left-to-right order, location, safety rating |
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
  "schema_version": 3,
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

## Published packs

The [Publish packs](../.github/workflows/publish-pack.yml) workflow runs every
Monday (and on demand). For each area config it snapshots OpenBeta, builds the
pack from that snapshot and, if `pack.db` differs from the last published one,
creates a GitHub release:

- Tag: `<pack_id>-<YYYY-MM-DD>-<first 8 hex digits of pack.db's sha256>`, for
  example `devils_lake-2026-12-07-7ca880f0`. The newest release whose tag
  starts with `<pack_id>-` is the current pack for that area.
- Assets: `pack.db`, `manifest.json`, `openbeta-snapshot.json` (the exact
  input, so `climbid-data build --snapshot` reproduces the same `pack.db`) and,
  after the first release, `diff.json` (`climbid-data diff --json` against the
  previous release).
- Notes: the same diff as Markdown, led by a warning when climb or area ids
  were removed.

Releases are never deleted, so every pack that was ever published stays
downloadable and a reader can roll back to any of them.

To install a published pack:

1. Find the newest release for the pack, e.g.
   `gh release list --repo perryqh/climbid-data --json tagName --jq '[.[] | select(.tagName | startswith("devils_lake-"))][0].tagName'`.
2. Download `pack.db` and `manifest.json` from it.
3. Check `schema_version` and the `sha256` and `bytes` in `manifest.json`
   (see [What readers should do](#what-readers-should-do)).
4. Run `climbid-data diff <pack in use> <new pack.db> --fail-on-removed`
   (the release's `diff.json` is the same report, but only if the pack in use
   is the previous release). Exit status 2 means ids from the old pack are
   gone; anything outside the pack that stores those ids needs remapping
   first. `likely_replaced_by` lists new ids under the same parent
   with the same name (ignoring case and punctuation), the usual result of a
   merge in OpenBeta.

## `climbid-data diff`

`climbid-data diff old.db new.db` compares the `area` and `climb` tables by
UUID and lists removed, added, renamed, moved (new parent) and regraded climbs,
and removed, added, renamed and moved areas. `--json` prints the same as JSON;
`--fail-on-removed` exits 2 when any id was removed (1 is an error). It reads
packs of any schema version that has those two tables.

## Licensing

Climb and area data come from OpenBeta (CC0). Carry `attribution` with any
display of the pack's data.
