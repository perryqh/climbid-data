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
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("devils_lake: 529 areas (438 with climbs), 2642 climbs"),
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
    assert_eq!(count(&out_dir.join("pack.db"), "climb"), 2642);
    assert!(
        !out_dir.join("imagery.pmtiles").exists(),
        "no basemaps any more"
    );
}
