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
