//! End-to-end `build` on the Devils Lake `OpenBeta` snapshot: the pack's
//! contents, its manifest and reproducibility.

use std::path::{Path, PathBuf};

use climbid_data_core::AreaConfig;
use climbid_data_core::build::{BuildOptions, Manifest, PACK_SCHEMA_VERSION, build, sha256_file};
use climbid_data_core::openbeta::MemorySource;

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

fn run(out: &Path) -> Manifest {
    let cfg = AreaConfig::load(&repo_path("areas/devils_lake.toml")).unwrap();
    let mut src =
        MemorySource::from_snapshot(&repo_path("fixtures/openbeta/devils_lake.json")).unwrap();
    let opts = BuildOptions {
        out_dir: out.to_path_buf(),
        openbeta_input: "snapshot devils_lake.json".into(),
    };
    build(&cfg, &mut src, &opts, &|_| {}).unwrap()
}

#[test]
fn builds_a_complete_pack() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pack");
    let m = run(&out);

    assert_eq!(m.pack_id, "devils_lake");
    assert_eq!(m.schema_version, PACK_SCHEMA_VERSION);
    assert_eq!((m.stats.areas, m.stats.climbs), (529, 2642));
    assert_eq!(m.stats.leaf_areas, 438);
    let paths: Vec<_> = m.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["pack.db"]);
    assert_eq!(m.attribution, ["OpenBeta contributors (CC0)"]);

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

    let conn = rusqlite::Connection::open(out.join("pack.db")).unwrap();
    for table in ["area", "climb", "climb_fts"] {
        let n: i64 = conn
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert!(n > 0, "{table} is empty");
    }
}

#[test]
fn builds_are_reproducible() {
    let dir = tempfile::tempdir().unwrap();
    let a = run(&dir.path().join("a"));
    let b = run(&dir.path().join("b"));
    assert_eq!(a, b);
    for f in ["manifest.json", "pack.db"] {
        assert_eq!(
            std::fs::read(dir.path().join("a").join(f)).unwrap(),
            std::fs::read(dir.path().join("b").join(f)).unwrap(),
            "{f} differs between builds"
        );
    }
}
