//! Checks that the checked-in fixtures are valid and agree with
//! `areas/devils_lake.toml`. Later milestones build on these files, so a bad
//! refresh (wrong bbox, truncated download, an API error page saved as data)
//! should fail here first, with a clear message.

use std::collections::HashSet;
use std::fs::File;
use std::path::{Path, PathBuf};

use climbid_data_core::AreaConfig;
use osmpbf::{Element, ElementReader};
use serde_json::Value;
use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::Tag;

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

fn devils_lake() -> AreaConfig {
    AreaConfig::load(&repo_path("areas/devils_lake.toml")).unwrap()
}

// ---------------------------------------------------------------- script

/// `scripts/fetch_fixtures.sh` repeats the root and bbox from the TOML (bash
/// can't read TOML). Catch the two drifting apart.
#[test]
fn fetch_script_matches_area_config() {
    let cfg = devils_lake();
    let script = std::fs::read_to_string(repo_path("scripts/fetch_fixtures.sh")).unwrap();

    let root_line = script
        .lines()
        .find(|l| l.starts_with("ROOT_UUID="))
        .expect("ROOT_UUID= line");
    assert_eq!(
        root_line.trim_start_matches("ROOT_UUID=").trim_matches('"'),
        cfg.openbeta_root
    );

    let bbox_line = script
        .lines()
        .find(|l| l.starts_with("SOUTH="))
        .expect("SOUTH= ... line");
    let value = |key: &str| -> f64 {
        bbox_line
            .split_whitespace()
            .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("{key} missing from {bbox_line:?}"))
            .parse()
            .unwrap()
    };
    let b = cfg.bbox;
    assert_eq!(
        [value("SOUTH"), value("WEST"), value("NORTH"), value("EAST")],
        [b.south(), b.west(), b.north(), b.east()]
    );
}

// ---------------------------------------------------------------- DEM

struct Dem {
    width: u32,
    height: u32,
    pixel_scale: Vec<f64>,
    tiepoint: Vec<f64>,
    elevations: Vec<f32>,
}

fn load_dem() -> Dem {
    let file = File::open(repo_path("fixtures/dem/devils_lake.tif")).unwrap();
    let mut dec = Decoder::new(file).expect("DEM is not a readable TIFF");
    let (width, height) = dec.dimensions().unwrap();
    let pixel_scale = dec.get_tag_f64_vec(Tag::ModelPixelScaleTag).unwrap();
    let tiepoint = dec.get_tag_f64_vec(Tag::ModelTiepointTag).unwrap();
    let DecodingResult::F32(elevations) = dec.read_image().unwrap() else {
        panic!("DEM is not float32");
    };
    Dem {
        width,
        height,
        pixel_scale,
        tiepoint,
        elevations,
    }
}

#[test]
fn dem_is_georeferenced_to_the_area_bbox() {
    let b = devils_lake().bbox;
    let dem = load_dem();
    assert_eq!((dem.width, dem.height), (1100, 550));

    // Tiepoint: raster (0, 0) maps to the bbox's north-west corner.
    let (sx, sy) = (dem.pixel_scale[0], dem.pixel_scale[1]);
    let (x0, y0) = (dem.tiepoint[3], dem.tiepoint[4]);
    assert!((x0 - b.west()).abs() < 1e-9, "origin lon {x0}");
    assert!((y0 - b.north()).abs() < 1e-9, "origin lat {y0}");

    // The raster's extent covers the bbox to within one pixel.
    let east = x0 + f64::from(dem.width) * sx;
    let south = y0 - f64::from(dem.height) * sy;
    assert!((east - b.east()).abs() <= sx, "east edge {east}");
    assert!((south - b.south()).abs() <= sy, "south edge {south}");
}

#[test]
fn dem_elevations_are_plausible_for_devils_lake() {
    let dem = load_dem();
    assert_eq!(
        dem.elevations.len(),
        (dem.width * dem.height) as usize,
        "pixel count"
    );
    assert!(
        dem.elevations.iter().all(|e| e.is_finite()),
        "DEM has NaN/inf (nodata) pixels"
    );
    let min = dem.elevations.iter().copied().fold(f32::INFINITY, f32::min);
    let max = dem
        .elevations
        .iter()
        .copied()
        .fold(f32::NEG_INFINITY, f32::max);
    // Meters. The clip runs from the low ground at its south-east corner
    // (about 236 m) to the bluff tops east of the lake (about 481 m). A flat
    // or wildly off raster means the service returned the wrong area or units.
    assert!((220.0..260.0).contains(&min), "min elevation {min} m");
    assert!((450.0..510.0).contains(&max), "max elevation {max} m");
}

/// The middle of Devils Lake is flat water at about 293 m (961 ft). Sampling
/// it checks the georeferencing and the units together: an offset raster
/// lands on the bluffs, and feet would read about 961.
#[test]
fn dem_reads_the_lake_surface_at_the_lake() {
    let dem = load_dem();
    let (lat, lon) = (43.4175, -89.7275);
    let col = ((lon - dem.tiepoint[3]) / dem.pixel_scale[0]).floor();
    let row = ((dem.tiepoint[4] - lat) / dem.pixel_scale[1]).floor();
    assert!((0.0..f64::from(dem.width)).contains(&col), "col {col}");
    assert!((0.0..f64::from(dem.height)).contains(&row), "row {row}");
    // In range and non-negative (checked above), so the casts are exact.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let (col, row) = (col as usize, row as usize);
    let e = dem.elevations[row * dem.width as usize + col];
    assert!((290.0..297.0).contains(&e), "lake surface reads {e} m");
}

// ---------------------------------------------------------------- OSM

#[derive(Default)]
struct OsmSummary {
    node_ids: HashSet<i64>,
    nodes_in_bbox: usize,
    ways: usize,
    walkable_ways: usize,
    climbing_features: usize,
    way_refs: Vec<i64>,
}

fn is_climbing(mut tags: impl Iterator<Item = (impl AsRef<str>, impl AsRef<str>)>) -> bool {
    tags.any(|(k, v)| {
        k.as_ref() == "climbing" || (k.as_ref() == "sport" && v.as_ref() == "climbing")
    })
}

fn load_osm() -> OsmSummary {
    let b = devils_lake().bbox;
    let reader = ElementReader::from_path(repo_path("fixtures/osm/devils_lake.osm.pbf"))
        .expect("OSM fixture is not a readable PBF");
    let mut s = OsmSummary::default();
    let add_node = |s: &mut OsmSummary, id: i64, lat: f64, lon: f64, climbing: bool| {
        s.node_ids.insert(id);
        if b.contains(lat, lon) {
            s.nodes_in_bbox += 1;
        }
        if climbing {
            s.climbing_features += 1;
        }
    };
    reader
        .for_each(|element| match element {
            Element::Node(n) => add_node(&mut s, n.id(), n.lat(), n.lon(), is_climbing(n.tags())),
            Element::DenseNode(n) => {
                add_node(&mut s, n.id(), n.lat(), n.lon(), is_climbing(n.tags()));
            }
            Element::Way(w) => {
                s.ways += 1;
                if w.tags().any(|(k, v)| {
                    k == "highway" && matches!(v, "path" | "footway" | "steps" | "track")
                }) {
                    s.walkable_ways += 1;
                }
                if is_climbing(w.tags()) {
                    s.climbing_features += 1;
                }
                s.way_refs.extend(w.refs());
            }
            Element::Relation(r) => {
                if is_climbing(r.tags()) {
                    s.climbing_features += 1;
                }
            }
        })
        .unwrap();
    s
}

#[test]
fn osm_clip_has_the_features_routing_needs() {
    let s = load_osm();
    assert!(
        s.nodes_in_bbox > 10_000,
        "{} nodes in bbox",
        s.nodes_in_bbox
    );
    assert!(s.ways > 1_000, "{} ways", s.ways);
    // Floors well below today's counts: they catch an empty or mis-clipped
    // extract, not ordinary OSM edits.
    assert!(s.walkable_ways > 200, "{} walkable ways", s.walkable_ways);
    assert!(
        s.climbing_features > 5,
        "{} climbing features",
        s.climbing_features
    );
}

/// The graph builder (M2) assumes every node a way references is present.
/// The fetch script asks Overpass for complete ways; check it delivered.
#[test]
fn osm_clip_ways_are_complete() {
    let s = load_osm();
    let missing: Vec<_> = s
        .way_refs
        .iter()
        .filter(|id| !s.node_ids.contains(id))
        .take(5)
        .collect();
    assert!(
        missing.is_empty(),
        "ways reference missing nodes, e.g. {missing:?}"
    );
}

// ---------------------------------------------------------------- OpenBeta

fn load_openbeta() -> Value {
    let text = std::fs::read_to_string(repo_path("fixtures/openbeta/devils_lake.json")).unwrap();
    serde_json::from_str(&text).expect("OpenBeta snapshot is not valid JSON")
}

fn children(area: &Value) -> impl Iterator<Item = &str> {
    area["children"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["uuid"].as_str().unwrap())
}

#[test]
fn openbeta_snapshot_is_for_the_configured_root() {
    let snap = load_openbeta();
    let root = devils_lake().openbeta_root;
    assert_eq!(snap["root"], root.as_str());
    assert_eq!(snap["license"], "CC0-1.0");
    assert_eq!(snap["areas"][&root]["areaName"], "Devil's Lake");
}

/// A snapshot cut short by API errors would be missing subtrees. The tree
/// must be whole: every child present, every area reachable from the root
/// exactly once, and the root's climb total equal to the climbs we hold.
#[test]
fn openbeta_snapshot_is_a_complete_tree() {
    let snap = load_openbeta();
    let areas = snap["areas"].as_object().unwrap();
    let root = snap["root"].as_str().unwrap();

    let mut seen = HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        assert!(
            seen.insert(id),
            "area {id} reached twice (cycle or shared child)"
        );
        let area = areas
            .get(id)
            .unwrap_or_else(|| panic!("child area {id} missing from snapshot"));
        stack.extend(children(area));
    }
    assert_eq!(seen.len(), areas.len(), "unreachable areas in snapshot");

    let climbs: usize = areas
        .values()
        .map(|a| a["climbs"].as_array().unwrap().len())
        .sum();
    assert_eq!(
        areas[root]["totalClimbs"].as_u64(),
        Some(climbs as u64),
        "root totalClimbs disagrees with the climbs in the snapshot"
    );
    assert!(climbs > 2_000, "only {climbs} climbs");
}

#[test]
fn openbeta_snapshot_areas_lie_in_the_bbox() {
    let b = devils_lake().bbox;
    let snap = load_openbeta();
    for (id, area) in snap["areas"].as_object().unwrap() {
        let lat = area["metadata"]["lat"].as_f64().unwrap();
        let lon = area["metadata"]["lng"].as_f64().unwrap();
        assert!(
            b.contains(lat, lon),
            "{} ({id}) at {lat},{lon} is outside the bbox",
            area["areaName"]
        );
    }
}

#[test]
fn openbeta_snapshot_climbs_have_the_fields_ingest_needs() {
    let snap = load_openbeta();
    for area in snap["areas"].as_object().unwrap().values() {
        for c in area["climbs"].as_array().unwrap() {
            let uuid = c["uuid"].as_str().unwrap_or_default();
            assert_eq!(uuid.len(), 36, "bad climb uuid {uuid:?}");
            assert!(
                c["name"].as_str().is_some_and(|n| !n.trim().is_empty()),
                "climb {uuid} has no name"
            );
            assert!(c["type"].is_object(), "climb {uuid} has no type");
            assert!(c["grades"].is_object(), "climb {uuid} has no grades");
        }
    }
}
