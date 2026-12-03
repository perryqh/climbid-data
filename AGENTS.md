# AGENTS.md: crag-pack

Read this before writing code. It applies to every agent (Claude, Grok, Codex, Cursor) and every human.

## The three repos

| Repo | Visibility | Holds |
| --- | --- | --- |
| [crag-pack](https://github.com/perryqh/crag-pack) | Public | Open data pipeline: OpenBeta climbs, OSM trails, approaches, PMTiles basemaps, `pack.db` |
| [crag-map](https://github.com/perryqh/crag-map) | Public | The Android app (Crag Atlas): map, search, Edit Mode capture, the identify screen |
| crag-sight | Private | Photo wall identification: reference photos, route-line tool, index, matcher, server, accuracy eval |

The test for any piece of code: if someone could use it to rebuild photo wall identification, it belongs in crag-sight, not here.

The repos meet only at three interfaces, and never share code:

- `pack.db`, `*.pmtiles`, `manifest.json`: written by crag-pack, read by crag-map and crag-sight.
- `field_export.zip`: written by crag-map Edit Mode, read by crag-sight. Format: `crag-map/docs/field-export.md` (to be written).
- Identify API v1: served by crag-sight, called by crag-map. Contract: `crag-map/docs/api/identify-v1.yaml` (to be written).

## Belongs in crag-pack

- Ingest of open data: OpenBeta, OpenStreetMap, USGS 3DEP, USGS and NAIP imagery.
- The trail graph and approach routing.
- PMTiles writing, `pack.db`, `manifest.json`, reproducible builds.
- Area configs, fixtures, the static web demo, pipeline benchmarks.

## Does not belong in crag-pack

- Anything about photos: reference photos, wall identification, `wallid` indexes, route lines on photos.
- Identification eval (`eval-wallid` or similar), feature models, ML or vision dependencies.
- Code that reads from crag-sight. crag-sight may read `pack.db`; crag-pack never reads anything from crag-sight.

## If you're about to...

- ...add a photo, model or matching step to the pipeline: stop. That's crag-sight.
- ...change the `pack.db` schema: crag-map's Room schema and crag-sight both read it. Say so in the PR.

CI runs `scripts/check_boundaries.sh` and fails on anything in "Does not belong".
