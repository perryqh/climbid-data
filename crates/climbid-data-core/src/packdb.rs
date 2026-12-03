//! Writes `pack.db`, the pack's SQLite database.
//!
//! The `area`, `climb`, `climb_fts` and `pack_meta` tables use exactly the
//! schema the app's Room database expects (the schema the app repo's
//! `openbeta_export.py` writes), so the app can ship a pack's database as its
//! prepopulated asset with no import step. Room validates column names,
//! types, nullability and primary keys on open; the parity test pins them.
//!
//! The published contract for every table is `schema/pack-v1.sql`; the
//! `schema_contract` test checks a built pack against it. Changing a table
//! here means changing that file and, if the change breaks readers, bumping
//! [`PACK_SCHEMA_VERSION`](crate::build::PACK_SCHEMA_VERSION).

use std::path::Path;

use rusqlite::{Connection, params};

use crate::approach::{LeafArea, Outcome, Plan};
use crate::geo::encode_polyline;
use crate::openbeta::AreaTree;
use crate::trails::TrailGraph;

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

const TRAIL_SCHEMA: &str = "
DROP TABLE IF EXISTS trail_nodes;
DROP TABLE IF EXISTS trail_edges;
DROP TABLE IF EXISTS pois;
DROP TABLE IF EXISTS approaches;

CREATE TABLE trail_nodes (
  id          INTEGER NOT NULL PRIMARY KEY,
  osm_node_id INTEGER NOT NULL,
  lat         REAL NOT NULL,
  lng         REAL NOT NULL,
  ele_m       REAL
);

CREATE TABLE trail_edges (
  id          INTEGER NOT NULL PRIMARY KEY,
  from_node   INTEGER NOT NULL,
  to_node     INTEGER NOT NULL,
  osm_way_id  INTEGER NOT NULL,
  highway     TEXT NOT NULL,
  sac_scale   TEXT,
  surface     TEXT,
  length_m    REAL NOT NULL,
  gain_m      REAL NOT NULL,
  loss_m      REAL NOT NULL,
  time_fwd_s  REAL NOT NULL,
  time_rev_s  REAL NOT NULL,
  geometry    TEXT NOT NULL
);

CREATE TABLE pois (
  id       INTEGER NOT NULL PRIMARY KEY,
  kind     TEXT NOT NULL,
  name     TEXT,
  lat      REAL NOT NULL,
  lng      REAL NOT NULL,
  osm_type TEXT NOT NULL,
  osm_id   INTEGER NOT NULL
);

CREATE TABLE approaches (
  area_uuid   TEXT NOT NULL,
  rank        INTEGER NOT NULL,
  status      TEXT NOT NULL,
  poi_id      INTEGER,
  length_m    REAL,
  off_trail_m REAL,
  gain_m      REAL,
  loss_m      REAL,
  est_minutes REAL,
  geometry    TEXT,
  PRIMARY KEY(area_uuid, rank)
);
";

/// SQLite integers are i64; graph and list indices always fit.
fn sql_id(i: usize) -> i64 {
    i64::try_from(i).expect("index fits in i64")
}

/// Leaf areas (areas with climbs) that have coordinates, in tree order.
///
/// # Errors
/// Returns an error if the `area` table is missing or unreadable.
pub fn leaf_areas(conn: &Connection) -> Result<Vec<LeafArea>, PackDbError> {
    let mut stmt = conn.prepare(
        "SELECT uuid, name, lat, lng FROM area
         WHERE is_leaf = 1 AND lat IS NOT NULL AND lng IS NOT NULL ORDER BY rowid",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(LeafArea {
            uuid: r.get(0)?,
            name: r.get(1)?,
            lat: r.get(2)?,
            lon: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Writes the trail graph, parking POIs and approaches, replacing any from
/// an earlier run, in one transaction. Geometries are encoded polylines.
///
/// # Errors
/// Returns an error if any SQL fails; nothing is committed in that case.
pub fn write_trails(
    conn: &mut Connection,
    graph: &TrailGraph,
    plan: &Plan,
) -> Result<(), PackDbError> {
    let tx = conn.transaction()?;
    tx.execute_batch(TRAIL_SCHEMA)?;
    {
        let mut node = tx.prepare(
            "INSERT INTO trail_nodes (id, osm_node_id, lat, lng, ele_m)
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (i, n) in graph.nodes.iter().enumerate() {
            node.execute(params![
                sql_id(i),
                n.osm_id,
                n.point.lat,
                n.point.lon,
                n.ele_m
            ])?;
        }
        let mut edge = tx.prepare(
            "INSERT INTO trail_edges (id, from_node, to_node, osm_way_id, highway, sac_scale,
               surface, length_m, gain_m, loss_m, time_fwd_s, time_rev_s, geometry)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        )?;
        for (i, e) in graph.edges.iter().enumerate() {
            let t = e.total();
            let pts: Vec<_> = e.points.iter().map(|p| (p.lat, p.lon)).collect();
            edge.execute(params![
                sql_id(i),
                e.from,
                e.to,
                e.osm_way_id,
                e.highway,
                e.sac_scale,
                e.surface,
                t.len_m,
                t.gain_m,
                t.loss_m,
                t.t_fwd_s,
                t.t_rev_s,
                encode_polyline(&pts)
            ])?;
        }
        let mut poi = tx.prepare(
            "INSERT INTO pois (id, kind, name, lat, lng, osm_type, osm_id)
             VALUES (?1, 'parking', ?2, ?3, ?4, ?5, ?6)",
        )?;
        for (i, p) in plan.pois.iter().enumerate() {
            poi.execute(params![
                sql_id(i),
                p.name,
                p.lat,
                p.lon,
                p.osm_type.as_str(),
                p.osm_id
            ])?;
        }
        let mut approach = tx.prepare(
            "INSERT INTO approaches (area_uuid, rank, status, poi_id, length_m, off_trail_m,
               gain_m, loss_m, est_minutes, geometry)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        )?;
        for (area, outcome) in &plan.results {
            if let Outcome::Found(list) = outcome {
                for (rank, a) in list.iter().enumerate() {
                    approach.execute(params![
                        area.uuid,
                        sql_id(rank + 1),
                        outcome.status(),
                        sql_id(a.poi),
                        a.length_m,
                        a.off_trail_m,
                        a.gain_m,
                        a.loss_m,
                        a.seconds / 60.0,
                        encode_polyline(&a.geometry)
                    ])?;
                }
            } else {
                // One row per area either way, so a missing approach is
                // explicit rather than an absent row.
                approach.execute(params![
                    area.uuid,
                    1,
                    outcome.status(),
                    None::<i64>,
                    None::<f64>,
                    None::<f64>,
                    None::<f64>,
                    None::<f64>,
                    None::<f64>,
                    None::<String>
                ])?;
            }
        }
    }
    // Trail tables derive from OpenStreetMap (ODbL), so the pack carries
    // the attribution with it.
    tx.execute(
        "INSERT OR REPLACE INTO pack_meta (key, value)
         VALUES ('osm_attribution', ?1)",
        ["\u{a9} OpenStreetMap contributors, ODbL 1.0"],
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
                ("schema_version".to_owned(), "1".to_owned())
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
