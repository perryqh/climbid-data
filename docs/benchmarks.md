# Benchmarks

Measured 2026-12-01 on an Apple M3 Pro (11 cores: 5 performance + 6
efficiency), 18 GB RAM, macOS 27.2, `rustc 1.100.1`, release builds.
End-to-end commands are timed with `scripts/bench.py` (minimum and median of
N runs; peak RSS of each child process from `os.wait4`). Micro-benchmarks use
Criterion (`cargo bench -p climbid-data-core`).

## Headline: statewide OSM in bounded memory

The approach stage reads OpenStreetMap for one park. Given the whole state of
Wisconsin (Geofabrik extract, 2026-11-30, 283 MB), it should cost little more
than the park, and it now does:

| Run (`climbid-data approaches`, Devils Lake) | Min time | Peak memory |
| --- | ---: | ---: |
| Before M5: one pass, keeps every walkable way in the file | 10.8 s | 1,078 MB |
| **M5, all cores** | **1.8 s** | **124 MB** |
| M5, `RAYON_NUM_THREADS=1` | 12.4 s | **40 MB** |
| `osmium tags-filter` (C++), for scale | 2.0 s | 2,099 MB |

Same output either way: the statewide file and the 330 KB park clip both
build the identical 866-node, 1,062-edge trail graph and the same 389
approaches. The pre-M5 reader also loaded all 34,442 parking lots in the
state, and only filtered them down at the end.

**What changed.** `osm::read` now takes the area's bbox and makes three
streaming passes:

1. **The nodes inside the bbox:** a set of a few tens of thousands of ids.
2. **The walkable ways and parking areas that touch one of those nodes.**
   They're kept whole, so a trail leaving the park isn't cut off.
3. **The coordinates of the nodes those ways reference.**

So memory depends on the area, not the file. Each pass decodes the PBF's
blocks in parallel with rayon, one accumulator per block, merged at the end.
Results are sorted by id afterwards, so the pack stays byte-identical whatever
order threads finish in (checked: the pack's SHA-256 is unchanged). One
thread is slower than the old single pass because it reads the file three
times. With all cores it's 6× faster than before, and 9× smaller.

The osmium row isn't like-for-like: it filters the whole state and writes the
result back out as a PBF. It's there to show the scale of a well-optimized
C++ tool doing the filtering step on the same file.

## Park scale: the full pipeline

Devils Lake from the checked-in fixtures (OpenBeta snapshot, 330 KB OSM clip,
2.3 MB elevation clip):

| Command | Min time | Peak memory |
| --- | ---: | ---: |
| climbid's Python `openbeta_export.py` (offline, same snapshot) | 155 ms | 33 MB |
| `climbid-data openbeta --snapshot` | **15 ms** | **14 MB** |
| `climbid-data approaches`, before M5 | 54 ms | 21 MB |
| `climbid-data approaches`, M5 | 33 ms | 25 MB |
| `climbid-data build` from cache (pack.db + 71 MB of PMTiles + manifest) | 309 ms | 28 MB |

The Rust ingest is 10× faster than the Python exporter, at under half the
memory, and its output matches row for row (`tests/parity.rs`).

Stage timings inside `approaches` (printed by the command):

| Stage | Time |
| --- | ---: |
| Read DEM | 10–14 ms |
| Read OSM (clip) | 8 ms |
| Build graph (split ways, sample elevation every 10 m) | 1.6 ms |
| Route all 438 crags: all cores / 1 thread | 4.3 ms / 20.5 ms |
| Write trail tables | 4–5 ms |

## Micro-benchmarks (Criterion)

| Benchmark | Time |
| --- | ---: |
| `pmtiles::tile_id` (Hilbert curve, z18) | 16 ns |
| `dem::elevation` (bilinear) | 3.6 ns |
| Polyline encode / decode, 200 points | 0.76 µs / 1.0 µs |
| `osm::read`, Devils Lake clip | 5.3 ms |
| `TrailGraph::build` | 1.1 ms |
| `approach::plan`, 438 areas | 7.5 ms |
| PMTiles write, 5,000 × 12 KB tiles (60 MB, SHA-256 dedup) | 29 ms |

## Not measured here

- **Tile fetching.** It's bounded by the upstream rate limit (20 requests/s)
  and NAIP's render time per tile. The first real build fetched 5,801 tiles in
  17 minutes; rebuilds from the cache take under a second.
- **Approach accuracy.** It needs GPS tracks of real approaches, and is the
  next step (see [the write-up draft](writeup-draft.md)).

## Reproducing

```sh
cargo build --release
cargo bench -p climbid-data-core
scripts/fetch_fixtures.sh state      # Geofabrik Wisconsin extract, ~300 MB
python3 scripts/bench.py -n 3 -- target/release/climbid-data approaches areas/devils_lake.toml \
    --pack <pack.db> --osm fixtures/cache/wisconsin-latest.osm.pbf --dem fixtures/dem/devils_lake.tif
python3 scripts/bench.py -n 3 --env RAYON_NUM_THREADS=1 -- <same command>
```
