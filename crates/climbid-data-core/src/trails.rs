//! The routable trail graph: OSM walkable ways turned into nodes and edges,
//! with elevation-aware walking times.
//!
//! Graph nodes are the OSM nodes where ways meet or end; everything between
//! them is merged into one edge that keeps its full geometry. Each edge
//! carries cumulative length, gain, loss and walking time (both directions)
//! at every vertex, so a route can start or end part-way along it.

use std::collections::HashMap;

use crate::bbox::Bbox;
use crate::dem::Dem;
use crate::geo::{LocalProjection, dist};
use crate::osm::OsmExtract;
use crate::walking::SpeedModel;

/// Elevation sampling interval along edges, meters. The 3DEP clip's pixels
/// are about 8 m x 11 m, so this captures its relief without
/// oversampling noise.
pub const SAMPLE_M: f64 = 10.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoPoint {
    pub lat: f64,
    pub lon: f64,
    pub xy: [f64; 2],
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrailNode {
    pub osm_id: i64,
    pub point: GeoPoint,
    pub ele_m: Option<f64>,
}

/// Running totals from an edge's start (or for any stretch of ground).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Cum {
    pub len_m: f64,
    pub gain_m: f64,
    pub loss_m: f64,
    /// Walking time start-to-here.
    pub t_fwd_s: f64,
    /// Walking time here-to-start, accumulated from the start.
    pub t_rev_s: f64,
}

impl std::ops::Add for Cum {
    type Output = Cum;
    fn add(self, o: Cum) -> Cum {
        Cum {
            len_m: self.len_m + o.len_m,
            gain_m: self.gain_m + o.gain_m,
            loss_m: self.loss_m + o.loss_m,
            t_fwd_s: self.t_fwd_s + o.t_fwd_s,
            t_rev_s: self.t_rev_s + o.t_rev_s,
        }
    }
}

impl Cum {
    fn lerp(a: Cum, b: Cum, t: f64) -> Cum {
        let l = |x: f64, y: f64| x + (y - x) * t;
        Cum {
            len_m: l(a.len_m, b.len_m),
            gain_m: l(a.gain_m, b.gain_m),
            loss_m: l(a.loss_m, b.loss_m),
            t_fwd_s: l(a.t_fwd_s, b.t_fwd_s),
            t_rev_s: l(a.t_rev_s, b.t_rev_s),
        }
    }

    /// The same stretch walked the other way.
    #[must_use]
    pub fn reversed(self) -> Cum {
        Cum {
            len_m: self.len_m,
            gain_m: self.loss_m,
            loss_m: self.gain_m,
            t_fwd_s: self.t_rev_s,
            t_rev_s: self.t_fwd_s,
        }
    }
}

/// A position along an edge: segment index and fraction within it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EdgePos {
    pub seg: usize,
    pub frac: f64,
}

impl EdgePos {
    pub const START: EdgePos = EdgePos { seg: 0, frac: 0.0 };

    fn le(self, o: EdgePos) -> bool {
        (self.seg, self.frac) <= (o.seg, o.frac)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrailEdge {
    pub from: u32,
    pub to: u32,
    pub osm_way_id: i64,
    pub highway: String,
    pub sac_scale: Option<String>,
    pub surface: Option<String>,
    pub points: Vec<GeoPoint>,
    /// `cum[i]` = totals from the start to `points[i]`.
    pub cum: Vec<Cum>,
}

impl TrailEdge {
    /// Totals for the whole edge, start to end.
    ///
    /// # Panics
    /// Never for edges built by [`TrailGraph::build`], which always have at
    /// least two points.
    #[must_use]
    pub fn total(&self) -> Cum {
        *self.cum.last().expect("edges have at least two points")
    }

    #[must_use]
    pub fn end(&self) -> EdgePos {
        EdgePos {
            seg: self.points.len() - 2,
            frac: 1.0,
        }
    }

    fn cum_at(&self, p: EdgePos) -> Cum {
        Cum::lerp(self.cum[p.seg], self.cum[p.seg + 1], p.frac)
    }

    #[must_use]
    pub fn point_at(&self, p: EdgePos) -> (f64, f64) {
        let (a, b) = (self.points[p.seg], self.points[p.seg + 1]);
        (
            a.lat + (b.lat - a.lat) * p.frac,
            a.lon + (b.lon - a.lon) * p.frac,
        )
    }

    /// Totals for walking along this edge from `a` to `b`, in that
    /// direction (gain, loss and `t_fwd_s` are for the direction walked).
    #[must_use]
    pub fn measure(&self, a: EdgePos, b: EdgePos) -> Cum {
        let (ca, cb) = (self.cum_at(a), self.cum_at(b));
        let fwd = |s: Cum, e: Cum| Cum {
            len_m: e.len_m - s.len_m,
            gain_m: e.gain_m - s.gain_m,
            loss_m: e.loss_m - s.loss_m,
            t_fwd_s: e.t_fwd_s - s.t_fwd_s,
            t_rev_s: e.t_rev_s - s.t_rev_s,
        };
        if a.le(b) {
            fwd(ca, cb)
        } else {
            fwd(cb, ca).reversed()
        }
    }

    /// The (lat, lon) path walked from `a` to `b`, in order.
    #[must_use]
    pub fn path(&self, a: EdgePos, b: EdgePos) -> Vec<(f64, f64)> {
        if !a.le(b) {
            let mut p = self.path(b, a);
            p.reverse();
            return p;
        }
        let mut out = vec![self.point_at(a)];
        out.extend(
            self.points[(a.seg + 1).min(b.seg + 1)..=b.seg]
                .iter()
                .map(|p| (p.lat, p.lon)),
        );
        out.push(self.point_at(b));
        out.dedup();
        out
    }
}

#[derive(Debug)]
pub struct TrailGraph {
    pub proj: LocalProjection,
    pub nodes: Vec<TrailNode>,
    pub edges: Vec<TrailEdge>,
    /// Edge ids touching each node.
    pub adjacency: Vec<Vec<u32>>,
    /// Connected-component id per node.
    pub component: Vec<u32>,
}

/// Elevation profile of one straight stretch, sampled every [`SAMPLE_M`].
#[must_use]
pub fn stretch(from: (f64, f64), to: (f64, f64), len_m: f64, dem: &Dem, model: SpeedModel) -> Cum {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // small and positive
    let pieces = ((len_m / SAMPLE_M).ceil() as usize).max(1);
    #[allow(clippy::cast_precision_loss)]
    let sample = |k: usize| {
        let t = k as f64 / pieces as f64;
        dem.elevation(from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
    };
    #[allow(clippy::cast_precision_loss)]
    let piece_m = len_m / pieces as f64;
    let mut total = Cum {
        len_m,
        ..Cum::default()
    };
    let mut prev = sample(0);
    for k in 1..=pieces {
        let cur = sample(k);
        // Off the DEM (shouldn't happen inside the bbox): treat as flat.
        let dz = match (prev, cur) {
            (Some(p), Some(q)) => q - p,
            _ => 0.0,
        };
        total.gain_m += dz.max(0.0);
        total.loss_m += (-dz).max(0.0);
        total.t_fwd_s += model.seconds(piece_m, dz);
        total.t_rev_s += model.seconds(piece_m, -dz);
        prev = cur;
    }
    total
}

impl TrailGraph {
    /// Builds the graph from walkable ways, keeping only the parts inside
    /// `bbox` and the DEM.
    ///
    /// # Panics
    /// Panics if the graph would have 2^32 or more nodes or edges.
    #[must_use]
    pub fn build(ex: &OsmExtract, bbox: &Bbox, dem: &Dem, model: SpeedModel) -> Self {
        let proj = LocalProjection::new(
            f64::midpoint(bbox.south(), bbox.north()),
            f64::midpoint(bbox.west(), bbox.east()),
        );
        let inside = |id: &i64| {
            ex.nodes
                .get(id)
                .is_some_and(|&(lat, lon)| bbox.contains(lat, lon) && dem.covers(lat, lon))
        };

        // 1. Cut each way into maximal runs of usable nodes.
        let mut runs: Vec<(usize, Vec<i64>)> = Vec::new();
        for (wi, way) in ex.ways.iter().enumerate() {
            let mut run: Vec<i64> = Vec::new();
            for id in way.refs.iter().chain(std::iter::once(&i64::MIN)) {
                if *id != i64::MIN && inside(id) {
                    if run.last() != Some(id) {
                        run.push(*id);
                    }
                } else {
                    if run.len() >= 2 {
                        runs.push((wi, std::mem::take(&mut run)));
                    }
                    run.clear();
                }
            }
        }

        // 2. Graph nodes: run endpoints and nodes used more than once.
        let mut uses: HashMap<i64, u32> = HashMap::new();
        for (_, run) in &runs {
            for id in run {
                *uses.entry(*id).or_default() += 1;
            }
        }
        let is_vertex = |run: &[i64], i: usize| i == 0 || i == run.len() - 1 || uses[&run[i]] > 1;

        // 3. Split runs at graph nodes into edges.
        let mut g = TrailGraph {
            proj,
            nodes: Vec::new(),
            edges: Vec::new(),
            adjacency: Vec::new(),
            component: Vec::new(),
        };
        let mut index: HashMap<i64, u32> = HashMap::new();
        let point = |id: i64| {
            let (lat, lon) = ex.nodes[&id];
            GeoPoint {
                lat,
                lon,
                xy: proj.project(lat, lon),
            }
        };
        let mut node_idx = |g: &mut TrailGraph, id: i64| -> u32 {
            *index.entry(id).or_insert_with(|| {
                let p = point(id);
                g.nodes.push(TrailNode {
                    osm_id: id,
                    point: p,
                    ele_m: dem.elevation(p.lat, p.lon),
                });
                g.adjacency.push(Vec::new());
                u32::try_from(g.nodes.len() - 1).expect("fewer than 2^32 nodes")
            })
        };
        for (wi, run) in &runs {
            let way = &ex.ways[*wi];
            let mut start = 0;
            for i in 1..run.len() {
                if !is_vertex(run, i) {
                    continue;
                }
                let ids = &run[start..=i];
                start = i;
                let points: Vec<GeoPoint> = ids.iter().map(|&id| point(id)).collect();
                let mut cum = vec![Cum::default()];
                for w in points.windows(2) {
                    let len = dist(w[0].xy, w[1].xy);
                    let s = stretch((w[0].lat, w[0].lon), (w[1].lat, w[1].lon), len, dem, model);
                    cum.push(*cum.last().unwrap() + s);
                }
                let (from, to) = (
                    node_idx(&mut g, ids[0]),
                    node_idx(&mut g, ids[ids.len() - 1]),
                );
                let eid = u32::try_from(g.edges.len()).expect("fewer than 2^32 edges");
                g.adjacency[from as usize].push(eid);
                if to != from {
                    g.adjacency[to as usize].push(eid);
                }
                g.edges.push(TrailEdge {
                    from,
                    to,
                    osm_way_id: way.id,
                    highway: way.highway.clone(),
                    sac_scale: way.sac_scale.clone(),
                    surface: way.surface.clone(),
                    points,
                    cum,
                });
            }
        }
        g.component = components(g.nodes.len(), &g.edges);
        g
    }

    /// The component an edge belongs to.
    #[must_use]
    pub fn edge_component(&self, edge: u32) -> u32 {
        self.component[self.edges[edge as usize].from as usize]
    }
}

/// Union-find over edges; returns a dense component id per node.
fn components(n: usize, edges: &[TrailEdge]) -> Vec<u32> {
    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    let mut parent: Vec<usize> = (0..n).collect();
    for e in edges {
        let (a, b) = (
            find(&mut parent, e.from as usize),
            find(&mut parent, e.to as usize),
        );
        if a != b {
            parent[a] = b;
        }
    }
    let mut ids: HashMap<usize, u32> = HashMap::new();
    (0..n)
        .map(|i| {
            let root = find(&mut parent, i);
            let next = u32::try_from(ids.len()).expect("fewer than 2^32 components");
            *ids.entry(root).or_insert(next)
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::osm::WalkableWay;

    /// A flat 0.1-degree DEM at 300 m covering the test bbox.
    pub(crate) fn flat_dem() -> Dem {
        Dem::from_grid(10, 10, -89.8, 43.5, 0.02, 0.02, vec![300.0; 100])
    }

    pub(crate) fn bbox() -> Bbox {
        Bbox::new(43.3, -89.8, 43.5, -89.6).unwrap()
    }

    /// Nodes on a small grid: id -> (lat, lon), roughly 111 m apart north-south.
    pub(crate) fn extract(ways: &[(i64, &[i64])], nodes: &[(i64, f64, f64)]) -> OsmExtract {
        OsmExtract {
            ways: ways
                .iter()
                .map(|(id, refs)| WalkableWay {
                    id: *id,
                    refs: refs.to_vec(),
                    highway: "path".into(),
                    sac_scale: None,
                    surface: None,
                })
                .collect(),
            parkings: vec![],
            nodes: nodes
                .iter()
                .map(|&(id, lat, lon)| (id, (lat, lon)))
                .collect(),
        }
    }

    /// A "+" crossing: way 10 runs 1-2-3 north-south, way 20 runs 4-2-5
    /// east-west, crossing at node 2. Node 6 is a shape point on way 10
    /// between 2 and 3.
    fn plus() -> TrailGraph {
        let ex = extract(
            &[(10, &[1, 2, 6, 3]), (20, &[4, 2, 5])],
            &[
                (1, 43.40, -89.70),
                (2, 43.401, -89.70),
                (6, 43.4015, -89.70),
                (3, 43.402, -89.70),
                (4, 43.401, -89.701),
                (5, 43.401, -89.699),
            ],
        );
        TrailGraph::build(&ex, &bbox(), &flat_dem(), SpeedModel::Tobler)
    }

    #[test]
    fn splits_at_shared_nodes_and_merges_shape_points() {
        let g = plus();
        // Nodes 1, 2, 3, 4, 5; node 6 is not a graph node.
        assert_eq!(g.nodes.len(), 5);
        assert!(g.nodes.iter().all(|n| n.osm_id != 6));
        // Four edges meet at node 2.
        assert_eq!(g.edges.len(), 4);
        let center = g.nodes.iter().position(|n| n.osm_id == 2).unwrap();
        assert_eq!(g.adjacency[center].len(), 4);
        // The 2-6-3 edge keeps node 6 as geometry.
        let e = g.edges.iter().find(|e| e.points.len() == 3).unwrap();
        assert!((e.points[1].lat - 43.4015).abs() < 1e-12);
        assert!(g.component.iter().all(|&c| c == 0), "one component");
    }

    #[test]
    fn flat_edges_have_no_gain_and_symmetric_time() {
        let g = plus();
        for e in &g.edges {
            let t = e.total();
            assert!(t.len_m > 50.0);
            assert_eq!((t.gain_m, t.loss_m), (0.0, 0.0));
            assert!((t.t_fwd_s - t.t_rev_s).abs() < 1e-9);
            // ~5 km/h on the flat.
            assert!((t.len_m / t.t_fwd_s * 3.6 - 5.036).abs() < 0.01);
        }
    }

    #[test]
    fn trims_ways_to_the_bbox() {
        // Node 3 is outside the bbox: the way keeps only 1-2.
        let ex = extract(
            &[(10, &[1, 2, 3])],
            &[(1, 43.40, -89.70), (2, 43.401, -89.70), (3, 43.6, -89.70)],
        );
        let g = TrailGraph::build(&ex, &bbox(), &flat_dem(), SpeedModel::Tobler);
        assert_eq!(g.edges.len(), 1);
        assert_eq!(g.nodes.len(), 2);
    }

    #[test]
    fn a_way_leaving_and_reentering_becomes_two_runs() {
        let ex = extract(
            &[(10, &[1, 2, 3, 4, 5])],
            &[
                (1, 43.40, -89.70),
                (2, 43.401, -89.70),
                (3, 43.6, -89.70),
                (4, 43.402, -89.70),
                (5, 43.403, -89.70),
            ],
        );
        let g = TrailGraph::build(&ex, &bbox(), &flat_dem(), SpeedModel::Tobler);
        assert_eq!(g.edges.len(), 2);
        assert_eq!(g.component.iter().max(), Some(&1), "two components");
    }

    #[test]
    fn measure_and_path_partway_along_an_edge() {
        let g = plus();
        let e = g.edges.iter().find(|e| e.points.len() == 3).unwrap();
        let mid = EdgePos { seg: 0, frac: 0.5 };
        let first = e.measure(EdgePos::START, mid);
        let back = e.measure(mid, EdgePos::START);
        assert!((first.len_m - e.cum[1].len_m / 2.0).abs() < 1e-9);
        assert!((back.len_m - first.len_m).abs() < 1e-9);
        let whole = e.measure(EdgePos::START, e.end());
        assert!((whole.len_m - e.total().len_m).abs() < 1e-9);

        let fwd = e.path(mid, e.end());
        assert_eq!(fwd.len(), 3, "mid point, shape point, end: {fwd:?}");
        let mut rev = e.path(e.end(), mid);
        rev.reverse();
        assert_eq!(fwd, rev);
    }

    #[test]
    fn climbing_costs_more_than_descending() {
        // DEM rising 10 m per 0.001 degree of latitude.
        let rows = 200;
        let data: Vec<f32> = (0..rows)
            .flat_map(|r| {
                #[allow(clippy::cast_precision_loss)]
                let ele = 500.0 - r as f32 * 10.0;
                std::iter::repeat_n(ele, 10)
            })
            .collect();
        let dem = Dem::from_grid(10, rows, -89.8, 43.5, 0.02, 0.001, data);
        let ex = extract(&[(10, &[1, 2])], &[(1, 43.40, -89.70), (2, 43.41, -89.70)]);
        let g = TrailGraph::build(&ex, &bbox(), &dem, SpeedModel::Tobler);
        let t = g.edges[0].total();
        // Walking north (from node 1 to 2) climbs about 100 m.
        assert!((t.gain_m - 100.0).abs() < 1.0, "{t:?}");
        assert!(t.loss_m < 1.0);
        assert!(t.t_fwd_s > t.t_rev_s);
    }
}
