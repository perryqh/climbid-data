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

/// Writes the fixture pack.db to `dir/name` via `climbid-data openbeta`.
fn fixture_pack(dir: &Path, name: &str) -> std::path::PathBuf {
    let db = dir.join(name);
    let out = climbid_data()
        .arg("openbeta")
        .arg(repo_root().join("areas/devils_lake.toml"))
        .arg("-o")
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
    db
}

/// The fixture pack minus one climb, with another renamed: what a later
/// `OpenBeta` snapshot might give. Returns the pack and the removed climb's
/// (uuid, name).
fn edited_pack(dir: &Path) -> (std::path::PathBuf, String, String) {
    let db = fixture_pack(dir, "new.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    let (uuid, name): (String, String) = conn
        .query_row(
            "SELECT uuid, name FROM climb ORDER BY uuid LIMIT 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    conn.execute("DELETE FROM climb WHERE uuid = ?1", [&uuid])
        .unwrap();
    conn.execute(
        "UPDATE climb SET name = 'Renamed In Test' \
         WHERE uuid = (SELECT uuid FROM climb ORDER BY uuid DESC LIMIT 1)",
        [],
    )
    .unwrap();
    (db, uuid, name)
}

#[test]
fn diff_of_identical_packs_reports_no_changes() {
    let dir = tempfile::tempdir().unwrap();
    let a = fixture_pack(dir.path(), "a.db");
    let b = fixture_pack(dir.path(), "b.db");
    let out = climbid_data()
        .arg("diff")
        .arg(&a)
        .arg(&b)
        .arg("--fail-on-removed")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("- Old: 529 areas, 2642 climbs, schema 3"),
        "{stdout}"
    );
    assert!(stdout.contains("No areas or climbs changed."), "{stdout}");
}

#[test]
fn diff_lists_removed_and_renamed_climbs() {
    let dir = tempfile::tempdir().unwrap();
    let old = fixture_pack(dir.path(), "old.db");
    let (new, uuid, name) = edited_pack(dir.path());
    let out = climbid_data()
        .arg("diff")
        .arg(&old)
        .arg(&new)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "removals alone don't fail");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("- New: 529 areas, 2641 climbs"), "{stdout}");
    assert!(stdout.contains("## Removed climbs (1)"), "{stdout}");
    assert!(
        stdout.contains(&format!("- {name} `{uuid}` in ")),
        "{stdout}"
    );
    assert!(stdout.contains("## Renamed climbs (1)"), "{stdout}");
    assert!(stdout.contains("→ Renamed In Test `"), "{stdout}");
    assert!(!stdout.contains("Added climbs"), "{stdout}");
}

#[test]
fn diff_fail_on_removed_exits_2() {
    let dir = tempfile::tempdir().unwrap();
    let old = fixture_pack(dir.path(), "old.db");
    let (new, _, _) = edited_pack(dir.path());
    let out = climbid_data()
        .arg("diff")
        .arg(&old)
        .arg(&new)
        .arg("--fail-on-removed")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("1 climbs and 0 areas in"), "{stderr}");
    // The report still prints, so a script can show it.
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("## Removed climbs (1)"), "{stdout}");

    // Adding climbs is not a removal: reversed, the diff passes.
    let out = climbid_data()
        .arg("diff")
        .arg(&new)
        .arg(&old)
        .arg("--fail-on-removed")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("## Added climbs (1)"), "{stdout}");
}

#[test]
fn diff_json_is_machine_readable() {
    let dir = tempfile::tempdir().unwrap();
    let old = fixture_pack(dir.path(), "old.db");
    let (new, uuid, _) = edited_pack(dir.path());
    let out = climbid_data()
        .arg("diff")
        .arg(&old)
        .arg(&new)
        .arg("--json")
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["old"]["climbs"], 2642);
    assert_eq!(v["new"]["climbs"], 2641);
    assert_eq!(v["new"]["schema_version"], "3");
    assert_eq!(v["removed_climbs"].as_array().unwrap().len(), 1);
    assert_eq!(v["removed_climbs"][0]["uuid"], uuid.as_str());
    assert_eq!(v["renamed_climbs"][0]["new_name"], "Renamed In Test");
    assert_eq!(v["added_climbs"], serde_json::json!([]));
}

#[test]
fn diff_fails_clearly_on_a_missing_or_wrong_file() {
    let dir = tempfile::tempdir().unwrap();
    let good = fixture_pack(dir.path(), "good.db");
    let missing = dir.path().join("missing.db");
    let out = climbid_data()
        .arg("diff")
        .arg(&missing)
        .arg(&good)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("missing.db: no such file"), "{stderr}");

    let not_a_pack = dir.path().join("other.db");
    rusqlite::Connection::open(&not_a_pack)
        .unwrap()
        .execute_batch("CREATE TABLE t (x)")
        .unwrap();
    let out = climbid_data()
        .arg("diff")
        .arg(&good)
        .arg(&not_a_pack)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("other.db: not a pack.db (no area table)"),
        "{stderr}"
    );
}
