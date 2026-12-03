use std::path::Path;
use std::process::Command;

fn climbid_data() -> Command {
    Command::new(env!("CARGO_BIN_EXE_climbid-data"))
}

fn repo_root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

#[test]
fn help_lists_subcommands() {
    let out = climbid_data().arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("check-config"), "{stdout}");
}

#[test]
fn check_config_accepts_devils_lake() {
    let out = climbid_data()
        .arg("check-config")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("Devils Lake (devils_lake)"), "{stdout}");
}

#[test]
fn check_config_fails_on_missing_file() {
    let out = climbid_data()
        .args(["check-config", "does/not/exist.toml"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("could not read"), "{stderr}");
}

#[test]
fn check_config_reports_validation_errors() {
    let dir = std::env::temp_dir().join(format!("climbid-data-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bad.toml");
    let good = std::fs::read_to_string(repo_root().join("areas/devils_lake.toml")).unwrap();
    std::fs::write(&path, good.replace("south = 43.385", "south = 44.0")).unwrap();

    let out = climbid_data()
        .arg("check-config")
        .arg(&path)
        .output()
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("south (44) must be less than north"),
        "{stderr}"
    );
}

#[test]
fn version_matches_the_crate() {
    let out = climbid_data().arg("--version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout.trim(),
        concat!("climbid-data ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_subcommand_is_a_usage_error() {
    let out = climbid_data().arg("frobnicate").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "clap exits 2 on usage errors");
}

const SNAPSHOT: &str = "fixtures/openbeta/devils_lake.json";

fn count(db: &Path, table: &str) -> i64 {
    rusqlite::Connection::open(db)
        .unwrap()
        .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
        .unwrap()
}

#[test]
fn openbeta_from_snapshot_writes_the_pack_db() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("pack.db");
    let out = climbid_data()
        .arg("openbeta")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("--out")
        .arg(&db)
        .arg("--snapshot")
        .arg(repo_root().join(SNAPSHOT))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("wrote 529 areas, 2642 climbs"), "{stdout}");
    assert_eq!(count(&db, "area"), 529);
    assert_eq!(count(&db, "climb"), 2642);
}

/// Split the snapshot into one cached response per area, the layout the
/// online run leaves behind, then build fully offline from it.
#[test]
fn openbeta_offline_builds_from_a_populated_cache() {
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("cache");
    std::fs::create_dir(&cache).unwrap();
    let snap: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(repo_root().join(SNAPSHOT)).unwrap())
            .unwrap();
    for (uuid, area) in snap["areas"].as_object().unwrap() {
        std::fs::write(cache.join(format!("{uuid}.json")), area.to_string()).unwrap();
    }

    let db = dir.path().join("pack.db");
    let out = climbid_data()
        .arg("openbeta")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("-o")
        .arg(&db)
        .arg("--cache-dir")
        .arg(&cache)
        .arg("--offline")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("cache: 529 hits, 0 fetched"), "{stderr}");
    assert_eq!(count(&db, "climb"), 2642);
}

#[test]
fn openbeta_offline_with_an_empty_cache_fails_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("pack.db");
    let out = climbid_data()
        .arg("openbeta")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("-o")
        .arg(&db)
        .arg("--cache-dir")
        .arg(dir.path().join("empty"))
        .arg("--offline")
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("is not in the offline cache"), "{stderr}");
    assert!(!db.exists(), "no pack should be written on failure");
}

#[test]
fn openbeta_snapshot_and_offline_are_mutually_exclusive() {
    let out = climbid_data()
        .args(["openbeta", "areas/devils_lake.toml", "-o", "x.db"])
        .args(["--snapshot", SNAPSHOT, "--offline"])
        .current_dir(repo_root())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}

fn approaches_cmd(pack: &Path, extra: &[&str]) -> std::process::Output {
    climbid_data()
        .arg("approaches")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("--pack")
        .arg(pack)
        .arg("--osm")
        .arg(repo_root().join("fixtures/osm/devils_lake.osm.pbf"))
        .arg("--dem")
        .arg(repo_root().join("fixtures/dem/devils_lake.tif"))
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn approaches_adds_trail_tables_and_geojson_to_a_pack() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("pack.db");
    let built = climbid_data()
        .arg("openbeta")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("-o")
        .arg(&db)
        .arg("--snapshot")
        .arg(repo_root().join(SNAPSHOT))
        .output()
        .unwrap();
    assert!(built.status.success());

    let geojson = dir.path().join("approaches.geojson");
    let out = approaches_cmd(&db, &["--geojson", geojson.to_str().unwrap()]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("trail graph:"), "{stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("of 438 leaf areas"), "{stdout}");
    assert!(stdout.contains("median"), "{stdout}");

    assert_eq!(count(&db, "climb"), 2642, "openbeta tables untouched");
    assert!(count(&db, "trail_edges") > 500);
    assert_eq!(
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT count(DISTINCT area_uuid) FROM approaches",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        438
    );

    let gj: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&geojson).unwrap()).unwrap();
    assert_eq!(gj["type"], "FeatureCollection");
    assert!(
        gj["features"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["properties"]["kind"] == "approach")
    );
}

#[test]
fn approaches_needs_an_existing_pack() {
    let dir = tempfile::tempdir().unwrap();
    let out = approaches_cmd(&dir.path().join("missing.db"), &[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("opening"), "{stderr}");
}

#[test]
fn approaches_on_a_db_without_areas_fails_clearly() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("empty.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("CREATE TABLE unrelated (x)")
        .unwrap();
    let out = approaches_cmd(&db, &[]);
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("reading leaf areas"), "{stderr}");
}

#[test]
fn build_writes_a_pack_directory() {
    let dir = tempfile::tempdir().unwrap();
    let out_dir = dir.path().join("pack");
    let out = climbid_data()
        .arg("build")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("--out-dir")
        .arg(&out_dir)
        .arg("--snapshot")
        .arg(repo_root().join(SNAPSHOT))
        .arg("--cache-dir")
        .arg(dir.path().join("cache"))
        .arg("--skip-tiles")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("Tiles: skipped"), "{stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("devils_lake: 529 areas, 2642 climbs"),
        "{stdout}"
    );

    let manifest: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out_dir.join("manifest.json")).unwrap())
            .unwrap();
    assert_eq!(manifest["files"][0]["path"], "pack.db");
    assert!(
        manifest["inputs"]["openbeta"]
            .as_str()
            .unwrap()
            .starts_with("snapshot devils_lake.json sha256:")
    );
    assert!(count(&out_dir.join("pack.db"), "approaches") > 400);
}

#[test]
fn build_without_inputs_explains_what_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("x.toml");
    let text = std::fs::read_to_string(repo_root().join("areas/devils_lake.toml")).unwrap();
    let start = text.find("[inputs]").unwrap();
    let end = text[start..].find("\n\n").unwrap() + start;
    std::fs::write(&config, format!("{}{}", &text[..start], &text[end..])).unwrap();
    let out = climbid_data()
        .arg("build")
        .arg(&config)
        .args(["-o", dir.path().join("p").to_str().unwrap(), "--skip-tiles"])
        .arg("--snapshot")
        .arg(repo_root().join(SNAPSHOT))
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("no OSM input"), "{stderr}");
}

#[test]
fn export_web_writes_the_demo_data() {
    let dir = tempfile::tempdir().unwrap();
    let pack = dir.path().join("pack");
    let built = climbid_data()
        .arg("build")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("-o")
        .arg(&pack)
        .arg("--snapshot")
        .arg(repo_root().join(SNAPSHOT))
        .arg("--skip-tiles")
        .output()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );

    let data = dir.path().join("site/data");
    let out = climbid_data()
        .arg("export-web")
        .arg(&pack)
        .arg("-o")
        .arg(&data)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("438 areas"), "{stdout}");
    for name in ["pack.geojson", "areas.json", "pack.json"] {
        let text = std::fs::read_to_string(data.join(name)).unwrap();
        serde_json::from_str::<serde_json::Value>(&text).unwrap();
    }
}
