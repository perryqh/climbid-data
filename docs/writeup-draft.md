# Draft: How long is the walk to the crag?

*Blog post draft. Sections marked **TODO** wait on field data.*

---

Devils Lake's East Bluff has no cell service, and the climbing guides
describe approaches in a sentence: "10 minutes up the Balanced Rock trail."
I'd built [ClimbID](https://github.com/perryqh/climbid), an offline
Android map of every climb in the park, out of a few Python scripts. This is
the story of replacing those scripts with a Rust pipeline that also answers
the question every climber has at the parking lot: how far is it, and how
much uphill?

**[Try the demo →](https://hertler.org/climbid-data/)** Click any crag.

## From scripts to a pipeline

The app needed three things bundled: the climbs (from
[OpenBeta](https://openbeta.io), CC0), a basemap, and now the approaches.
[climbid-data](https://github.com/perryqh/climbid-data) builds all of it with one
command, and the result is reproducible: the same inputs give byte-identical
files, checksums and all.

```text
pack.db           areas, climbs, search index, trail graph, approaches
imagery.pmtiles   aerial basemap
topo.pmtiles      topo basemap
manifest.json     inputs and outputs with SHA-256, stats, attribution
```

**Porting without regressions.** The first step was a straight port of the
Python OpenBeta exporter. I ran the original Python, unchanged, against a
saved snapshot of the API, then required the Rust output to match it row for
row. The parity test caught one real bug on day one. `serde_json`'s default
float parser rounded one latitude, `43.414697499999996`, to `43.4146975`: the
nearest value in the wrong direction, one ULP off. Python parses it exactly,
and turning on `float_roundtrip` fixes it.

## Building a trail graph from OpenStreetMap

*TODO: diagram of ways → split at shared nodes → edges with geometry.*

OSM stores trails as ways: ordered lists of node ids. A routable graph needs
nodes where ways meet or end, and edges between them. The details that bite:

- **The bbox cuts trails.** I trim each way to runs of nodes inside the area,
  so a trail leaving and re-entering becomes two pieces.
- **Shared nodes vs shape points.** A node used by two ways, or twice by one
  way, is a junction. Everything else is just geometry, and gets merged into
  the edge so the graph stays small: 866 nodes and 1,062 edges for the whole
  park.
- **What counts as walkable.** Trails, plus public roads up to `primary`,
  because some approaches really do start along the park road. Not motorways
  or trunk roads, and not ways tagged `foot=no` or `access=private` unless
  foot access is explicitly allowed.
- **The railway, deliberately not.** Many East Bluff climbers walk the
  railroad grade. It's an active freight line, so the router won't send
  anyone along it.

## Elevation and walking time

Each edge is sampled every 10 m against a USGS 3DEP elevation clip, about
8 m × 11 m pixels, read with bilinear interpolation at pixel centers. Walking
time comes from Tobler's hiking function:

```text
speed (km/h) = 6 · exp(−3.5 · |slope + 0.05|)
```

It peaks at 6 km/h going slightly downhill, which makes it
direction-aware: the walk in, usually uphill, costs more than the walk out. So
each edge stores both directions, cumulatively at every vertex, which lets a
route start or end part-way along an edge with exact totals. Slopes are
clamped at ±100%, because a sample straddling a cliff edge isn't a walkable
grade.

## Routing: one search per crag

Crags and parking lots attach to the nearest trail through an R-tree over
every edge segment. The connecting stretch is costed as off-trail walking at
0.6× speed, and reported separately, because a route that's mostly
bushwhacking is a guess and the app should say so.

Instead of running A* from every lot to every crag, each crag gets **one
Dijkstra search outward over reversed edge costs**. That gives the walking
time *to* the crag from every node at once, and so from every parking lot.
That's 438 searches, 4 ms in total across all cores. A Bellman-Ford check in
the tests confirms the search gets the same answers.

Coverage: 389 of 438 areas get an approach. The 49 that don't are flagged
rather than guessed:
- boulders scattered in the woods
- South Bluff towers, whose climber paths aren't in OSM
- the railroad areas
- a few OpenBeta pseudo-areas placed at the park's center, in the lake

Balanced Rock Wall comes out at 18 minutes, 600 m, ↑83 m: about right for
the short, steep Balanced Rock trail.

## Statewide input, park-sized memory

The first version of the OSM reader kept every walkable way in the input.
That was fine for a park clip, but a statewide extract (283 MB) peaked at
1 GB and took 11 s. The fix is three streaming passes: the node ids inside
the bbox, then the ways touching them (kept whole), then the coordinates of
just those nodes. Each pass decodes blocks in parallel with rayon, then sorts
its results, so the output doesn't depend on thread timing.

| Same 283 MB input | Time | Peak memory |
| --- | ---: | ---: |
| Before | 10.8 s | 1,078 MB |
| After, all cores | 1.8 s | 124 MB |
| After, one thread | 12.4 s | 40 MB |

Same graph either way, byte-identical pack. Full numbers are in
[benchmarks.md](benchmarks.md).

## PMTiles, by hand

The basemaps are PMTiles v3: one file with a 127-byte header, a root
directory that fits in the first 16 KiB, then tile data, all addressed by a
Hilbert-curve tile id. I wrote the writer myself: varint-encoded directories,
leaf directories when the root gets too big, SHA-256 deduplication, and
run-length encoding. An independent reader, the `pmtiles` crate, checks the
output in the tests. ClimbID reads the same files with a small Kotlin
reader, tested against fixtures written by the Rust writer. The web demo
streams them straight from GitHub Pages with HTTP range requests, no tile
server.

**The basemap source had moved.** The first real build turned up that The
National Map had retired `USGSImageryTopo`, the service the old Python
script used. Every tile came back 404, and my first version treated that as
coverage gaps. Now a source that returns nothing at all fails the build.

## Checking against reality

**TODO (field data).** Record GPS tracks on N approaches across both bluffs,
then compare:

- computed vs actual path: Hausdorff or Fréchet distance
- computed vs actual length
- estimated vs actual minutes, before and after tuning the off-trail factor
  and the Tobler constants, with some tracks held out

The current model is untuned. Expect the off-trail factor and the
cliff-adjacent snapping to be where the error is.

## What's next

- **Photo-based wall identification.** GPS is worst exactly where you need
  it, at the base of a cliff. Matching a phone photo against reference photos
  of each wall, with coarse GPS as a hint, all on-device, could fix that.
- **Loops and multi-crag days**, built on the same graph.
- **Contributing missing climber paths to OSM** from the GPS tracks above.
