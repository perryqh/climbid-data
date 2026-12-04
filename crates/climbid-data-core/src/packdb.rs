//! Writes `pack.db`, the pack's SQLite database.
//!
//! The `area`, `climb`, `climb_fts` and `pack_meta` tables match, row for row,
//! what the original Python exporter wrote (the parity test pins them).
//! `mountain_project` came later and has no Python counterpart.
//!
//! The published contract for every table is `schema/pack-v2.sql`; the
//! `schema_contract` test checks a built pack against it. Changing a table
//! here means changing that file and, if the change breaks readers, bumping
//! [`PACK_SCHEMA_VERSION`](crate::build::PACK_SCHEMA_VERSION).

use std::path::Path;

use rusqlite::{Connection, params};

use crate::openbeta::AreaTree;

const SCHEMA: &str = "
CREATE TABLE area (
  uuid         TEXT NOT NULL,
  name         TEXT NOT NULL,
  parent_uuid  TEXT,
  depth        INTEGER NOT NULL,
  is_leaf      INTEGER NOT NULL,
  lat          REAL,
  lng          REAL,
  total_climbs INTEGER NOT NULL,
  PRIMARY KEY(uuid)
);

CREATE TABLE climb (
  uuid             TEXT NOT NULL,
  area_uuid        TEXT NOT NULL,
  name             TEXT NOT NULL,
  yds_grade        TEXT,
  climb_type       TEXT,
  description      TEXT,
  left_right_index INTEGER,
  lat              REAL,
  lng              REAL,
  safety_rating    TEXT,
  PRIMARY KEY(uuid)
);

CREATE VIRTUAL TABLE climb_fts USING fts4(name, yds_grade, content='climb');

CREATE TABLE pack_meta (
  key   TEXT NOT NULL,
  value TEXT,
  PRIMARY KEY(key)
);

CREATE TABLE mountain_project (
  uuid  TEXT NOT NULL,
  kind  TEXT NOT NULL,
  mp_id TEXT NOT NULL,
  PRIMARY KEY(uuid)
);
";

/// Writes `tree` to a new database at `path`, replacing any existing file.
///
/// # Errors
/// Returns an error if the file cannot be replaced or any SQL fails. The
/// database is written to a temporary file first, so a failure never leaves
/// a half-written pack at `path`.
pub fn write(path: &Path, tree: &AreaTree) -> Result<(), PackDbError> {
    let tmp = path.with_extension("db.tmp");
    remove_if_exists(&tmp)?;
    let written = Connection::open(&tmp)
        .map_err(PackDbError::from)
        .and_then(|mut conn| write_to(&mut conn, tree));
    if let Err(e) = written {
        // Best effort: the original error is the one worth reporting.
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path).map_err(|source| PackDbError::Io {
        path: path.display().to_string(),
        source,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum PackDbError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

fn remove_if_exists(path: &Path) -> Result<(), PackDbError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(source) => Err(PackDbError::Io {
            path: path.display().to_string(),
            source,
        }),
    }
}

/// Creates the schema and inserts `tree` in one transaction.
///
/// # Errors
/// Returns an error if any SQL fails; nothing is committed in that case.
pub fn write_to(conn: &mut Connection, tree: &AreaTree) -> Result<(), PackDbError> {
    let tx = conn.transaction()?;
    tx.execute_batch(SCHEMA)?;
    {
        let mut insert_area = tx.prepare(
            "INSERT INTO area (uuid, name, parent_uuid, depth, is_leaf, lat, lng, total_climbs)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for a in &tree.areas {
            insert_area.execute(params![
                a.uuid,
                a.name,
                a.parent_uuid,
                a.depth,
                a.is_leaf,
                a.lat,
                a.lng,
                a.total_climbs
            ])?;
        }
        let mut insert_climb = tx.prepare(
            "INSERT INTO climb (uuid, area_uuid, name, yds_grade, climb_type, description,
                                left_right_index, lat, lng, safety_rating)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for c in &tree.climbs {
            insert_climb.execute(params![
                c.uuid,
                c.area_uuid,
                c.name,
                c.yds_grade,
                c.climb_type,
                c.description,
                c.left_right_index,
                c.lat,
                c.lng,
                c.safety_rating
            ])?;
        }
    }
    {
        let mut insert_mp =
            tx.prepare("INSERT INTO mountain_project (uuid, kind, mp_id) VALUES (?1, ?2, ?3)")?;
        let areas = tree.areas.iter().map(|a| (&a.uuid, "area", &a.mp_id));
        let climbs = tree.climbs.iter().map(|c| (&c.uuid, "climb", &c.mp_id));
        for (uuid, kind, mp_id) in areas.chain(climbs) {
            if let Some(mp_id) = mp_id {
                insert_mp.execute(params![uuid, kind, mp_id])?;
            }
        }
    }
    // An external-content FTS4 table indexes nothing until rebuilt against
    // its backing table.
    tx.execute("INSERT INTO climb_fts(climb_fts) VALUES ('rebuild')", [])?;
    tx.execute(
        "INSERT INTO pack_meta (key, value) VALUES ('max_depth', ?1)",
        [tree.max_depth.to_string()],
    )?;
    tx.execute(
        "INSERT INTO pack_meta (key, value) VALUES ('root_uuid', ?1)",
        [&tree.root_uuid],
    )?;
    // Readers that get pack.db without its manifest (an app asset, a copy on
    // a server) can still check which schema they hold.
    tx.execute(
        "INSERT INTO pack_meta (key, value) VALUES ('schema_version', ?1)",
        [crate::build::PACK_SCHEMA_VERSION.to_string()],
    )?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openbeta::tests::{area, climb};
    use crate::openbeta::{MemorySource, walk};

    fn sample_tree() -> AreaTree {
        let mut c2 = climb("c2");
        c2.name = "Pine Crack".to_owned();
        c2.safety = Some("R".to_owned());
        let mut src = MemorySource::new([
            area("root", &["wall"], vec![]),
            area("wall", &[], vec![climb("c1"), c2]),
        ]);
        walk(&mut src, "root", |_| {}).unwrap()
    }

    fn mem_db(tree: &AreaTree) -> Connection {
        let mut conn = Connection::open_in_memory().unwrap();
        write_to(&mut conn, tree).unwrap();
        conn
    }

    #[test]
    fn writes_areas_climbs_and_meta() {
        let conn = mem_db(&sample_tree());
        let count = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(count("area"), 2);
        assert_eq!(count("climb"), 2);

        let (parent, depth, leaf): (Option<String>, i64, i64) = conn
            .query_row(
                "SELECT parent_uuid, depth, is_leaf FROM area WHERE uuid = 'wall'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!((parent.as_deref(), depth, leaf), (Some("root"), 1, 1));

        let safety: Option<String> = conn
            .query_row(
                "SELECT safety_rating FROM climb WHERE uuid = 'c2'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(safety.as_deref(), Some("R"));

        let meta: Vec<(String, String)> = conn
            .prepare("SELECT key, value FROM pack_meta ORDER BY key")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            meta,
            [
                ("max_depth".to_owned(), "1".to_owned()),
                ("root_uuid".to_owned(), "root".to_owned()),
                ("schema_version".to_owned(), "2".to_owned())
            ]
        );
    }

    #[test]
    fn mountain_project_ids_get_their_own_table() {
        let mut tree = sample_tree();
        tree.areas[1].mp_id = Some("105731932".to_owned());
        tree.climbs[1].mp_id = Some("105732012".to_owned());
        let conn = mem_db(&tree);
        let rows: Vec<(String, String, String)> = conn
            .prepare("SELECT uuid, kind, mp_id FROM mountain_project ORDER BY uuid")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let own = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(
            rows,
            [
                own("c2", "climb", "105732012"),
                own("wall", "area", "105731932")
            ]
        );
    }

    #[test]
    fn full_text_search_finds_climbs_by_name() {
        let conn = mem_db(&sample_tree());
        let uuid: String = conn
            .query_row(
                "SELECT c.uuid FROM climb_fts f JOIN climb c ON c.rowid = f.rowid
                 WHERE climb_fts MATCH 'pine'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(uuid, "c2");
    }

    #[test]
    fn write_replaces_an_existing_file_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pack.db");
        std::fs::write(&path, b"old junk").unwrap();
        write(&path, &sample_tree()).unwrap();
        let conn = Connection::open(&path).unwrap();
        let n: i64 = conn
            .query_row("SELECT count(*) FROM climb", [], |r| r.get(0))
            .unwrap();
        assert_eq!(n, 2);
        assert!(!path.with_extension("db.tmp").exists());
    }

    #[test]
    fn failed_write_leaves_the_existing_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pack.db");
        std::fs::write(&path, b"keep me").unwrap();
        // Duplicate climb UUIDs violate the primary key mid-insert.
        let mut tree = sample_tree();
        tree.climbs.push(tree.climbs[0].clone());
        assert!(write(&path, &tree).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep me");
        assert!(
            !path.with_extension("db.tmp").exists(),
            "temp file left behind"
        );
    }
}
