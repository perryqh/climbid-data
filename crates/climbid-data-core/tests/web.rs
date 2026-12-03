//! The web demo's data export, from a real Devils Lake pack.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use climbid_data_core::AreaConfig;
use climbid_data_core::build::{BuildOptions, build};
use climbid_data_core::openbeta::MemorySource;
use climbid_data_core::tiles::{Endpoints, FetchPolicy, TileCache};
use climbid_data_core::web;
use serde_json::Value;

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

struct Fixture {
    _dir: tempfile::TempDir,
    pack: PathBuf,
    data: PathBuf,
    stats: web::WebStats,
}

/// One pack (without tiles) and one export, shared by the tests.
fn fixture() -> &'static Fixture {
    static F: OnceLock<Fixture> = OnceLock::new();
    F.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let pack = dir.path().join("pack");
        let cfg = AreaConfig::load(&repo_path("areas/devils_lake.toml")).unwrap();
        let mut src =
            MemorySource::from_snapshot(&repo_path("fixtures/openbeta/devils_lake.json")).unwrap();
        let opts = BuildOptions {
            out_dir: pack.clone(),
            osm: cfg.inputs.osm.clone().unwrap(),
            dem: cfg.inputs.dem.clone().unwrap(),
            openbeta_input: "snapshot".into(),
            tile_cache: TileCache::new(dir.path().join("cache")),
            endpoints: Endpoints::default(),
            fetch: FetchPolicy::default(),
            skip_tiles: true,
        };
        build(&cfg, &mut src, &opts, &|_| {}).unwrap();
        let data = dir.path().join("data");
        let stats = web::write(&pack, &data).unwrap();
        Fixture {
            _dir: dir,
            pack,
            data,
            stats,
        }
    })
}

fn read(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixture().data.join(name)).unwrap()).unwrap()
}

fn kind<'a>(geo: &'a Value, k: &str) -> Vec<&'a Value> {
    geo["features"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|f| f["properties"]["kind"] == k)
        .collect()
}

#[test]
fn exports_every_leaf_area_with_its_status() {
    let f = fixture();
    assert_eq!(f.stats.areas, 438);
    let geo = read("pack.geojson");
    let areas = read("areas.json");
    let points = kind(&geo, "area");
    assert_eq!(points.len(), 438);
    assert_eq!(areas.as_object().unwrap().len(), 438);
    let ok = points
        .iter()
        .filter(|p| p["properties"]["status"] == "ok")
        .count();
    assert_eq!(ok, 389, "matches the build's approach coverage");
    for p in &points {
        let uuid = p["properties"]["uuid"].as_str().unwrap();
        let detail = &areas[uuid];
        assert_eq!(detail["name"], p["properties"]["name"], "{uuid}");
        assert_eq!(detail["status"], p["properties"]["status"], "{uuid}");
        assert_eq!(
            detail["climbs"].as_array().unwrap().len() as u64,
            p["properties"]["climbs"].as_u64().unwrap()
        );
    }
}

#[test]
fn approaches_agree_between_map_and_panel_and_are_ranked() {
    let geo = read("pack.geojson");
    let areas = read("areas.json");
    let lines = kind(&geo, "approach");
    assert_eq!(lines.len(), fixture().stats.approaches);
    let panel_total: usize = areas
        .as_object()
        .unwrap()
        .values()
        .map(|a| a["approaches"].as_array().unwrap().len())
        .sum();
    assert_eq!(lines.len(), panel_total);
    for a in areas.as_object().unwrap().values() {
        let list = a["approaches"].as_array().unwrap();
        let ranks: Vec<u64> = list.iter().map(|x| x["rank"].as_u64().unwrap()).collect();
        assert_eq!(
            ranks,
            (1..=ranks.len() as u64).collect::<Vec<_>>(),
            "{}",
            a["name"]
        );
        let minutes: Vec<f64> = list
            .iter()
            .map(|x| x["minutes"].as_f64().unwrap())
            .collect();
        assert!(
            minutes.windows(2).all(|w| w[0] <= w[1]),
            "{}: {minutes:?}",
            a["name"]
        );
        if a["status"] != "ok" {
            assert_eq!(
                list.len(),
                0,
                "{} has no route but lists approaches",
                a["name"]
            );
        }
    }
    for l in lines {
        assert!(l["geometry"]["coordinates"].as_array().unwrap().len() >= 2);
    }
}

#[test]
fn geometry_stays_near_the_bbox() {
    let summary = read("pack.json");
    let b: Vec<f64> = summary["bbox"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_f64().unwrap())
        .collect();
    let geo = read("pack.geojson");
    let margin = 0.01; // parking-to-trail stretches can poke past the edge
    for f in geo["features"].as_array().unwrap() {
        let g = &f["geometry"];
        let coords: Vec<&Value> = if g["type"] == "Point" {
            vec![&g["coordinates"]]
        } else {
            g["coordinates"].as_array().unwrap().iter().collect()
        };
        for c in coords {
            let (lon, lat) = (c[0].as_f64().unwrap(), c[1].as_f64().unwrap());
            assert!(
                lon >= b[0] - margin
                    && lon <= b[2] + margin
                    && lat >= b[1] - margin
                    && lat <= b[3] + margin,
                "{lon},{lat} outside the bbox"
            );
        }
    }
}

#[test]
fn summary_carries_name_stats_and_attribution() {
    let s = read("pack.json");
    assert_eq!(s["name"], "Devils Lake");
    assert_eq!(s["stats"]["climbs"], 2642);
    assert_eq!(s["approach"]["max_snap_m"], 250.0);
    assert!(
        s["attribution"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a.as_str().unwrap().contains("OpenStreetMap"))
    );
}

#[test]
fn export_is_deterministic() {
    let f = fixture();
    let again = f.data.with_file_name("data-again");
    web::write(&f.pack, &again).unwrap();
    for name in ["pack.geojson", "areas.json", "pack.json"] {
        assert_eq!(
            std::fs::read(f.data.join(name)).unwrap(),
            std::fs::read(again.join(name)).unwrap(),
            "{name}"
        );
    }
}

#[test]
fn a_directory_without_a_pack_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = web::write(dir.path(), &dir.path().join("out")).unwrap_err();
    assert!(err.to_string().contains("manifest.json"), "{err}");
}
