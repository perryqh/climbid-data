//! End-to-end `build` on the Devils Lake fixtures with a mock tile server:
//! the pack's contents, its manifest, reproducibility, and failure modes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use climbid_data_core::AreaConfig;
use climbid_data_core::build::{BuildError, BuildOptions, Manifest, build, sha256_file};
use climbid_data_core::openbeta::MemorySource;
use climbid_data_core::pmtiles::Reader;
use climbid_data_core::tiles::{BasemapConfig, Endpoints, FetchPolicy, SourceSpec, TileCache};

const JPEG: &[u8] = &[0xFF, 0xD8, 0xFF, 0xE0, 0, 16, b'J', b'F', b'I', b'F'];

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

/// The real config with small basemaps (z13-14) to keep the test fast.
fn config() -> AreaConfig {
    let mut cfg = AreaConfig::load(&repo_path("areas/devils_lake.toml")).unwrap();
    cfg.basemaps = vec![
        BasemapConfig {
            name: "imagery".into(),
            sources: vec![
                SourceSpec::UsgsXyz {
                    service: "USGSImageryTopo".into(),
                    min_zoom: 13,
                    max_zoom: 13,
                },
                SourceSpec::Naip {
                    min_zoom: 14,
                    max_zoom: 14,
                },
            ],
        },
        BasemapConfig {
            name: "topo".into(),
            sources: vec![SourceSpec::UsgsXyz {
                service: "USGSTopo".into(),
                min_zoom: 13,
                max_zoom: 14,
            }],
        },
    ];
    cfg
}

fn tile_server() -> mockito::ServerGuard {
    let mut server = mockito::Server::new();
    server
        .mock("GET", mockito::Matcher::Regex("^/USGS".into()))
        .with_body(JPEG)
        .create();
    let mut naip = JPEG.to_vec();
    naip.resize(800, 9); // NAIP treats tiny bodies as "no imagery"
    server
        .mock("GET", mockito::Matcher::Regex("^/naip".into()))
        .with_body(naip)
        .create();
    server
}

fn options(
    out: &Path,
    cache: &Path,
    server: &mockito::ServerGuard,
    skip_tiles: bool,
) -> BuildOptions {
    BuildOptions {
        out_dir: out.to_owned(),
        osm: repo_path("fixtures/osm/devils_lake.osm.pbf"),
        dem: repo_path("fixtures/dem/devils_lake.tif"),
        openbeta_input: "snapshot devils_lake.json".into(),
        tile_cache: TileCache::new(cache),
        endpoints: Endpoints {
            usgs_basemap: server.url(),
            naip_export: format!("{}/naip", server.url()),
        },
        fetch: FetchPolicy {
            workers: 4,
            min_interval: Duration::ZERO,
            attempts: 2,
            base_backoff: Duration::from_millis(1),
            timeout: Duration::from_secs(5),
        },
        skip_tiles,
    }
}

fn run(opts: &BuildOptions) -> Result<Manifest, BuildError> {
    let mut src =
        MemorySource::from_snapshot(&repo_path("fixtures/openbeta/devils_lake.json")).unwrap();
    build(&config(), &mut src, opts, &|_| {})
}

#[test]
fn builds_a_complete_pack() {
    let server = tile_server();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pack");
    let m = run(&options(&out, &dir.path().join("cache"), &server, false)).unwrap();

    // Manifest contents.
    assert_eq!(m.pack_id, "devils_lake");
    assert_eq!(m.schema_version, 1);
    assert_eq!((m.stats.areas, m.stats.climbs), (529, 2642));
    assert_eq!(m.stats.leaf_areas, 438);
    assert!(m.stats.areas_with_approach > 380);
    let paths: Vec<_> = m.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["pack.db", "imagery.pmtiles", "topo.pmtiles"]);
    assert_eq!(m.inputs.osm.name, "devils_lake.osm.pbf");
    assert_eq!(m.inputs.osm.sha256.len(), 64);
    assert_eq!(m.inputs.approach.speed_model, "tobler");
    assert!(m.attribution.iter().any(|a| a.contains("OpenStreetMap")));
    assert!(m.attribution.iter().any(|a| a.contains("NAIP")));

    // Every listed file exists with the recorded size and checksum.
    for f in &m.files {
        let (sha, bytes) = sha256_file(&out.join(&f.path)).unwrap();
        assert_eq!(
            (sha.as_str(), bytes),
            (f.sha256.as_str(), f.bytes),
            "{}",
            f.path
        );
    }
    // The manifest on disk is the one returned.
    let on_disk: Manifest =
        serde_json::from_str(&std::fs::read_to_string(out.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(on_disk, m);

    // Tiles: imagery has z13 from USGS (9 tiles) and z14 from NAIP (30).
    let imagery = m.files[1].tiles.as_ref().unwrap();
    assert_eq!(
        (imagery.min_zoom, imagery.max_zoom, imagery.tiles),
        (13, 14, 39)
    );
    let mut r = Reader::open(&out.join("imagery.pmtiles")).unwrap();
    assert_eq!(r.get(13, 2053, 2996).unwrap().as_deref(), Some(JPEG));

    // pack.db holds both the OpenBeta and the trail tables.
    let conn = rusqlite::Connection::open(out.join("pack.db")).unwrap();
    for table in [
        "area",
        "climb",
        "climb_fts",
        "trail_edges",
        "approaches",
        "pois",
    ] {
        let n: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert!(n > 0, "{table} is empty");
    }
}

#[test]
fn builds_are_reproducible() {
    let server = tile_server();
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    let a = run(&options(&dir.path().join("a"), &cache, &server, false)).unwrap();
    // Second build: tiles now come from the cache, output must not change.
    let b = run(&options(&dir.path().join("b"), &cache, &server, false)).unwrap();
    assert_eq!(a, b);
    for f in [
        "manifest.json",
        "pack.db",
        "imagery.pmtiles",
        "topo.pmtiles",
    ] {
        assert_eq!(
            std::fs::read(dir.path().join("a").join(f)).unwrap(),
            std::fs::read(dir.path().join("b").join(f)).unwrap(),
            "{f} differs between builds"
        );
    }
}

#[test]
fn skip_tiles_builds_just_the_database() {
    let server = mockito::Server::new(); // no mocks: any request would fail
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pack");
    let m = run(&options(&out, &dir.path().join("cache"), &server, true)).unwrap();
    let paths: Vec<_> = m.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["pack.db"]);
    assert_eq!(
        m.inputs.basemaps.len(),
        0,
        "no basemaps recorded when skipped"
    );
    assert!(!out.join("imagery.pmtiles").exists());
}

#[test]
fn failed_tiles_stop_the_build_and_rerunning_retries_only_them() {
    // USGS is down; NAIP works.
    let mut server = mockito::Server::new();
    server
        .mock("GET", mockito::Matcher::Regex("^/USGS".into()))
        .with_status(503)
        .create();
    let mut naip = JPEG.to_vec();
    naip.resize(800, 9);
    server
        .mock("GET", mockito::Matcher::Regex("^/naip".into()))
        .with_body(naip)
        .create();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pack");
    let cache = dir.path().join("cache");
    let err = run(&options(&out, &cache, &server, false)).unwrap_err();
    assert!(
        matches!(&err, BuildError::TilesFailed { basemap, count: 9, .. } if basemap == "imagery"),
        "{err}"
    );
    assert!(err.to_string().contains("503"), "{err}");
    assert!(
        !out.join("manifest.json").exists(),
        "no manifest for a failed build"
    );

    // The server recovers: the rerun completes.
    let healthy = tile_server();
    run(&options(&out, &cache, &healthy, false)).unwrap();
    assert!(out.join("manifest.json").exists());
}

/// A retired or misnamed service answers 404 for everything. That must not
/// pass as "coverage gaps" and produce an archive with whole zooms missing.
#[test]
fn a_source_with_no_tiles_at_all_fails_the_build() {
    let mut server = mockito::Server::new();
    server
        .mock("GET", mockito::Matcher::Regex("^/USGSImageryTopo".into()))
        .with_status(404)
        .create();
    server
        .mock("GET", mockito::Matcher::Regex("^/USGSTopo".into()))
        .with_body(JPEG)
        .create();
    let mut naip = JPEG.to_vec();
    naip.resize(800, 9);
    server
        .mock("GET", mockito::Matcher::Regex("^/naip".into()))
        .with_body(naip)
        .create();
    let dir = tempfile::tempdir().unwrap();
    let err = run(&options(
        &dir.path().join("pack"),
        &dir.path().join("cache"),
        &server,
        false,
    ))
    .unwrap_err();
    assert!(
        matches!(&err, BuildError::SourceEmpty { source_key, missing: 9, .. } if source_key == "usgs-USGSImageryTopo"),
        "{err}"
    );
}
