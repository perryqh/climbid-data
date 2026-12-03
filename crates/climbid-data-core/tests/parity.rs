//! Parity with climbid's Python exporter.
//!
//! `fixtures/openbeta/devils_lake.python.db` was written by climbid's
//! `tools/openbeta_export.py`, run offline against the checked-in snapshot
//! (`scripts/python_reference_db.py`). The Rust ingest reads the same
//! snapshot, and its database must match: same schema as Room sees it, same
//! rows with the same rowids, same full-text index, same metadata.

use std::path::{Path, PathBuf};

use climbid_data_core::openbeta::{MemorySource, walk};
use climbid_data_core::packdb;
use rusqlite::Connection;
use rusqlite::types::Value;

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

struct Dbs {
    rust: Connection,
    python: Connection,
    _dir: tempfile::TempDir,
}

fn dbs() -> Dbs {
    let snapshot = repo_path("fixtures/openbeta/devils_lake.json");
    let mut src = MemorySource::from_snapshot(&snapshot).unwrap();
    let tree = walk(&mut src, "bf4481e8-d698-5b5f-a46d-81f807c26d7d", |_| {}).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pack.db");
    packdb::write(&path, &tree).unwrap();
    Dbs {
        rust: Connection::open(&path).unwrap(),
        python: Connection::open(repo_path("fixtures/openbeta/devils_lake.python.db")).unwrap(),
        _dir: dir,
    }
}

fn rows(conn: &Connection, sql: &str) -> Vec<Vec<Value>> {
    let mut stmt = conn.prepare(sql).unwrap();
    let n = stmt.column_count();
    stmt.query_map([], |r| (0..n).map(|i| r.get::<_, Value>(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

/// Compares two result sets, reporting the first differing row rather than
/// dumping thousands of rows.
fn assert_same(what: &str, rust: &[Vec<Value>], python: &[Vec<Value>]) {
    if let Some(i) = (0..rust.len().min(python.len())).find(|&i| rust[i] != python[i]) {
        panic!(
            "{what}: row {i} differs\n  rust:   {:?}\n  python: {:?}",
            rust[i], python[i]
        );
    }
    assert_eq!(rust.len(), python.len(), "{what}: row counts differ");
}

#[test]
fn schema_matches_what_room_validates() {
    let d = dbs();
    for table in ["area", "climb", "pack_meta"] {
        // cid, name, type, notnull, default, pk: the columns Room checks.
        let sql = format!("PRAGMA table_info({table})");
        assert_same(
            &format!("{table} schema"),
            &rows(&d.rust, &sql),
            &rows(&d.python, &sql),
        );
    }
    let fts = "SELECT sql FROM sqlite_master WHERE name = 'climb_fts'";
    assert_same(
        "climb_fts definition",
        &rows(&d.rust, fts),
        &rows(&d.python, fts),
    );
}

#[test]
fn area_rows_match() {
    let d = dbs();
    let sql = "SELECT rowid, * FROM area ORDER BY rowid";
    let rust = rows(&d.rust, sql);
    assert_eq!(rust.len(), 529);
    assert_same("area", &rust, &rows(&d.python, sql));
}

#[test]
fn climb_rows_match() {
    let d = dbs();
    // rowid matters: climb_fts is an external-content index keyed on it.
    let sql = "SELECT rowid, * FROM climb ORDER BY rowid";
    let rust = rows(&d.rust, sql);
    assert_eq!(rust.len(), 2642);
    assert_same("climb", &rust, &rows(&d.python, sql));
}

#[test]
fn pack_meta_matches() {
    let d = dbs();
    // schema_version postdates the Python exporter, which never wrote it.
    let sql = "SELECT key, value FROM pack_meta WHERE key != 'schema_version' ORDER BY key";
    assert_same("pack_meta", &rows(&d.rust, sql), &rows(&d.python, sql));
}

#[test]
fn full_text_search_matches() {
    let d = dbs();
    // Names, grades, a prefix query, and a term with no hits.
    for query in ["crack", "5.10*", "v3", "pine*", "zzzznotaclimb"] {
        let sql =
            format!("SELECT rowid FROM climb_fts WHERE climb_fts MATCH '{query}' ORDER BY rowid");
        assert_same(
            &format!("fts {query:?}"),
            &rows(&d.rust, &sql),
            &rows(&d.python, &sql),
        );
    }
    let hits = rows(
        &d.rust,
        "SELECT rowid FROM climb_fts WHERE climb_fts MATCH 'crack'",
    );
    assert!(!hits.is_empty(), "expected some climbs named *crack*");
}
