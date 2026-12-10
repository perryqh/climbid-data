# AGENTS.md: climbid-data

Read this before writing code. It applies to every agent (Claude, Grok, Codex, Cursor) and every human.

## How this repo fits

climbid-data is the open data pipeline for [ClimbID](https://climbid.app): it turns OpenBeta areas and climbs into a `pack.db`. ClimbID itself (the web app and photo identification) is a separate service in [perryqh/climbid](https://github.com/perryqh/climbid), source available under PolyForm Noncommercial. Its code does not belong here.

The only interface is the pack: `pack.db` and `manifest.json`, written here and read by the service. Format: [`docs/pack-format.md`](docs/pack-format.md), tables in [`schema/pack-v3.sql`](schema/pack-v3.sql). The service pins a copy of that file and checks it against this repo's main.

## Belongs in climbid-data

- Ingest of OpenBeta areas and climbs.
- `pack.db`, `manifest.json`, reproducible builds.
- Area configs and fixtures.

## Does not belong in climbid-data

- Anything about photo identification or annotation, including indexes built from photos and accuracy tests for it.
- Model files or weights, and ML or computer vision dependencies.

## If you're about to...

- ...add a photo, model or image-matching step to the pipeline: stop. It doesn't belong in this repo.
- ...change the `pack.db` schema: the service reads it. Update `schema/pack-v<N>.sql` in the same PR (the `schema_contract` test fails otherwise), bump `PACK_SCHEMA_VERSION` if the change can break a reader (see `docs/pack-format.md`), and say so in the PR.

CI runs `scripts/check_boundaries.sh` and fails on model files or ML dependencies.
