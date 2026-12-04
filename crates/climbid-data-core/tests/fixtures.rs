//! Checks that the checked-in `OpenBeta` snapshot is valid and agrees with
//! `areas/devils_lake.toml`, so a bad refresh (an API error page saved as
//! data, a tree cut short) fails here first, with a clear message.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use climbid_data_core::AreaConfig;
use serde_json::Value;

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

fn devils_lake() -> AreaConfig {
    AreaConfig::load(&repo_path("areas/devils_lake.toml")).unwrap()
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
