use std::path::Path;
use std::process::Command;

fn crag_pack() -> Command {
    Command::new(env!("CARGO_BIN_EXE_crag-pack"))
}

fn repo_root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
}

#[test]
fn help_lists_subcommands() {
    let out = crag_pack().arg("--help").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("check-config"), "{stdout}");
}

#[test]
fn check_config_accepts_devils_lake() {
    let out = crag_pack()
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
    let out = crag_pack()
        .args(["check-config", "does/not/exist.toml"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("could not read"), "{stderr}");
}

#[test]
fn check_config_reports_validation_errors() {
    let dir = std::env::temp_dir().join(format!("crag-pack-cli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bad.toml");
    let good = std::fs::read_to_string(repo_root().join("areas/devils_lake.toml")).unwrap();
    std::fs::write(&path, good.replace("south = 43.385", "south = 44.0")).unwrap();

    let out = crag_pack().arg("check-config").arg(&path).output().unwrap();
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
    let out = crag_pack().arg("--version").output().unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout.trim(),
        concat!("crag-pack ", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_subcommand_is_a_usage_error() {
    let out = crag_pack().arg("frobnicate").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "clap exits 2 on usage errors");
}
