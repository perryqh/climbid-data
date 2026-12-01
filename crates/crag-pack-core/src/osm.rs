//! Reads the parts of an OSM PBF file that approach routing needs: walkable
//! ways and parking.
//!
//! Two streaming passes keep memory proportional to what is kept, not to
//! the file: the first collects matching ways (and parking nodes) plus the
//! set of node ids they reference; the second looks up coordinates for just
//! those nodes.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use osmpbf::{Element, ElementReader};

#[derive(Debug, Clone, PartialEq)]
pub struct WalkableWay {
    pub id: i64,
    pub refs: Vec<i64>,
    pub highway: String,
    pub sac_scale: Option<String>,
    pub surface: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsmType {
    Node,
    Way,
}

impl OsmType {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            OsmType::Node => "node",
            OsmType::Way => "way",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Parking {
    pub osm_type: OsmType,
    pub osm_id: i64,
    pub name: Option<String>,
    pub lat: f64,
    pub lon: f64,
}

#[derive(Debug, Default)]
pub struct OsmExtract {
    pub ways: Vec<WalkableWay>,
    pub parkings: Vec<Parking>,
    /// Coordinates (lat, lon) of every node a kept way references.
    pub nodes: HashMap<i64, (f64, f64)>,
}

/// Highways people can walk along. Motorways and trunk roads are excluded
/// (pedestrians are banned or it is unsafe), as are ways that do not exist
/// yet or any more.
fn is_walkable_highway(highway: &str) -> bool {
    matches!(
        highway,
        "footway"
            | "path"
            | "steps"
            | "track"
            | "pedestrian"
            | "bridleway"
            | "cycleway"
            | "living_street"
            | "residential"
            | "service"
            | "unclassified"
            | "road"
            | "tertiary"
            | "tertiary_link"
            | "secondary"
            | "secondary_link"
            | "primary"
            | "primary_link"
    )
}

/// Explicit foot permission wins; otherwise a closed `access` excludes.
fn is_open_on_foot(foot: Option<&str>, access: Option<&str>) -> bool {
    match foot {
        Some("no" | "private") => false,
        Some("yes" | "designated" | "permissive") => true,
        _ => !matches!(access, Some("no" | "private")),
    }
}

#[derive(Default)]
struct Tags<'a> {
    highway: Option<&'a str>,
    foot: Option<&'a str>,
    access: Option<&'a str>,
    sac_scale: Option<&'a str>,
    surface: Option<&'a str>,
    amenity: Option<&'a str>,
    name: Option<&'a str>,
}

impl<'a> Tags<'a> {
    fn from(iter: impl Iterator<Item = (&'a str, &'a str)>) -> Self {
        let mut t = Tags::default();
        for (k, v) in iter {
            match k {
                "highway" => t.highway = Some(v),
                "foot" => t.foot = Some(v),
                "access" => t.access = Some(v),
                "sac_scale" => t.sac_scale = Some(v),
                "surface" => t.surface = Some(v),
                "amenity" => t.amenity = Some(v),
                "name" => t.name = Some(v),
                _ => {}
            }
        }
        t
    }

    fn walkable_highway(&self) -> Option<&'a str> {
        self.highway
            .filter(|h| is_walkable_highway(h) && is_open_on_foot(self.foot, self.access))
    }

    fn is_public_parking(&self) -> bool {
        self.amenity == Some("parking") && !matches!(self.access, Some("no" | "private"))
    }
}

#[derive(Debug, thiserror::Error)]
#[error("reading {path}: {source}")]
pub struct OsmError {
    path: String,
    #[source]
    source: osmpbf::Error,
}

/// Reads walkable ways and public parking from a PBF file.
///
/// # Errors
/// Returns an error if the file cannot be read or decoded.
pub fn read(path: &Path) -> Result<OsmExtract, OsmError> {
    let err = |source| OsmError {
        path: path.display().to_string(),
        source,
    };
    let mut ex = OsmExtract::default();
    // Parking areas: (way id, name, refs); positioned after pass 2.
    let mut parking_ways: Vec<(i64, Option<String>, Vec<i64>)> = Vec::new();
    let parking_node = |ex: &mut OsmExtract, id, lat, lon, tags: &Tags| {
        if tags.is_public_parking() {
            ex.parkings.push(Parking {
                osm_type: OsmType::Node,
                osm_id: id,
                name: tags.name.map(str::to_owned),
                lat,
                lon,
            });
        }
    };

    ElementReader::from_path(path)
        .map_err(err)?
        .for_each(|element| match element {
            Element::Node(n) => {
                parking_node(&mut ex, n.id(), n.lat(), n.lon(), &Tags::from(n.tags()));
            }
            Element::DenseNode(n) => {
                parking_node(&mut ex, n.id(), n.lat(), n.lon(), &Tags::from(n.tags()));
            }
            Element::Way(w) => {
                let tags = Tags::from(w.tags());
                if let Some(highway) = tags.walkable_highway() {
                    ex.ways.push(WalkableWay {
                        id: w.id(),
                        refs: w.refs().collect(),
                        highway: highway.to_owned(),
                        sac_scale: tags.sac_scale.map(str::to_owned),
                        surface: tags.surface.map(str::to_owned),
                    });
                } else if tags.is_public_parking() {
                    parking_ways.push((w.id(), tags.name.map(str::to_owned), w.refs().collect()));
                }
            }
            Element::Relation(_) => {}
        })
        .map_err(err)?;

    let wanted: HashSet<i64> = ex
        .ways
        .iter()
        .flat_map(|w| w.refs.iter().copied())
        .chain(
            parking_ways
                .iter()
                .flat_map(|(_, _, refs)| refs.iter().copied()),
        )
        .collect();
    let mut keep = |id: i64, lat: f64, lon: f64| {
        if wanted.contains(&id) {
            ex.nodes.insert(id, (lat, lon));
        }
    };
    ElementReader::from_path(path)
        .map_err(err)?
        .for_each(|element| match element {
            Element::Node(n) => keep(n.id(), n.lat(), n.lon()),
            Element::DenseNode(n) => keep(n.id(), n.lat(), n.lon()),
            _ => {}
        })
        .map_err(err)?;

    for (id, name, refs) in parking_ways {
        if let Some((lat, lon)) = centroid(&refs, &ex.nodes) {
            ex.parkings.push(Parking {
                osm_type: OsmType::Way,
                osm_id: id,
                name,
                lat,
                lon,
            });
        }
    }
    Ok(ex)
}

/// Vertex average of a way's nodes (a closed way's repeated last node is
/// skipped). Good enough to place a parking lot; not an area centroid.
fn centroid(refs: &[i64], nodes: &HashMap<i64, (f64, f64)>) -> Option<(f64, f64)> {
    let refs = match refs {
        [first, rest @ .., last] if first == last && !rest.is_empty() => &refs[..refs.len() - 1],
        _ => refs,
    };
    let pts: Vec<_> = refs.iter().filter_map(|id| nodes.get(id)).collect();
    if pts.is_empty() {
        return None;
    }
    #[allow(clippy::cast_precision_loss)]
    let n = pts.len() as f64;
    Some((
        pts.iter().map(|p| p.0).sum::<f64>() / n,
        pts.iter().map(|p| p.1).sum::<f64>() / n,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walkable_highways() {
        for h in ["footway", "path", "steps", "track", "service", "primary"] {
            assert!(is_walkable_highway(h), "{h}");
        }
        for h in [
            "motorway",
            "trunk",
            "trunk_link",
            "construction",
            "proposed",
            "trailhead",
        ] {
            assert!(!is_walkable_highway(h), "{h}");
        }
    }

    #[test]
    fn foot_access_rules() {
        assert!(is_open_on_foot(None, None));
        assert!(!is_open_on_foot(None, Some("private")));
        assert!(!is_open_on_foot(None, Some("no")));
        assert!(
            is_open_on_foot(Some("yes"), Some("private")),
            "foot=yes overrides"
        );
        assert!(is_open_on_foot(Some("designated"), Some("no")));
        assert!(
            !is_open_on_foot(Some("no"), Some("yes")),
            "foot=no overrides"
        );
        assert!(is_open_on_foot(None, Some("permissive")));
    }

    #[test]
    fn centroid_skips_closing_node() {
        let nodes = HashMap::from([
            (1, (0.0, 0.0)),
            (2, (0.0, 2.0)),
            (3, (2.0, 2.0)),
            (4, (2.0, 0.0)),
        ]);
        assert_eq!(centroid(&[1, 2, 3, 4, 1], &nodes), Some((1.0, 1.0)));
        assert_eq!(centroid(&[1, 3], &nodes), Some((1.0, 1.0)));
        assert_eq!(centroid(&[9], &nodes), None);
    }

    #[test]
    fn reads_the_devils_lake_fixture() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/osm/devils_lake.osm.pbf");
        let ex = read(&path).unwrap();
        assert!(ex.ways.len() > 500, "{} walkable ways", ex.ways.len());
        assert!(ex.ways.iter().all(|w| w.highway != "motorway"));
        assert!(ex.parkings.len() > 30, "{} parkings", ex.parkings.len());
        let missing = ex
            .ways
            .iter()
            .flat_map(|w| &w.refs)
            .filter(|id| !ex.nodes.contains_key(id))
            .count();
        assert_eq!(missing, 0, "ways reference nodes we didn't keep");
    }
}
