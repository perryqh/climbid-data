# AGENTS.md: crag-pack

Read this before writing code. It applies to every agent (Claude, Grok, Codex, Cursor) and every human.

## How this repo fits

| Repo | Holds |
| --- | --- |
| [crag-pack](https://github.com/perryqh/crag-pack) | Open data pipeline: OpenBeta climbs, OSM trails, approaches, PMTiles basemaps, `pack.db` |
| [crag-map](https://github.com/perryqh/crag-map) | The Android app (Crag Atlas): map, search, Edit Mode capture, the identify screen |

Photo identification (recognizing a wall in a climber's photo and annotating it) is a separate, closed-source service. Its code does not belong in either public repo. The app only talks to it through a public HTTP contract.

The public repos connect through:

- `pack.db`, `*.pmtiles`, `manifest.json`: written by crag-pack, read by crag-map.
- `field_export.zip`: written by crag-map Edit Mode. Format: `docs/field-export.md` in crag-map (to be written).
- Identify API v1: called by crag-map. Contract: `docs/api/identify-v1.yaml` in crag-map (to be written).

## Belongs in crag-pack

- Ingest of open data: OpenBeta, OpenStreetMap, USGS 3DEP, USGS and NAIP imagery.
- The trail graph and approach routing.
- PMTiles writing, `pack.db`, `manifest.json`, reproducible builds.
- Area configs, fixtures, the static web demo, pipeline benchmarks.

## Does not belong in crag-pack

- Anything about photo identification or annotation, including indexes built from photos and accuracy tests for it.
- Model files or weights, and ML or computer vision dependencies.

## If you're about to...

- ...add a photo, model or image-matching step to the pipeline: stop. It doesn't belong in this repo.
- ...change the `pack.db` schema: crag-map's Room schema reads it, and so do other consumers. Say so in the PR.

CI runs `scripts/check_boundaries.sh` and fails on model files or ML dependencies.
