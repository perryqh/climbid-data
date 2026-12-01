//! Exports a pack as static files for the web demo (`demo/`).
//!
//! ```text
//! pack.geojson  map geometry: trails, parking, leaf areas, approach lines
//! areas.json    per leaf area: breadcrumb, approaches, climbs (for the panel)
//! pack.json     name, bbox, stats and attribution from the manifest
//! ```
//!
//! Everything is read back from `pack.db`, so the demo shows exactly what an
//! app using the pack would. Coordinates keep the polyline precision (five
//! decimals, about 1 m). Output is deterministic.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Map, Value, json};

use crate::build::Manifest;
use crate::geo::decode_polyline;
use crate::packdb::PackDbError;

/// OSM highway values drawn as trails rather than roads.
const TRAIL_HIGHWAYS: [&str; 6] = [
    "path",
    "footway",
    "steps",
    "track",
    "bridleway",
    "pedestrian",
];

#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error(transparent)]
    Db(#[from] PackDbError),
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Json {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("pack.db has a malformed polyline in {0}")]
    BadGeometry(String),
}

impl From<rusqlite::Error> for WebError {
    fn from(e: rusqlite::Error) -> Self {
        WebError::Db(PackDbError::Sqlite(e))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebStats {
    pub areas: usize,
    pub approaches: usize,
    pub trails: usize,
    pub parking: usize,
}

/// The three exported documents.
#[derive(Debug, Clone, PartialEq)]
pub struct WebData {
    pub geojson: Value,
    pub areas: Value,
    pub summary: Value,
    pub stats: WebStats,
}

fn round5(v: f64) -> Value {
    json!((v * 1e5).round() / 1e5)
}

fn line(points: &[(f64, f64)]) -> Value {
    let coords: Vec<Value> = points
        .iter()
        .map(|&(lat, lon)| json!([round5(lon), round5(lat)]))
        .collect();
    json!({ "type": "LineString", "coordinates": coords })
}

fn point(lat: f64, lon: f64) -> Value {
    json!({ "type": "Point", "coordinates": [round5(lon), round5(lat)] })
}

fn feature(geometry: Value, properties: Value) -> Value {
    let mut f = Map::new();
    f.insert("type".into(), json!("Feature"));
    f.insert("geometry".into(), geometry);
    f.insert("properties".into(), properties);
    Value::Object(f)
}

fn decode(poly: &str, what: impl FnOnce() -> String) -> Result<Vec<(f64, f64)>, WebError> {
    decode_polyline(poly).ok_or_else(|| WebError::BadGeometry(what()))
}

/// Trail and road lines; returns how many.
fn add_trails(conn: &Connection, features: &mut Vec<Value>) -> Result<usize, WebError> {
    let mut stmt = conn.prepare("SELECT id, highway, geometry FROM trail_edges ORDER BY id")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    let mut count = 0;
    for row in rows {
        let (id, highway, poly) = row?;
        let pts = decode(&poly, || format!("trail_edges {id}"))?;
        let class = if TRAIL_HIGHWAYS.contains(&highway.as_str()) {
            "trail"
        } else {
            "road"
        };
        features.push(feature(
            line(&pts),
            json!({ "kind": "trail", "class": class }),
        ));
        count += 1;
    }
    Ok(count)
}

/// Parking points; returns each lot's name by POI id.
fn add_parking(
    conn: &Connection,
    features: &mut Vec<Value>,
) -> Result<HashMap<i64, Option<String>>, WebError> {
    let mut names = HashMap::new();
    let mut stmt =
        conn.prepare("SELECT id, name, lat, lng FROM pois WHERE kind = 'parking' ORDER BY id")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, f64>(3)?,
        ))
    })?;
    for row in rows {
        let (id, name, lat, lon) = row?;
        features.push(feature(
            point(lat, lon),
            json!({ "kind": "parking", "name": name }),
        ));
        names.insert(id, name);
    }
    Ok(names)
}

/// Ancestor names (root first) for every area.
fn breadcrumbs(conn: &Connection) -> Result<HashMap<String, Vec<String>>, WebError> {
    let mut tree: HashMap<String, (String, Option<String>)> = HashMap::new();
    let mut stmt = conn.prepare("SELECT uuid, name, parent_uuid FROM area")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get(1)?, r.get(2)?)))? {
        let (uuid, name, parent) = row?;
        tree.insert(uuid, (name, parent));
    }
    let mut out = HashMap::new();
    for uuid in tree.keys() {
        let mut path = Vec::new();
        let mut cur = tree.get(uuid).and_then(|(_, p)| p.as_ref());
        while let Some((name, parent)) = cur.and_then(|p| tree.get(p)) {
            path.push(name.clone());
            cur = parent.as_ref();
        }
        path.reverse();
        out.insert(uuid.clone(), path);
    }
    Ok(out)
}

/// Climbs per leaf area in wall order, as `[name, grade, type, safety]`.
fn climbs_by_area(conn: &Connection) -> Result<HashMap<String, Vec<Value>>, WebError> {
    let mut climbs: HashMap<String, Vec<Value>> = HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT area_uuid, name, yds_grade, climb_type, safety_rating FROM climb
         ORDER BY area_uuid, left_right_index IS NULL, left_right_index, name",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, Option<String>>(4)?,
        ))
    })?;
    for row in rows {
        let (area, name, grade, kind, safety) = row?;
        climbs
            .entry(area)
            .or_default()
            .push(json!([name, grade, kind, safety]));
    }
    Ok(climbs)
}

struct Approaches {
    by_area: HashMap<String, Vec<Value>>,
    status: HashMap<String, String>,
    count: usize,
}

/// Approach lines on the map, plus their summaries grouped by area.
fn add_approaches(
    conn: &Connection,
    parking: &HashMap<i64, Option<String>>,
    features: &mut Vec<Value>,
) -> Result<Approaches, WebError> {
    let mut out = Approaches {
        by_area: HashMap::new(),
        status: HashMap::new(),
        count: 0,
    };
    let mut stmt = conn.prepare(
        "SELECT area_uuid, rank, status, poi_id, length_m, off_trail_m, gain_m, loss_m,
                est_minutes, geometry
         FROM approaches ORDER BY area_uuid, rank",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(r) = rows.next()? {
        let area: String = r.get(0)?;
        let rank: i64 = r.get(1)?;
        out.status.entry(area.clone()).or_insert(r.get(2)?);
        let (Some(poly), Some(minutes)) =
            (r.get::<_, Option<String>>(9)?, r.get::<_, Option<f64>>(8)?)
        else {
            continue;
        };
        let pts = decode(&poly, || format!("approach {area} rank {rank}"))?;
        let rounded = |i: usize| -> rusqlite::Result<Value> {
            Ok(r.get::<_, Option<f64>>(i)?
                .map_or(Value::Null, |x| json!(x.round())))
        };
        let parking_name = r
            .get::<_, Option<i64>>(3)?
            .and_then(|id| parking.get(&id).cloned().flatten());
        let summary = json!({
            "rank": rank,
            "minutes": (minutes * 10.0).round() / 10.0,
            "length_m": rounded(4)?,
            "off_trail_m": rounded(5)?,
            "gain_m": rounded(6)?,
            "loss_m": rounded(7)?,
            "parking": parking_name,
        });
        let mut props = summary.as_object().cloned().unwrap_or_default();
        props.insert("kind".into(), json!("approach"));
        props.insert("area".into(), json!(area));
        features.push(feature(line(&pts), Value::Object(props)));
        out.by_area.entry(area).or_default().push(summary);
        out.count += 1;
    }
    Ok(out)
}

/// Builds the exports from an open pack database.
///
/// # Errors
/// Returns an error if a table is missing or a geometry is malformed.
pub fn export(conn: &Connection, manifest: &Manifest) -> Result<WebData, WebError> {
    let mut features = Vec::new();
    let trails = add_trails(conn, &mut features)?;
    let parking = add_parking(conn, &mut features)?;
    let mut approaches = add_approaches(conn, &parking, &mut features)?;
    let mut climbs = climbs_by_area(conn)?;
    let crumbs = breadcrumbs(conn)?;

    let mut details = BTreeMap::new();
    let mut stmt =
        conn.prepare("SELECT uuid, name, lat, lng FROM area WHERE is_leaf = 1 AND lat IS NOT NULL ORDER BY rowid")?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, f64>(2)?,
            r.get::<_, f64>(3)?,
        ))
    })?;
    for row in rows {
        let (uuid, name, lat, lon) = row?;
        let list = approaches.by_area.remove(&uuid).unwrap_or_default();
        let status = approaches
            .status
            .get(&uuid)
            .cloned()
            .unwrap_or_else(|| "unknown".into());
        let best = list.first().map_or(Value::Null, |a| a["minutes"].clone());
        let area_climbs = climbs.remove(&uuid).unwrap_or_default();
        features.push(feature(
            point(lat, lon),
            json!({ "kind": "area", "uuid": uuid, "name": name, "status": status,
                    "minutes": best, "climbs": area_climbs.len() }),
        ));
        let path = crumbs.get(&uuid).cloned().unwrap_or_default();
        details.insert(
            uuid,
            json!({ "name": name, "path": path, "status": status,
                    "approaches": list, "climbs": area_climbs }),
        );
    }

    let stats = WebStats {
        areas: details.len(),
        approaches: approaches.count,
        trails,
        parking: parking.len(),
    };
    Ok(WebData {
        geojson: json!({ "type": "FeatureCollection", "features": features }),
        areas: json!(details),
        summary: json!({
            "name": manifest.name,
            "pack_id": manifest.pack_id,
            "generator": manifest.generator,
            "bbox": manifest.bbox,
            "stats": manifest.stats,
            "attribution": manifest.attribution,
            "approach": manifest.inputs.approach,
        }),
        stats,
    })
}

/// Reads `<pack_dir>/pack.db` and `manifest.json` and writes the demo data
/// files into `out_dir`.
///
/// # Errors
/// Returns an error if the pack is unreadable or a file cannot be written.
pub fn write(pack_dir: &Path, out_dir: &Path) -> Result<WebStats, WebError> {
    let io = |path: &Path| {
        let path = path.display().to_string();
        move |source| WebError::Io { path, source }
    };
    let manifest_path = pack_dir.join("manifest.json");
    let text = std::fs::read_to_string(&manifest_path).map_err(io(&manifest_path))?;
    let manifest: Manifest = serde_json::from_str(&text).map_err(|source| WebError::Json {
        path: manifest_path.display().to_string(),
        source,
    })?;
    let conn = Connection::open_with_flags(
        pack_dir.join("pack.db"),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )?;
    let data = export(&conn, &manifest)?;
    std::fs::create_dir_all(out_dir).map_err(io(out_dir))?;
    for (name, value) in [
        ("pack.geojson", &data.geojson),
        ("areas.json", &data.areas),
        ("pack.json", &data.summary),
    ] {
        let path = out_dir.join(name);
        // Compact: these are fetched by browsers, not read by people.
        std::fs::write(&path, value.to_string()).map_err(io(&path))?;
    }
    Ok(data.stats)
}
