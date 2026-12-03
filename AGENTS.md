# AGENTS.md: climbid-data

Read this before writing code. It applies to every agent (Claude, Grok, Codex, Cursor) and every human.

## How this repo fits

| Repo | Holds |
| --- | --- |
| [climbid-data](https://github.com/perryqh/climbid-data) | Open data pipeline: OpenBeta climbs, OSM trails, approaches, PMTiles basemaps, `pack.db` |
| [climbid](https://github.com/perryqh/climbid) | The Android app (ClimbID): map, search, Edit Mode capture, the identify screen |

Photo identification (recognizing a wall in a climber's photo and annotating it) is a separate, closed-source service. Its code does not belong in either public repo. The app only talks to it through a public HTTP contract.

The public repos connect through:

- `pack.db`, `*.pmtiles`, `manifest.json`: written by climbid-data, read by climbid. Format: [`docs/pack-format.md`](docs/pack-format.md), tables in [`schema/pack-v1.sql`](schema/pack-v1.sql).
- `field_export.zip`: written by climbid Edit Mode. Format: `docs/field-export.md` in climbid.
- Identify API v1: called by climbid. Contract: `docs/api/identify-v1.yaml` in climbid.

## Belongs in climbid-data

- Ingest of open data: OpenBeta, OpenStreetMap, USGS 3DEP, USGS and NAIP imagery.
- The trail graph and approach routing.
- PMTiles writing, `pack.db`, `manifest.json`, reproducible builds.
- Area configs, fixtures, the static web demo, pipeline benchmarks.

## Does not belong in climbid-data

- Anything about photo identification or annotation, including indexes built from photos and accuracy tests for it.
- Model files or weights, and ML or computer vision dependencies.

## If you're about to...

- ...add a photo, model or image-matching step to the pipeline: stop. It doesn't belong in this repo.
- ...change the `pack.db` schema: climbid's Room schema reads it, and so do other consumers. Update `schema/pack-v<N>.sql` in the same PR (the `schema_contract` test fails otherwise), bump `PACK_SCHEMA_VERSION` if the change can break a reader (see `docs/pack-format.md`), and say so in the PR.

CI runs `scripts/check_boundaries.sh` and fails on model files or ML dependencies.
