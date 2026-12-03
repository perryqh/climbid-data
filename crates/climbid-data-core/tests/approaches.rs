//! Approach routing on the real Devils Lake fixtures: graph sanity,
//! invariants every approach must satisfy, coverage floors, and one
//! well-known approach as a regression guard.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use climbid_data_core::AreaConfig;
use climbid_data_core::approach::{self, Approach, LeafArea, Outcome, Plan};
use climbid_data_core::config::ApproachConfig;
use climbid_data_core::dem::Dem;
use climbid_data_core::geo::{LocalProjection, decode_polyline, dist};
use climbid_data_core::openbeta::{MemorySource, walk};
use climbid_data_core::osm::{self, OsmExtract};
use climbid_data_core::packdb;
use climbid_data_core::trails::TrailGraph;
use climbid_data_core::walking::SpeedModel;

/// Tobler's peak speed: nothing on foot is faster.
const MAX_SPEED_MPS: f64 = 6.0 / 3.6;

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

struct Fixture {
    cfg: AreaConfig,
    dem: Dem,
    extract: OsmExtract,
    graph: TrailGraph,
    areas: Vec<LeafArea>,
    plan: Plan,
}

fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let cfg = AreaConfig::load(&repo_path("areas/devils_lake.toml")).unwrap();
        let dem = Dem::load(&repo_path("fixtures/dem/devils_lake.tif")).unwrap();
        let extract = osm::read(
            &repo_path("fixtures/osm/devils_lake.osm.pbf"),
            Some(&cfg.bbox),
        )
        .unwrap();
        let graph = TrailGraph::build(&extract, &cfg.bbox, &dem, cfg.approach.speed_model);
        let mut src =
            MemorySource::from_snapshot(&repo_path("fixtures/openbeta/devils_lake.json")).unwrap();
        let tree = walk(&mut src, &cfg.openbeta_root, |_| {}).unwrap();
        let areas: Vec<LeafArea> = tree
            .areas
            .iter()
            .filter(|a| a.is_leaf)
            .map(|a| LeafArea {
                uuid: a.uuid.clone(),
                name: a.name.clone(),
                lat: a.lat.unwrap(),
                lon: a.lng.unwrap(),
            })
            .collect();
        let plan = approach::plan(
            &graph,
            &dem,
            &cfg.approach,
            &cfg.bbox,
            &areas,
            &extract.parkings,
        );
        Fixture {
            cfg,
            dem,
            extract,
            graph,
            areas,
            plan,
        }
    })
}

fn found(plan: &Plan) -> impl Iterator<Item = (&LeafArea, &Vec<Approach>)> {
    plan.results.iter().filter_map(|(a, o)| match o {
        Outcome::Found(list) => Some((a, list)),
        _ => None,
    })
}

fn proj(f: &Fixture) -> LocalProjection {
    f.graph.proj
}

#[test]
fn graph_is_sane() {
    let f = fixture();
    let g = &f.graph;
    assert!(g.nodes.len() > 500, "{} nodes", g.nodes.len());
    assert!(g.edges.len() > 500, "{} edges", g.edges.len());
    for (i, e) in g.edges.iter().enumerate() {
        let t = e.total();
        assert!(
            t.len_m > 0.0 && t.len_m.is_finite(),
            "edge {i} length {}",
            t.len_m
        );
        assert!(t.gain_m >= 0.0 && t.loss_m >= 0.0, "edge {i}");
        for secs in [t.t_fwd_s, t.t_rev_s] {
            assert!(
                secs * MAX_SPEED_MPS >= t.len_m - 1e-6,
                "edge {i} faster than 6 km/h"
            );
        }
        assert!(g.nodes[e.from as usize].ele_m.is_some(), "node off the DEM");
    }
    // Most of the network is one connected piece.
    let mut sizes = vec![0usize; g.component.iter().max().map_or(0, |&c| c as usize + 1)];
    for &c in &g.component {
        sizes[c as usize] += 1;
    }
    let main = sizes.into_iter().max().unwrap();
    assert!(
        main * 10 > g.nodes.len() * 9,
        "largest component {main} of {}",
        g.nodes.len()
    );
}

#[test]
fn every_approach_is_physically_consistent() {
    let f = fixture();
    let p = proj(f);
    let max_snap = f.cfg.approach.max_snap_m;
    for (area, list) in found(&f.plan) {
        assert!(!list.is_empty() && list.len() <= f.cfg.approach.parkings_per_area);
        for w in list.windows(2) {
            assert!(
                w[0].seconds <= w[1].seconds,
                "{}: not best-first",
                area.name
            );
        }
        for a in list {
            let lot = &f.plan.pois[a.poi];
            let straight = dist(p.project(lot.lat, lot.lon), p.project(area.lat, area.lon));
            let ctx = format!("{} from {:?}: {a:?}", area.name, lot.name);
            assert!(
                a.length_m >= straight - 1.0,
                "shorter than a straight line: {ctx}"
            );
            assert!(a.off_trail_m <= 2.0 * max_snap + 1e-6, "{ctx}");
            assert!(a.off_trail_m <= a.length_m + 1e-6, "{ctx}");
            assert!(
                a.seconds * MAX_SPEED_MPS >= a.length_m - 1e-6,
                "too fast: {ctx}"
            );
            assert!(a.seconds < 90.0 * 60.0, "over 90 minutes: {ctx}");
            assert_eq!(a.geometry.first(), Some(&(lot.lat, lot.lon)), "{ctx}");
            assert_eq!(a.geometry.last(), Some(&(area.lat, area.lon)), "{ctx}");
            let geo_len: f64 = a
                .geometry
                .windows(2)
                .map(|w| dist(p.project(w[0].0, w[0].1), p.project(w[1].0, w[1].1)))
                .sum();
            assert!(
                (geo_len - a.length_m).abs() <= 0.01 * a.length_m + 1.0,
                "geometry {geo_len} m vs length {}: {ctx}",
                a.length_m
            );
        }
    }
}

#[test]
fn coverage_floors() {
    let f = fixture();
    let ok = found(&f.plan).count();
    let total = f.areas.len();
    // Today: 389 of 438. Boulders scattered off-trail and a few towers are
    // the expected misses; a big drop means a regression in snapping.
    assert!(
        ok * 100 >= total * 85,
        "{ok} of {total} areas have approaches"
    );
    assert_eq!(f.plan.results.len(), total, "one outcome per area");
    assert!(
        f.plan.results.iter().all(|(_, o)| *o != Outcome::NoRoute),
        "parking is connected, so nothing should be unroutable"
    );
}

/// Balanced Rock Wall: a short, steep climb up the Balanced Rock trail from
/// the south shore. Loose bounds: this guards against regressions (lost
/// elevation, a broken snap), not against model tuning.
#[test]
fn balanced_rock_wall_is_a_short_steep_walk() {
    let f = fixture();
    let (_, list) = found(&f.plan)
        .find(|(a, _)| a.name == "Balanced Rock Wall")
        .expect("Balanced Rock Wall has an approach");
    let best = &list[0];
    let minutes = best.seconds / 60.0;
    assert!((10.0..30.0).contains(&minutes), "{minutes} min: {best:?}");
    assert!((40.0..150.0).contains(&best.gain_m), "{best:?}");
    assert!(best.length_m < 1200.0, "{best:?}");
}

#[test]
fn planning_is_deterministic() {
    let f = fixture();
    let again = approach::plan(
        &f.graph,
        &f.dem,
        &f.cfg.approach,
        &f.cfg.bbox,
        &f.areas,
        &f.extract.parkings,
    );
    assert_eq!(again.results, f.plan.results);
    assert_eq!(again.pois, f.plan.pois);
}

#[test]
fn naismith_gives_comparable_times() {
    let f = fixture();
    let cfg = ApproachConfig {
        speed_model: SpeedModel::Naismith,
        ..f.cfg.approach
    };
    let graph = TrailGraph::build(&f.extract, &f.cfg.bbox, &f.dem, SpeedModel::Naismith);
    let plan = approach::plan(
        &graph,
        &f.dem,
        &cfg,
        &f.cfg.bbox,
        &f.areas,
        &f.extract.parkings,
    );
    let tobler: Vec<f64> = found(&f.plan).map(|(_, l)| l[0].seconds).collect();
    let naismith: Vec<f64> = found(&plan).map(|(_, l)| l[0].seconds).collect();
    assert_eq!(tobler.len(), naismith.len(), "same areas are reachable");
    let ratio = naismith.iter().sum::<f64>() / tobler.iter().sum::<f64>();
    assert!(
        (0.5..2.0).contains(&ratio),
        "Naismith/Tobler total time ratio {ratio}"
    );
}

#[test]
fn pack_tables_round_trip() {
    let f = fixture();
    let mut conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch("CREATE TABLE pack_meta (key TEXT NOT NULL PRIMARY KEY, value TEXT)")
        .unwrap();
    packdb::write_trails(&mut conn, &f.graph, &f.plan).unwrap();
    // A second run replaces rather than duplicates.
    packdb::write_trails(&mut conn, &f.graph, &f.plan).unwrap();

    let count = |sql: &str| -> usize {
        let n: i64 = conn.query_row(sql, [], |r| r.get(0)).unwrap();
        usize::try_from(n).unwrap()
    };
    assert_eq!(
        count("SELECT count(*) FROM trail_nodes"),
        f.graph.nodes.len()
    );
    assert_eq!(
        count("SELECT count(*) FROM trail_edges"),
        f.graph.edges.len()
    );
    assert_eq!(count("SELECT count(*) FROM pois"), f.plan.pois.len());
    let expected_rows: usize = f
        .plan
        .results
        .iter()
        .map(|(_, o)| match o {
            Outcome::Found(l) => l.len(),
            _ => 1,
        })
        .sum();
    assert_eq!(count("SELECT count(*) FROM approaches"), expected_rows);
    assert_eq!(
        count("SELECT count(DISTINCT area_uuid) FROM approaches"),
        f.areas.len()
    );
    // Every approach geometry decodes and starts at its parking lot.
    let mut stmt = conn
        .prepare(
            "SELECT a.geometry, p.lat, p.lng FROM approaches a JOIN pois p ON p.id = a.poi_id
             WHERE a.status = 'ok'",
        )
        .unwrap();
    let rows: Vec<(String, f64, f64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(rows.len() > 300, "only {} ok approaches", rows.len());
    for (poly, lat, lng) in rows {
        let pts = decode_polyline(&poly).expect("valid polyline");
        assert!(pts.len() >= 2);
        assert!((pts[0].0 - lat).abs() < 1e-5 && (pts[0].1 - lng).abs() < 1e-5);
    }
    let attribution: String = conn
        .query_row(
            "SELECT value FROM pack_meta WHERE key = 'osm_attribution'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(attribution.contains("OpenStreetMap contributors"));
}
