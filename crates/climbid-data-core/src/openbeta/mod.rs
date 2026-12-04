//! `OpenBeta` ingest: walk an area tree from a root UUID and turn it into
//! area and climb rows.
//!
//! Where the data comes from is behind [`AreaSource`]: live HTTP
//! ([`HttpSource`]), a directory of cached responses ([`DiskCache`]), or a
//! snapshot file ([`MemorySource`], written by [`snapshot`]). The
//! transformation rules match the retired app's Python exporter, which a parity
//! test checks row for row against a frozen copy of its output.

mod cache;
mod http;
mod snapshot;

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

pub use cache::{DiskCache, MemorySource};
pub use http::{HttpSource, RetryPolicy};
pub use snapshot::{snapshot, utc_timestamp, write_snapshot};

/// The `area` object returned by the `OpenBeta` GraphQL query, as received.
/// Field names follow the API so cached responses keep its shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Area {
    pub uuid: String,
    pub area_name: String,
    pub total_climbs: i64,
    pub metadata: AreaMetadata,
    pub climbs: Vec<Climb>,
    pub children: Vec<ChildRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AreaMetadata {
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    /// Mountain Project's id for this area, when it came from there. Responses
    /// cached before this field was queried lack it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChildRef {
    pub uuid: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Climb {
    pub uuid: String,
    pub name: String,
    pub grades: Option<Grades>,
    #[serde(rename = "type")]
    pub kind: ClimbKind,
    pub safety: Option<String>,
    pub content: Option<Content>,
    pub metadata: Option<ClimbMetadata>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grades {
    pub yds: Option<String>,
}

/// `OpenBeta` sends a struct of nullable booleans, one per discipline.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClimbKind {
    pub trad: Option<bool>,
    pub sport: Option<bool>,
    pub bouldering: Option<bool>,
    pub tr: Option<bool>,
    pub aid: Option<bool>,
    pub mixed: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Content {
    pub description: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClimbMetadata {
    pub left_right_index: Option<i64>,
    /// Mountain Project's id for this climb, when it came from there.
    #[serde(rename = "mp_id", default, skip_serializing_if = "Option::is_none")]
    pub mp_id: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum OpenBetaError {
    #[error("area {0} not found")]
    NotFound(String),
    #[error("area {0} is not in the offline cache")]
    NotCached(String),
    #[error("area {0} appears twice in the tree (cycle or shared child)")]
    Cycle(String),
    #[error("GraphQL error for area {uuid}: {message}")]
    GraphQl { uuid: String, message: String },
    #[error("gave up on area {uuid} after {attempts} attempts: {last}")]
    GaveUp {
        uuid: String,
        attempts: u32,
        last: String,
    },
    #[error("HTTP {status} for area {uuid}")]
    Http { uuid: String, status: u16 },
    #[error("request for area {uuid} failed: {source}")]
    Request {
        uuid: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("bad JSON for area {uuid}: {source}")]
    Json {
        uuid: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("cache I/O on {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

/// Anything that can produce an [`Area`] by UUID.
pub trait AreaSource {
    /// Fetches one area.
    ///
    /// # Errors
    /// Returns an error if the area does not exist or cannot be fetched.
    fn fetch_area(&mut self, uuid: &str) -> Result<Area, OpenBetaError>;
}

/// One row of the `area` table.
#[derive(Debug, Clone, PartialEq)]
pub struct AreaRow {
    pub uuid: String,
    pub name: String,
    pub parent_uuid: Option<String>,
    pub depth: u32,
    pub is_leaf: bool,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub total_climbs: i64,
    /// Goes to the `mountain_project` table, not `area`.
    pub mp_id: Option<String>,
}

/// One row of the `climb` table.
#[derive(Debug, Clone, PartialEq)]
pub struct ClimbRow {
    pub uuid: String,
    pub area_uuid: String,
    pub name: String,
    pub yds_grade: Option<String>,
    pub climb_type: &'static str,
    pub description: Option<String>,
    pub left_right_index: Option<i64>,
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub safety_rating: Option<String>,
    /// Goes to the `mountain_project` table, not `climb`.
    pub mp_id: Option<String>,
}

/// The whole tree, flattened in depth-first pre-order (parent before
/// children, children in API order): the same order the Python tool writes.
#[derive(Debug, Clone, PartialEq)]
pub struct AreaTree {
    pub root_uuid: String,
    pub areas: Vec<AreaRow>,
    pub climbs: Vec<ClimbRow>,
    pub max_depth: u32,
}

/// Walks the tree under `root`, calling `on_area` after each area is fetched
/// (for progress output).
///
/// # Errors
/// Fails on the first area that cannot be fetched, or if an area is reached
/// twice.
pub fn walk(
    source: &mut (impl AreaSource + ?Sized),
    root: &str,
    mut on_area: impl FnMut(&AreaRow),
) -> Result<AreaTree, OpenBetaError> {
    let mut tree = AreaTree {
        root_uuid: root.to_owned(),
        areas: Vec::new(),
        climbs: Vec::new(),
        max_depth: 0,
    };
    let mut seen = HashSet::new();
    // (uuid, parent, depth). Children are pushed in reverse so they pop in
    // API order, giving pre-order like the recursive Python walk.
    let mut stack: Vec<(String, Option<String>, u32)> = vec![(root.to_owned(), None, 0)];
    while let Some((uuid, parent, depth)) = stack.pop() {
        if !seen.insert(uuid.clone()) {
            return Err(OpenBetaError::Cycle(uuid));
        }
        let area = source.fetch_area(&uuid)?;
        let row = area_row(&area, parent, depth);
        tree.climbs
            .extend(area.climbs.iter().map(|c| climb_row(c, &row)));
        tree.max_depth = tree.max_depth.max(depth);
        on_area(&row);
        for child in area.children.iter().rev() {
            stack.push((child.uuid.clone(), Some(area.uuid.clone()), depth + 1));
        }
        tree.areas.push(row);
    }
    Ok(tree)
}

fn area_row(area: &Area, parent_uuid: Option<String>, depth: u32) -> AreaRow {
    AreaRow {
        uuid: area.uuid.clone(),
        name: area.area_name.clone(),
        parent_uuid,
        depth,
        // A leaf is an area with climbs of its own, regardless of children.
        is_leaf: !area.climbs.is_empty(),
        lat: area.metadata.lat,
        lng: area.metadata.lng,
        total_climbs: area.total_climbs,
        mp_id: mp_id(area.metadata.mp_id.as_deref()),
    }
}

/// A Mountain Project id worth linking to: digits only. `OpenBeta` sends `""`
/// for areas that didn't come from Mountain Project.
fn mp_id(raw: Option<&str>) -> Option<String> {
    let id = raw?.trim();
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_owned())
}

fn climb_row(climb: &Climb, area: &AreaRow) -> ClimbRow {
    ClimbRow {
        uuid: climb.uuid.clone(),
        area_uuid: area.uuid.clone(),
        name: climb.name.clone(),
        yds_grade: climb.grades.as_ref().and_then(|g| g.yds.clone()),
        climb_type: climb_type(&climb.kind),
        description: description(climb),
        left_right_index: climb.metadata.as_ref().and_then(|m| m.left_right_index),
        // Climbs inherit their area's position; OpenBeta has none per climb.
        lat: area.lat,
        lng: area.lng,
        safety_rating: safety_rating(climb.safety.as_deref()),
        mp_id: mp_id(climb.metadata.as_ref().and_then(|m| m.mp_id.as_deref())),
    }
}

/// The first discipline flagged true, in a fixed priority order.
fn climb_type(kind: &ClimbKind) -> &'static str {
    let flags = [
        (kind.trad, "trad"),
        (kind.sport, "sport"),
        (kind.bouldering, "bouldering"),
        (kind.tr, "toprope"),
        (kind.aid, "aid"),
        (kind.mixed, "mixed"),
    ];
    flags
        .iter()
        .find(|(flag, _)| *flag == Some(true))
        .map_or("unknown", |(_, name)| name)
}

/// Empty descriptions become NULL. Descriptions `OpenBeta` has flagged as
/// plagiarized (copied from Mountain Project without a license) are dropped
/// so disputed text is never bundled.
fn description(climb: &Climb) -> Option<String> {
    let text = climb.content.as_ref()?.description.as_ref()?;
    if text.is_empty() || text.to_lowercase().contains("plagiar") {
        return None;
    }
    Some(text.clone())
}

/// `OpenBeta`'s no-data value is the literal "UNSPECIFIED"; it and blank map
/// to NULL so the app only shows a badge for a real X/R/PG-style warning.
fn safety_rating(value: Option<&str>) -> Option<String> {
    match value {
        None | Some("" | "UNSPECIFIED") => None,
        Some(v) => Some(v.to_owned()),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn area(uuid: &str, children: &[&str], climbs: Vec<Climb>) -> Area {
        Area {
            uuid: uuid.to_owned(),
            area_name: format!("Area {uuid}"),
            total_climbs: i64::try_from(climbs.len()).unwrap(),
            metadata: AreaMetadata {
                lat: Some(43.4),
                lng: Some(-89.7),
                mp_id: None,
            },
            climbs,
            children: children
                .iter()
                .map(|c| ChildRef {
                    uuid: (*c).to_owned(),
                })
                .collect(),
        }
    }

    pub(crate) fn climb(uuid: &str) -> Climb {
        Climb {
            uuid: uuid.to_owned(),
            name: format!("Climb {uuid}"),
            grades: Some(Grades {
                yds: Some("5.7".to_owned()),
            }),
            kind: ClimbKind {
                trad: Some(true),
                ..ClimbKind::default()
            },
            safety: Some("UNSPECIFIED".to_owned()),
            content: Some(Content {
                description: Some("Follow the crack.".to_owned()),
            }),
            metadata: Some(ClimbMetadata {
                left_right_index: Some(3),
                mp_id: None,
            }),
        }
    }

    fn source(areas: Vec<Area>) -> MemorySource {
        MemorySource::new(areas)
    }

    #[test]
    fn climb_type_picks_the_first_true_flag_in_priority_order() {
        let k = |f: fn(&mut ClimbKind)| {
            let mut kind = ClimbKind::default();
            f(&mut kind);
            climb_type(&kind)
        };
        assert_eq!(k(|_| {}), "unknown");
        assert_eq!(k(|k| k.tr = Some(true)), "toprope");
        assert_eq!(k(|k| k.mixed = Some(true)), "mixed");
        assert_eq!(
            k(|k| {
                k.bouldering = Some(true);
                k.sport = Some(true);
            }),
            "sport"
        );
        assert_eq!(k(|k| k.trad = Some(false)), "unknown");
    }

    #[test]
    fn safety_rating_drops_unspecified_and_blank() {
        assert_eq!(safety_rating(None), None);
        assert_eq!(safety_rating(Some("")), None);
        assert_eq!(safety_rating(Some("UNSPECIFIED")), None);
        assert_eq!(safety_rating(Some("R")), Some("R".to_owned()));
    }

    #[test]
    fn description_rules() {
        let with = |d: Option<&str>| {
            let mut c = climb("c");
            c.content = Some(Content {
                description: d.map(str::to_owned),
            });
            description(&c)
        };
        assert_eq!(with(Some("Nice")), Some("Nice".to_owned()));
        assert_eq!(with(Some("")), None);
        assert_eq!(with(None), None);
        assert_eq!(
            with(Some("Removed: PLAGIARISM from another site")),
            None,
            "flag match is case-insensitive"
        );
        let mut no_content = climb("c");
        no_content.content = None;
        assert_eq!(description(&no_content), None);
    }

    #[test]
    fn walk_is_preorder_with_depths_parents_and_leaves() {
        // root -> [a -> [a1], b]; only a1 and b have climbs.
        let mut src = source(vec![
            area("root", &["a", "b"], vec![]),
            area("a", &["a1"], vec![]),
            area("a1", &[], vec![climb("c1"), climb("c2")]),
            area("b", &[], vec![climb("c3")]),
        ]);
        let mut visited = Vec::new();
        let tree = walk(&mut src, "root", |r| visited.push(r.uuid.clone())).unwrap();

        let order: Vec<_> = tree.areas.iter().map(|a| a.uuid.as_str()).collect();
        assert_eq!(order, ["root", "a", "a1", "b"]);
        assert_eq!(visited, order);
        let depth: Vec<_> = tree.areas.iter().map(|a| a.depth).collect();
        assert_eq!(depth, [0, 1, 2, 1]);
        let parents: Vec<_> = tree
            .areas
            .iter()
            .map(|a| a.parent_uuid.as_deref())
            .collect();
        assert_eq!(parents, [None, Some("root"), Some("a"), Some("root")]);
        let leaves: Vec<_> = tree.areas.iter().map(|a| a.is_leaf).collect();
        assert_eq!(leaves, [false, false, true, true]);
        assert_eq!(tree.max_depth, 2);

        let climbs: Vec<_> = tree
            .climbs
            .iter()
            .map(|c| (c.uuid.as_str(), c.area_uuid.as_str()))
            .collect();
        assert_eq!(climbs, [("c1", "a1"), ("c2", "a1"), ("c3", "b")]);
    }

    #[test]
    fn climbs_inherit_area_position_and_normalized_fields() {
        let mut src = source(vec![area("root", &[], vec![climb("c1")])]);
        let tree = walk(&mut src, "root", |_| {}).unwrap();
        let c = &tree.climbs[0];
        assert_eq!((c.lat, c.lng), (Some(43.4), Some(-89.7)));
        assert_eq!(c.climb_type, "trad");
        assert_eq!(c.safety_rating, None);
        assert_eq!(c.yds_grade.as_deref(), Some("5.7"));
        assert_eq!(c.left_right_index, Some(3));
    }

    #[test]
    fn walk_rejects_cycles() {
        let mut src = source(vec![
            area("root", &["a"], vec![]),
            area("a", &["root"], vec![]),
        ]);
        assert!(matches!(
            walk(&mut src, "root", |_| {}),
            Err(OpenBetaError::Cycle(id)) if id == "root"
        ));
    }

    #[test]
    fn walk_fails_on_a_missing_child() {
        let mut src = source(vec![area("root", &["gone"], vec![])]);
        assert!(matches!(
            walk(&mut src, "root", |_| {}),
            Err(OpenBetaError::NotFound(id)) if id == "gone"
        ));
    }

    /// `serde_json`'s default float parser can be off by one ULP. Without the
    /// `float_roundtrip` feature this real Devils Lake latitude parsed as
    /// 43.4146975 and broke parity with Python, which parses exactly.
    #[test]
    fn coordinates_parse_exactly() {
        let m: AreaMetadata =
            serde_json::from_str(r#"{"lat": 43.414697499999996, "lng": -89.72449499999999}"#)
                .unwrap();
        assert_eq!(
            m.lat.unwrap().to_bits(),
            43.414_697_499_999_996_f64.to_bits()
        );
        assert_eq!(
            m.lng.unwrap().to_bits(),
            (-89.724_494_999_999_99_f64).to_bits()
        );
    }

    #[test]
    fn mountain_project_ids_are_read_and_blank_ones_dropped() {
        let json = r#"{"uuid": "a", "areaName": "Wall", "totalClimbs": 1,
            "metadata": {"lat": 43.4, "lng": -89.7, "mp_id": "105731932"},
            "climbs": [
              {"uuid": "c1", "name": "One", "grades": null, "type": {}, "safety": null,
               "content": null, "metadata": {"leftRightIndex": 1, "mp_id": "105732012"}},
              {"uuid": "c2", "name": "Two", "grades": null, "type": {}, "safety": null,
               "content": null, "metadata": {"leftRightIndex": 2, "mp_id": ""}},
              {"uuid": "c3", "name": "Three", "grades": null, "type": {}, "safety": null,
               "content": null, "metadata": {"leftRightIndex": 3}}
            ],
            "children": []}"#;
        let a: Area = serde_json::from_str(json).unwrap();
        let tree = walk(&mut source(vec![a]), "a", |_| {}).unwrap();
        assert_eq!(tree.areas[0].mp_id.as_deref(), Some("105731932"));
        let ids: Vec<_> = tree.climbs.iter().map(|c| c.mp_id.as_deref()).collect();
        assert_eq!(ids, [Some("105732012"), None, None]);
        assert_eq!(mp_id(Some("12a")), None);
    }

    #[test]
    fn area_json_round_trips_in_api_shape() {
        let a = area("root", &["x"], vec![climb("c1")]);
        let json = serde_json::to_value(&a).unwrap();
        assert!(json.get("areaName").is_some());
        assert!(json["climbs"][0].get("type").is_some());
        assert!(
            json["climbs"][0]["metadata"]
                .get("leftRightIndex")
                .is_some()
        );
        let back: Area = serde_json::from_value(json).unwrap();
        assert_eq!(back, a);
    }
}
