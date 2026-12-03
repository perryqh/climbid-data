//! A built pack.db matches the published schema, `schema/pack-v1.sql`.
//!
//! Consumers pin a copy of that file and test their queries against it, so
//! this is the test that keeps the file honest: same tables, and for each
//! table the same columns, types, nullability and primary key.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use climbid_data_core::AreaConfig;
use climbid_data_core::build::{BuildOptions, PACK_SCHEMA_VERSION, build};
use climbid_data_core::openbeta::MemorySource;
use climbid_data_core::tiles::{Endpoints, FetchPolicy, TileCache};
use rusqlite::Connection;

const PUBLISHED: &str = include_str!("../../../schema/pack-v1.sql");

fn repo_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(rel)
}

/// (name, type, notnull, pk) per column, by table, plus each virtual table's SQL.
type Shape = BTreeMap<String, Vec<(String, String, bool, i64)>>;

fn shape(conn: &Connection) -> (Shape, BTreeMap<String, String>) {
    let mut tables = Shape::new();
    let mut virtuals = BTreeMap::new();
    let mut stmt = conn
        .prepare(
            "SELECT name, sql FROM sqlite_master WHERE type = 'table'
             AND name NOT LIKE 'sqlite_%' AND name NOT LIKE '%_segments'
             AND name NOT LIKE '%_segdir' AND name NOT LIKE '%_docsize'
             AND name NOT LIKE '%_stat' ORDER BY name",
        )
        .unwrap();
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    for (name, sql) in rows {
        if sql.starts_with("CREATE VIRTUAL TABLE") {
            virtuals.insert(name, sql.split_whitespace().collect::<Vec<_>>().join(" "));
            continue;
        }
        let cols = conn
            .prepare(&format!("PRAGMA table_info({name})"))
            .unwrap()
            .query_map([], |r| Ok((r.get(1)?, r.get(2)?, r.get(3)?, r.get(5)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        tables.insert(name, cols);
    }
    (tables, virtuals)
}

#[test]
fn built_pack_matches_published_schema() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("pack");
    let cfg = AreaConfig::load(&repo_path("areas/devils_lake.toml")).unwrap();
    let opts = BuildOptions {
        out_dir: out.clone(),
        osm: repo_path("fixtures/osm/devils_lake.osm.pbf"),
        dem: repo_path("fixtures/dem/devils_lake.tif"),
        openbeta_input: "snapshot devils_lake.json".into(),
        tile_cache: TileCache::new(dir.path().join("cache")),
        endpoints: Endpoints {
            usgs_basemap: "http://127.0.0.1:9".into(),
            naip_export: "http://127.0.0.1:9".into(),
        },
        fetch: FetchPolicy::default(),
        skip_tiles: true,
    };
    let mut src =
        MemorySource::from_snapshot(&repo_path("fixtures/openbeta/devils_lake.json")).unwrap();
    let manifest = build(&cfg, &mut src, &opts, &|_| {}).unwrap();

    let built = Connection::open(out.join("pack.db")).unwrap();
    let published = Connection::open_in_memory().unwrap();
    published.execute_batch(PUBLISHED).unwrap();
    assert_eq!(shape(&built), shape(&published));

    // The version is in both places, and they agree.
    let in_db: String = built
        .query_row(
            "SELECT value FROM pack_meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(in_db, PACK_SCHEMA_VERSION.to_string());
    assert_eq!(manifest.schema_version, PACK_SCHEMA_VERSION);
    assert!(
        PUBLISHED.contains(&format!("schema, version {PACK_SCHEMA_VERSION}.")),
        "schema/pack-v{PACK_SCHEMA_VERSION}.sql must exist for the current version"
    );
}
