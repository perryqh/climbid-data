//! Approach routing: the best walks from parking to each climbing area.
//!
//! Areas and parking lots are snapped onto the nearest trail-graph edge (an
//! R-tree over every edge segment), joined to it by a flagged off-trail
//! stretch. For each area one Dijkstra search runs outward from the area
//! over reversed, direction-aware edge costs, so a single search yields the
//! walking time *to* the area from every node, and so from every parking lot.

use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashSet};

use rayon::prelude::*;
use rstar::RTree;
use rstar::primitives::{GeomWithData, Line};
use serde_json::{Value, json};

use crate::config::ApproachConfig;
use crate::dem::Dem;
use crate::geo::dist;
use crate::osm::Parking;
use crate::trails::{Cum, EdgePos, TrailGraph, stretch};
use crate::walking::SpeedModel;

/// Parking lots closer together than this count as one lot: OSM often maps
/// a lot as an area plus separate nodes for its sections.
const SAME_LOT_M: f64 = 75.0;

#[derive(Debug, Clone, PartialEq)]
pub struct LeafArea {
    pub uuid: String,
    pub name: String,
    pub lat: f64,
    pub lon: f64,
}

/// A point snapped onto the graph.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snap {
    pub edge: u32,
    pub pos: EdgePos,
    /// The snapped (on-trail) point.
    pub lat: f64,
    pub lon: f64,
    /// Straight-line distance from the original point.
    pub dist_m: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Approach {
    /// Index into [`Plan::pois`].
    pub poi: usize,
    pub length_m: f64,
    /// The part of `length_m` walked off mapped trails (both ends).
    pub off_trail_m: f64,
    pub gain_m: f64,
    pub loss_m: f64,
    pub seconds: f64,
    /// (lat, lon) from the parking lot to the area.
    pub geometry: Vec<(f64, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// Best approaches first, from distinct lots.
    Found(Vec<Approach>),
    /// No trail that connects to parking within `max_snap_m`.
    NoTrailNearby,
    /// No parking is connected to any trail at all.
    NoRoute,
}

impl Outcome {
    #[must_use]
    pub fn status(&self) -> &'static str {
        match self {
            Outcome::Found(_) => "ok",
            Outcome::NoTrailNearby => "no_trail_nearby",
            Outcome::NoRoute => "no_route",
        }
    }
}

#[derive(Debug)]
pub struct Plan {
    /// Every public parking lot inside the bbox, in a stable order.
    pub pois: Vec<Parking>,
    /// One outcome per input area, in input order.
    pub results: Vec<(LeafArea, Outcome)>,
}

type Segment = GeomWithData<Line<[f64; 2]>, (u32, usize)>;

pub struct Router<'a> {
    graph: &'a TrailGraph,
    dem: &'a Dem,
    model: SpeedModel,
    off_trail_factor: f64,
    tree: RTree<Segment>,
}

/// Dijkstra queue entry, ordered so `BinaryHeap` pops the cheapest first.
#[derive(PartialEq)]
struct Queued(f64, u32);
impl Eq for Queued {}
impl Ord for Queued {
    fn cmp(&self, o: &Self) -> Ordering {
        o.0.total_cmp(&self.0).then_with(|| o.1.cmp(&self.1))
    }
}
impl PartialOrd for Queued {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}

/// How a node's best time to the area continues toward it.
#[derive(Debug, Clone, Copy)]
enum Via {
    /// Along `edge` to its other end, the node `next`.
    Edge { edge: u32, next: u32 },
    /// Along the area's own edge from this end (`pos`) to the snap point.
    Arrive { pos: EdgePos },
}

/// Best time from every node to one area, with the route back.
struct Search {
    time: Vec<f64>,
    via: Vec<Option<Via>>,
}

impl<'a> Router<'a> {
    /// Indexes every edge segment of `graph` for snapping.
    ///
    /// # Panics
    /// Panics if the graph has 2^32 or more edges.
    #[must_use]
    pub fn new(
        graph: &'a TrailGraph,
        dem: &'a Dem,
        model: SpeedModel,
        off_trail_factor: f64,
    ) -> Self {
        let segments = graph
            .edges
            .iter()
            .enumerate()
            .flat_map(|(ei, e)| {
                let ei = u32::try_from(ei).expect("fewer than 2^32 edges");
                e.points
                    .windows(2)
                    .enumerate()
                    .map(move |(si, w)| GeomWithData::new(Line::new(w[0].xy, w[1].xy), (ei, si)))
            })
            .collect();
        Self {
            graph,
            dem,
            model,
            off_trail_factor,
            tree: RTree::bulk_load(segments),
        }
    }

    /// Snaps (lat, lon) to the nearest edge `accept` allows, within `max_m`.
    #[must_use]
    pub fn snap(
        &self,
        lat: f64,
        lon: f64,
        max_m: f64,
        accept: impl Fn(u32) -> bool,
    ) -> Option<Snap> {
        let p = self.graph.proj.project(lat, lon);
        for (seg, d2) in self.tree.nearest_neighbor_iter_with_distance_2(p) {
            if d2 > max_m * max_m {
                return None;
            }
            let (edge, si) = seg.data;
            if !accept(edge) {
                continue;
            }
            let (a, b) = (seg.geom().from, seg.geom().to);
            let ab = [b[0] - a[0], b[1] - a[1]];
            let len2 = ab[0] * ab[0] + ab[1] * ab[1];
            let frac = if len2 == 0.0 {
                0.0
            } else {
                (((p[0] - a[0]) * ab[0] + (p[1] - a[1]) * ab[1]) / len2).clamp(0.0, 1.0)
            };
            let pos = EdgePos { seg: si, frac };
            let (slat, slon) = self.graph.edges[edge as usize].point_at(pos);
            return Some(Snap {
                edge,
                pos,
                lat: slat,
                lon: slon,
                dist_m: d2.sqrt(),
            });
        }
        None
    }

    /// Off-trail stretch walked from `a` to `b`: slower by the off-trail factor.
    fn off_trail(&self, a: (f64, f64), b: (f64, f64)) -> Cum {
        let p = &self.graph.proj;
        let len = dist(p.project(a.0, a.1), p.project(b.0, b.1));
        let mut c = stretch(a, b, len, self.dem, self.model);
        c.t_fwd_s /= self.off_trail_factor;
        c.t_rev_s /= self.off_trail_factor;
        c
    }

    /// Dijkstra outward from the area's snap point. Costs are for walking
    /// *toward* the area, so `time[n]` is the walk from node `n` to it.
    fn search(&self, at: &Snap) -> Search {
        let graph = self.graph;
        let count = graph.nodes.len();
        let mut found = Search {
            time: vec![f64::INFINITY; count],
            via: vec![None; count],
        };
        let mut heap = BinaryHeap::new();
        let start = &graph.edges[at.edge as usize];
        for (node, pos) in [(start.from, EdgePos::START), (start.to, start.end())] {
            let time = start.measure(pos, at.pos).t_fwd_s;
            if time < found.time[node as usize] {
                found.time[node as usize] = time;
                found.via[node as usize] = Some(Via::Arrive { pos });
                heap.push(Queued(time, node));
            }
        }
        while let Some(Queued(time, node)) = heap.pop() {
            if time > found.time[node as usize] {
                continue;
            }
            for &eid in &graph.adjacency[node as usize] {
                let edge = &graph.edges[eid as usize];
                let total = edge.total();
                // Walking from the edge's far end toward `node`.
                let steps = [
                    (edge.to == node, edge.from, total.t_fwd_s),
                    (edge.from == node, edge.to, total.t_rev_s),
                ];
                for (touches, far, cost) in steps {
                    if !touches {
                        continue;
                    }
                    let via_here = time + cost;
                    if via_here < found.time[far as usize] {
                        found.time[far as usize] = via_here;
                        found.via[far as usize] = Some(Via::Edge {
                            edge: eid,
                            next: node,
                        });
                        heap.push(Queued(via_here, far));
                    }
                }
            }
        }
        found
    }

    /// Totals and path from `node` to the area's snap point.
    fn follow(&self, found: &Search, mut node: u32, at: &Snap) -> (Cum, Vec<(f64, f64)>) {
        let mut total = Cum::default();
        let mut path = Vec::new();
        loop {
            match found.via[node as usize].expect("node was reached") {
                Via::Edge { edge, next } => {
                    let edge = &self.graph.edges[edge as usize];
                    let (from, to) = if edge.from == node {
                        (EdgePos::START, edge.end())
                    } else {
                        (edge.end(), EdgePos::START)
                    };
                    total = total + edge.measure(from, to);
                    path.extend(edge.path(from, to));
                    node = next;
                }
                Via::Arrive { pos } => {
                    let edge = &self.graph.edges[at.edge as usize];
                    total = total + edge.measure(pos, at.pos);
                    path.extend(edge.path(pos, at.pos));
                    return (total, path);
                }
            }
        }
    }

    /// Up to `k` approaches to `area` (snapped at `at`) from distinct lots.
    fn approaches(
        &self,
        area: (f64, f64),
        at: &Snap,
        lots: &[(usize, (f64, f64), Snap)],
        k: usize,
    ) -> Vec<Approach> {
        let g = self.graph;
        let search = self.search(at);
        let arrive = self.off_trail((at.lat, at.lon), area);

        // Best way from each lot onto the search, without building paths.
        let mut candidates: Vec<(f64, usize, Option<u32>)> = lots
            .iter()
            .enumerate()
            .filter_map(|(li, (_, p, ps))| {
                let e = &g.edges[ps.edge as usize];
                let leave = self.off_trail(*p, (ps.lat, ps.lon)).t_fwd_s;
                let mut best: Option<(f64, Option<u32>)> = None;
                let mut offer = |t: f64, via: Option<u32>| {
                    if t.is_finite() && best.is_none_or(|(b, _)| t < b) {
                        best = Some((t, via));
                    }
                };
                for (node, pos) in [(e.from, EdgePos::START), (e.to, e.end())] {
                    offer(
                        e.measure(ps.pos, pos).t_fwd_s + search.time[node as usize],
                        Some(node),
                    );
                }
                if ps.edge == at.edge {
                    offer(e.measure(ps.pos, at.pos).t_fwd_s, None);
                }
                best.map(|(t, via)| (leave + t + arrive.t_fwd_s, li, via))
            })
            .collect();
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));

        let mut chosen: Vec<[f64; 2]> = Vec::new();
        let mut out = Vec::new();
        for (_, li, via) in candidates {
            let (poi, p, ps) = &lots[li];
            let pxy = g.proj.project(p.0, p.1);
            if chosen.iter().any(|c| dist(*c, pxy) < SAME_LOT_M) {
                continue;
            }
            chosen.push(pxy);

            let e = &g.edges[ps.edge as usize];
            let leave = self.off_trail(*p, (ps.lat, ps.lon));
            let mut path = vec![*p, (ps.lat, ps.lon)];
            let mut total = leave;
            if let Some(node) = via {
                let pos = if node == e.from {
                    EdgePos::START
                } else {
                    e.end()
                };
                total = total + e.measure(ps.pos, pos);
                path.extend(e.path(ps.pos, pos));
                let (rest, rest_path) = self.follow(&search, node, at);
                total = total + rest;
                path.extend(rest_path);
            } else {
                // Lot and area on the same edge: walk straight along it.
                total = total + e.measure(ps.pos, at.pos);
                path.extend(e.path(ps.pos, at.pos));
            }
            total = total + arrive;
            path.push(area);
            path.dedup();
            out.push(Approach {
                poi: *poi,
                length_m: total.len_m,
                off_trail_m: leave.len_m + arrive.len_m,
                gain_m: total.gain_m,
                loss_m: total.loss_m,
                seconds: total.t_fwd_s,
                geometry: path,
            });
            if out.len() == k {
                break;
            }
        }
        out
    }
}

/// Plans approaches for every area.
#[must_use]
pub fn plan(
    graph: &TrailGraph,
    dem: &Dem,
    cfg: &ApproachConfig,
    bbox: &crate::Bbox,
    areas: &[LeafArea],
    parkings: &[Parking],
) -> Plan {
    let mut pois: Vec<Parking> = parkings
        .iter()
        .filter(|p| bbox.contains(p.lat, p.lon))
        .cloned()
        .collect();
    pois.sort_by_key(|p| (p.osm_type.as_str(), p.osm_id));

    let router = Router::new(graph, dem, cfg.speed_model, cfg.off_trail_factor);
    let lots: Vec<(usize, (f64, f64), Snap)> = pois
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            router
                .snap(p.lat, p.lon, cfg.max_snap_m, |_| true)
                .map(|s| (i, (p.lat, p.lon), s))
        })
        .collect();
    // Areas only snap to trails that some parking lot connects to.
    let reachable: HashSet<u32> = lots
        .iter()
        .map(|(_, _, s)| graph.edge_component(s.edge))
        .collect();

    // Each area is an independent search over shared, read-only data, so
    // they run in parallel; collect() keeps input order.
    let results = areas
        .par_iter()
        .map(|a| {
            let outcome = if reachable.is_empty() {
                Outcome::NoRoute
            } else {
                match router.snap(a.lat, a.lon, cfg.max_snap_m, |e| {
                    reachable.contains(&graph.edge_component(e))
                }) {
                    None => Outcome::NoTrailNearby,
                    Some(at) => {
                        let found =
                            router.approaches((a.lat, a.lon), &at, &lots, cfg.parkings_per_area);
                        if found.is_empty() {
                            Outcome::NoRoute
                        } else {
                            Outcome::Found(found)
                        }
                    }
                }
            };
            (a.clone(), outcome)
        })
        .collect();
    Plan { pois, results }
}

/// The plan as a `GeoJSON` `FeatureCollection` for eyeballing in any map
/// viewer: approach lines, area points and parking points.
#[must_use]
pub fn to_geojson(plan: &Plan) -> Value {
    let pt = |lat: f64, lon: f64| json!({ "type": "Point", "coordinates": [lon, lat] });
    let mut features: Vec<Value> = plan
        .pois
        .iter()
        .map(|p| {
            json!({ "type": "Feature", "geometry": pt(p.lat, p.lon),
                "properties": { "kind": "parking", "name": p.name,
                    "osm": format!("{}/{}", p.osm_type.as_str(), p.osm_id) } })
        })
        .collect();
    for (area, outcome) in &plan.results {
        features.push(
            json!({ "type": "Feature", "geometry": pt(area.lat, area.lon),
            "properties": { "kind": "area", "name": area.name, "uuid": area.uuid,
                "status": outcome.status() } }),
        );
        if let Outcome::Found(list) = outcome {
            for (rank, a) in list.iter().enumerate() {
                let coords: Vec<_> = a
                    .geometry
                    .iter()
                    .map(|(lat, lon)| json!([lon, lat]))
                    .collect();
                features.push(json!({ "type": "Feature",
                    "geometry": { "type": "LineString", "coordinates": coords },
                    "properties": { "kind": "approach", "area": area.name, "rank": rank + 1,
                        "parking": plan.pois[a.poi].name,
                        "minutes": (a.seconds / 6.0).round() / 10.0,
                        "length_m": a.length_m.round(), "gain_m": a.gain_m.round(),
                        "off_trail_m": a.off_trail_m.round() } }));
            }
        }
    }
    json!({ "type": "FeatureCollection", "features": features })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osm::OsmType;
    use crate::trails::tests::{bbox, extract, flat_dem};

    fn cfg() -> ApproachConfig {
        ApproachConfig::default()
    }

    fn lot(id: i64, lat: f64, lon: f64) -> Parking {
        Parking {
            osm_type: OsmType::Node,
            osm_id: id,
            name: Some(format!("Lot {id}")),
            lat,
            lon,
        }
    }

    fn area(name: &str, lat: f64, lon: f64) -> LeafArea {
        LeafArea {
            uuid: format!("uuid-{name}"),
            name: name.into(),
            lat,
            lon,
        }
    }

    /// A ladder:   1 --- 2 --- 3     (way 10, along lat 43.40)
    ///             |           |
    ///             4 --------- 5     (way 30, along lat 43.401)
    /// with rungs 1-4 (way 20) and 3-5 (way 40). Edges are ~81 m east-west
    /// per 0.001 deg and ~111 m north-south.
    fn ladder() -> TrailGraph {
        let ex = extract(
            &[
                (10, &[1, 2, 3]),
                (20, &[1, 4]),
                (30, &[4, 5]),
                (40, &[3, 5]),
            ],
            &[
                (1, 43.400, -89.702),
                (2, 43.400, -89.701),
                (3, 43.400, -89.700),
                (4, 43.401, -89.702),
                (5, 43.401, -89.700),
            ],
        );
        TrailGraph::build(&ex, &bbox(), &flat_dem(), SpeedModel::Tobler)
    }

    #[test]
    fn snaps_to_the_nearest_segment_with_a_fraction() {
        let g = ladder();
        let dem = flat_dem();
        let r = Router::new(&g, &dem, SpeedModel::Tobler, 0.6);
        // 0.0001 deg (~11 m) south of the midpoint of 1-2.
        let s = r.snap(43.3999, -89.7015, 100.0, |_| true).unwrap();
        assert!((s.dist_m - 11.1).abs() < 0.2, "{s:?}");
        assert!((s.lat - 43.400).abs() < 1e-9 && (s.lon + 89.7015).abs() < 1e-9);
        assert!(
            r.snap(43.3999, -89.7015, 5.0, |_| true).is_none(),
            "beyond max"
        );
        assert!(
            r.snap(43.3999, -89.7015, 100.0, |_| false).is_none(),
            "filtered"
        );
    }

    #[test]
    fn finds_the_shortest_route_and_its_geometry() {
        let g = ladder();
        let dem = flat_dem();
        // Lot near node 4, area near node 3: the best route is 4-1-2-3
        // (~273 m) or 4-5-3 (~273 m)... make it asymmetric: the area sits
        // just south of node 3, so routes end along the 1-2-3 way.
        let plan = plan(
            &g,
            &dem,
            &cfg(),
            &bbox(),
            &[area("A", 43.3999, -89.7005)],
            &[lot(1, 43.4011, -89.702)],
        );
        let Outcome::Found(list) = &plan.results[0].1 else {
            panic!("{:?}", plan.results[0].1)
        };
        assert_eq!(list.len(), 1);
        let a = &list[0];
        // Lot -> node 4 (~11 m off-trail) -> 1 (111 m) -> 2 -> halfway to 3
        // (~122 m) -> area (~11 m off-trail): ~255 m, shorter than going
        // round via 5-3 (~182 m along 4-5, 111 m down, 41 m back west).
        assert!((a.length_m - 255.4).abs() < 2.0, "{a:?}");
        assert!((a.off_trail_m - 22.2).abs() < 0.5, "{a:?}");
        assert_eq!(a.geometry.first(), Some(&(43.4011, -89.702)));
        assert_eq!(a.geometry.last(), Some(&(43.3999, -89.7005)));
        // The path passes through node 1's corner.
        assert!(a.geometry.contains(&(43.400, -89.702)), "{:?}", a.geometry);
        // Geometry length matches the reported length.
        let p = &g.proj;
        let geo_len: f64 = a
            .geometry
            .windows(2)
            .map(|w| dist(p.project(w[0].0, w[0].1), p.project(w[1].0, w[1].1)))
            .sum();
        assert!(
            (geo_len - a.length_m).abs() < 0.5,
            "{geo_len} vs {}",
            a.length_m
        );
    }

    #[test]
    fn lot_and_area_on_the_same_edge_walk_directly() {
        let g = ladder();
        let dem = flat_dem();
        let plan = plan(
            &g,
            &dem,
            &cfg(),
            &bbox(),
            &[area("A", 43.4001, -89.7012)],
            &[lot(1, 43.4001, -89.7018)],
        );
        let Outcome::Found(list) = &plan.results[0].1 else {
            panic!()
        };
        // ~11 m off + ~49 m along + ~11 m off.
        assert!((list[0].length_m - 70.8).abs() < 1.0, "{:?}", list[0]);
    }

    #[test]
    fn returns_distinct_lots_best_first() {
        let g = ladder();
        let dem = flat_dem();
        let lots = [
            lot(1, 43.4011, -89.702),   // near node 4, far
            lot(2, 43.3999, -89.7001),  // near node 3, close
            lot(3, 43.39995, -89.7001), // same lot as 2, 5 m away and closer to the trail
        ];
        let plan = plan(
            &g,
            &dem,
            &cfg(),
            &bbox(),
            &[area("A", 43.3999, -89.7005)],
            &lots,
        );
        let Outcome::Found(list) = &plan.results[0].1 else {
            panic!()
        };
        assert_eq!(list.len(), 2, "lots 2 and 3 are the same lot");
        assert!(list[0].seconds < list[1].seconds);
        // Lot 3 is a few meters closer to the trail, so it represents the pair.
        assert_eq!(plan.pois[list[0].poi].osm_id, 3);
        assert_eq!(plan.pois[list[1].poi].osm_id, 1);
    }

    #[test]
    fn areas_far_from_connected_trails_are_flagged() {
        let g = ladder();
        let dem = flat_dem();
        let plan = plan(
            &g,
            &dem,
            &cfg(),
            &bbox(),
            &[area("far", 43.45, -89.70)],
            &[lot(1, 43.4011, -89.702)],
        );
        assert_eq!(plan.results[0].1, Outcome::NoTrailNearby);
    }

    #[test]
    fn no_parking_means_no_route() {
        let g = ladder();
        let dem = flat_dem();
        let plan = plan(
            &g,
            &dem,
            &cfg(),
            &bbox(),
            &[area("A", 43.3999, -89.7005)],
            &[],
        );
        assert_eq!(plan.results[0].1, Outcome::NoRoute);
    }

    #[test]
    fn areas_ignore_trails_no_lot_connects_to() {
        // An isolated path right next to the area, and the connected ladder
        // farther away: the area must snap to the ladder.
        let mut ex = extract(
            &[
                (10, &[1, 2, 3]),
                (20, &[1, 4]),
                (30, &[4, 5]),
                (40, &[3, 5]),
                (99, &[8, 9]),
            ],
            &[
                (1, 43.400, -89.702),
                (2, 43.400, -89.701),
                (3, 43.400, -89.700),
                (4, 43.401, -89.702),
                (5, 43.401, -89.700),
                (8, 43.3995, -89.7006),
                (9, 43.3995, -89.7004),
            ],
        );
        ex.parkings.clear();
        let g = TrailGraph::build(&ex, &bbox(), &flat_dem(), SpeedModel::Tobler);
        let dem = flat_dem();
        let plan = plan(
            &g,
            &dem,
            &cfg(),
            &bbox(),
            &[area("A", 43.3996, -89.7005)],
            &[lot(1, 43.4011, -89.702)],
        );
        let Outcome::Found(list) = &plan.results[0].1 else {
            panic!()
        };
        assert!(
            list[0].off_trail_m > 40.0,
            "snapped to the isolated path: {:?}",
            list[0]
        );
    }

    #[test]
    fn dijkstra_matches_brute_force_on_the_ladder() {
        // Every node's time to the area must equal Bellman-Ford's answer
        // over the same direction-aware costs.
        let graph = ladder();
        let dem = flat_dem();
        let router = Router::new(&graph, &dem, SpeedModel::Tobler, 0.6);
        let at = router.snap(43.3999, -89.7005, 100.0, |_| true).unwrap();
        let found = router.search(&at);

        let count = graph.nodes.len();
        let mut best = vec![f64::INFINITY; count];
        let start = &graph.edges[at.edge as usize];
        best[start.from as usize] = start.measure(EdgePos::START, at.pos).t_fwd_s;
        best[start.to as usize] =
            best[start.to as usize].min(start.measure(start.end(), at.pos).t_fwd_s);
        for _ in 0..count {
            for edge in &graph.edges {
                let total = edge.total();
                let (from, to) = (edge.from as usize, edge.to as usize);
                best[from] = best[from].min(best[to] + total.t_fwd_s);
                best[to] = best[to].min(best[from] + total.t_rev_s);
            }
        }
        for node in 0..count {
            assert!(
                (found.time[node] - best[node]).abs() < 1e-9,
                "node {node}: {} vs {}",
                found.time[node],
                best[node]
            );
        }
    }

    #[test]
    fn geojson_has_lines_points_and_status() {
        let g = ladder();
        let dem = flat_dem();
        let plan = plan(
            &g,
            &dem,
            &cfg(),
            &bbox(),
            &[area("A", 43.3999, -89.7005), area("far", 43.45, -89.70)],
            &[lot(1, 43.4011, -89.702)],
        );
        let gj = to_geojson(&plan);
        let kinds: Vec<_> = gj["features"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["properties"]["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["parking", "area", "approach", "area"]);
        assert_eq!(gj["features"][3]["properties"]["status"], "no_trail_nearby");
        assert_eq!(gj["features"][2]["geometry"]["type"], "LineString");
    }
}
