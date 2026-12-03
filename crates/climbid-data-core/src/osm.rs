//! Reads the parts of an OSM PBF file that approach routing needs: walkable
//! ways and parking, near an area.
//!
//! Memory is proportional to what is kept, not to the file, so a statewide
//! extract costs little more than a park-sized clip. With a bbox, three
//! streaming passes:
//!
//! 1. ids of the nodes inside the bbox (a small set);
//! 2. walkable ways and parking areas that touch one of those nodes, plus
//!    parking nodes inside the bbox;
//! 3. coordinates for just the nodes those ways reference, including the
//!    ones outside the bbox, so ways stay whole.
//!
//! Each pass decodes the file's blocks in parallel (rayon) and merges
//! per-block results; output is sorted so it doesn't depend on thread timing.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use osmpbf::{BlobDecode, BlobReader, Element};
use rayon::iter::{ParallelBridge, ParallelIterator};

use crate::bbox::Bbox;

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

/// Runs `visit` over every element of the file, one accumulator per block,
/// blocks decoded in parallel, then merges the accumulators.
fn scan<T, V, M>(path: &Path, visit: V, merge: M) -> Result<T, OsmError>
where
    T: Default + Send,
    V: Fn(&mut T, Element) + Sync,
    M: Fn(T, T) -> T + Sync,
{
    let err = |source| OsmError {
        path: path.display().to_string(),
        source,
    };
    BlobReader::from_path(path)
        .map_err(err)?
        .par_bridge()
        .map(|blob| {
            let mut acc = T::default();
            if let BlobDecode::OsmData(block) = blob?.decode()? {
                for element in block.elements() {
                    visit(&mut acc, element);
                }
            }
            Ok(acc)
        })
        .try_reduce(T::default, |a, b| Ok(merge(a, b)))
        .map_err(err)
}

#[derive(Default)]
struct Kept {
    ways: Vec<WalkableWay>,
    parking_nodes: Vec<Parking>,
    /// Parking areas: (way id, name, refs); positioned after the coordinate pass.
    parking_ways: Vec<(i64, Option<String>, Vec<i64>)>,
}

impl Kept {
    fn merge(mut self, other: Kept) -> Kept {
        self.ways.extend(other.ways);
        self.parking_nodes.extend(other.parking_nodes);
        self.parking_ways.extend(other.parking_ways);
        self
    }
}

fn node_coords(element: &Element) -> Option<(i64, f64, f64)> {
    match element {
        Element::Node(n) => Some((n.id(), n.lat(), n.lon())),
        Element::DenseNode(n) => Some((n.id(), n.lat(), n.lon())),
        _ => None,
    }
}

/// Pass 1: ids of the nodes inside `bbox`.
fn nodes_inside(path: &Path, bbox: &Bbox) -> Result<HashSet<i64>, OsmError> {
    scan(
        path,
        |set: &mut HashSet<i64>, element| {
            if let Some((id, lat, lon)) = node_coords(&element)
                && bbox.contains(lat, lon)
            {
                set.insert(id);
            }
        },
        |mut a, b| {
            a.extend(b);
            a
        },
    )
}

/// Pass 2: walkable ways and parking areas touching the area (all of them
/// when `inside` is `None`), and parking nodes inside it. Sorted by id.
fn keep(path: &Path, inside: Option<&HashSet<i64>>) -> Result<Kept, OsmError> {
    let touches = |refs: &[i64]| inside.is_none_or(|set| refs.iter().any(|r| set.contains(r)));
    let mut kept: Kept = scan(
        path,
        |kept: &mut Kept, element| {
            if let Some((id, lat, lon)) = node_coords(&element) {
                let tags = match &element {
                    Element::Node(n) => Tags::from(n.tags()),
                    Element::DenseNode(n) => Tags::from(n.tags()),
                    _ => return,
                };
                if tags.is_public_parking() && inside.is_none_or(|set| set.contains(&id)) {
                    kept.parking_nodes.push(Parking {
                        osm_type: OsmType::Node,
                        osm_id: id,
                        name: tags.name.map(str::to_owned),
                        lat,
                        lon,
                    });
                }
                return;
            }
            let Element::Way(w) = element else { return };
            let tags = Tags::from(w.tags());
            let walkable = tags.walkable_highway();
            if walkable.is_none() && !tags.is_public_parking() {
                return;
            }
            let refs: Vec<i64> = w.refs().collect();
            if !touches(&refs) {
                return;
            }
            if let Some(highway) = walkable {
                kept.ways.push(WalkableWay {
                    id: w.id(),
                    refs,
                    highway: highway.to_owned(),
                    sac_scale: tags.sac_scale.map(str::to_owned),
                    surface: tags.surface.map(str::to_owned),
                });
            } else {
                kept.parking_ways
                    .push((w.id(), tags.name.map(str::to_owned), refs));
            }
        },
        Kept::merge,
    )?;
    // Blocks finish in any order; sort so the graph (and the pack) don't
    // depend on thread timing.
    kept.ways.sort_by_key(|w| w.id);
    kept.parking_ways.sort_by_key(|p| p.0);
    kept.parking_nodes.sort_by_key(|p| p.osm_id);
    Ok(kept)
}

/// Pass 3: coordinates of the `wanted` nodes.
fn coords(path: &Path, wanted: &HashSet<i64>) -> Result<HashMap<i64, (f64, f64)>, OsmError> {
    scan(
        path,
        |map: &mut HashMap<i64, (f64, f64)>, element| {
            if let Some((id, lat, lon)) = node_coords(&element)
                && wanted.contains(&id)
            {
                map.insert(id, (lat, lon));
            }
        },
        |mut a, b| {
            a.extend(b);
            a
        },
    )
}

/// Reads walkable ways and public parking from a PBF file. With a `bbox`,
/// only ways touching it (kept whole) and parking inside it.
///
/// # Errors
/// Returns an error if the file cannot be read or decoded.
pub fn read(path: &Path, bbox: Option<&Bbox>) -> Result<OsmExtract, OsmError> {
    let inside = bbox.map(|b| nodes_inside(path, b)).transpose()?;
    let kept = keep(path, inside.as_ref())?;
    drop(inside);
    let wanted: HashSet<i64> = kept
        .ways
        .iter()
        .flat_map(|w| w.refs.iter().copied())
        .chain(
            kept.parking_ways
                .iter()
                .flat_map(|(_, _, refs)| refs.iter().copied()),
        )
        .collect();
    let mut ex = OsmExtract {
        nodes: coords(path, &wanted)?,
        ways: kept.ways,
        parkings: kept.parking_nodes,
    };
    for (id, name, refs) in kept.parking_ways {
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
        let ex = read(&path, None).unwrap();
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

    #[test]
    fn a_bbox_keeps_only_nearby_ways_but_keeps_them_whole() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/osm/devils_lake.osm.pbf");
        let all = read(&path, None).unwrap();
        // A small box around the south shore.
        let b = Bbox::new(43.405, -89.74, 43.415, -89.71).unwrap();
        let near = read(&path, Some(&b)).unwrap();
        assert!(
            near.ways.len() < all.ways.len() / 2,
            "{} of {}",
            near.ways.len(),
            all.ways.len()
        );
        assert!(
            near.ways.len() > 20,
            "only {} ways near the south shore",
            near.ways.len()
        );
        for w in &near.ways {
            assert!(
                w.refs.iter().any(|r| {
                    let (lat, lon) = near.nodes[r];
                    b.contains(lat, lon)
                }),
                "way {} doesn't touch the bbox",
                w.id
            );
            assert!(
                w.refs.iter().all(|r| near.nodes.contains_key(r)),
                "way {} incomplete",
                w.id
            );
        }
        assert!(
            near.parkings
                .iter()
                .all(|p| b.contains(p.lat, p.lon) || p.osm_type == OsmType::Way)
        );
    }

    #[test]
    fn reading_is_deterministic_despite_parallel_decoding() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/osm/devils_lake.osm.pbf");
        let first = read(&path, None).unwrap();
        for _ in 0..3 {
            let again = read(&path, None).unwrap();
            assert_eq!(again.ways, first.ways);
            assert_eq!(again.parkings, first.parkings);
        }
    }
}
