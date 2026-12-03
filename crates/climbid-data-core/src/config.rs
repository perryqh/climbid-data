//! Per-area build configuration, loaded from a TOML file such as
//! `areas/devils_lake.toml`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::bbox::Bbox;
use crate::tiles::BasemapConfig;
use crate::walking::SpeedModel;

/// Highest zoom we will fetch raster tiles for. NAIP/USGS imagery has no
/// useful detail past this, and each extra level quadruples the tile count.
pub const MAX_RASTER_ZOOM: u8 = 20;

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AreaConfig {
    /// Human-readable area name, e.g. "Devils Lake".
    pub name: String,
    /// File-name-safe identifier used for pack ids and output paths.
    pub slug: String,
    /// UUID of the root area in `OpenBeta`'s area tree.
    pub openbeta_root: String,
    pub bbox: Bbox,
    /// Local input files. Relative paths are resolved against the config
    /// file's directory by [`AreaConfig::load`].
    #[serde(default)]
    pub inputs: Inputs,
    /// Raster basemaps, one `PMTiles` archive each.
    #[serde(default, rename = "basemap")]
    pub basemaps: Vec<BasemapConfig>,
    /// Approach routing settings; every field has a default.
    #[serde(default)]
    pub approach: ApproachConfig,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inputs {
    /// OSM PBF covering the bbox.
    pub osm: Option<PathBuf>,
    /// Float32 elevation `GeoTIFF` (EPSG:4326) covering the bbox.
    pub dem: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ApproachConfig {
    /// Farthest an area or parking lot may be from a trail, meters. Beyond
    /// this an area is reported as `no_trail_nearby`.
    pub max_snap_m: f64,
    /// How many approaches (from distinct lots) to keep per area.
    pub parkings_per_area: usize,
    pub speed_model: SpeedModel,
    /// Off-trail speed as a fraction of on-trail speed (Tobler suggests 0.6).
    pub off_trail_factor: f64,
}

impl Default for ApproachConfig {
    fn default() -> Self {
        Self {
            max_snap_m: 250.0,
            parkings_per_area: 3,
            speed_model: SpeedModel::Tobler,
            off_trail_factor: 0.6,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid config: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("slug {0:?} must be non-empty and contain only a-z, 0-9, '_' or '-'")]
    BadSlug(String),
    #[error("openbeta_root {0:?} is not a UUID (8-4-4-4-12 hex digits)")]
    BadUuid(String),
    #[error(
        "basemap {basemap}: zooms must satisfy min_zoom <= max_zoom <= {MAX_RASTER_ZOOM} \
         (got {min}..={max})"
    )]
    BadZoomRange { basemap: String, min: u8, max: u8 },
    #[error("basemap: {0}")]
    BadBasemap(String),
    #[error("approach: {0}")]
    BadApproach(&'static str),
}

impl AreaConfig {
    /// Reads and validates a config file.
    ///
    /// # Errors
    /// Returns an error if the file cannot be read, is not valid TOML for
    /// this schema, or fails validation.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let mut cfg: AreaConfig = text.parse()?;
        let dir = path.parent().unwrap_or(Path::new(""));
        for input in [&mut cfg.inputs.osm, &mut cfg.inputs.dem]
            .into_iter()
            .flatten()
        {
            if input.is_relative() {
                *input = dir.join(&*input);
            }
        }
        Ok(cfg)
    }

    fn validate(self) -> Result<Self, ConfigError> {
        let slug_ok = !self.slug.is_empty()
            && self
                .slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !slug_ok {
            return Err(ConfigError::BadSlug(self.slug));
        }
        if !is_uuid(&self.openbeta_root) {
            return Err(ConfigError::BadUuid(self.openbeta_root));
        }
        let mut names = HashSet::new();
        for b in &self.basemaps {
            let name_ok = !b.name.is_empty()
                && b.name.bytes().all(|c| {
                    c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_' || c == b'-'
                });
            if !name_ok {
                return Err(ConfigError::BadBasemap(format!(
                    "name {:?} must be non-empty and contain only a-z, 0-9, '_' or '-'",
                    b.name
                )));
            }
            if !names.insert(b.name.as_str()) {
                return Err(ConfigError::BadBasemap(format!(
                    "duplicate name {:?}",
                    b.name
                )));
            }
            if b.sources.is_empty() {
                return Err(ConfigError::BadBasemap(format!(
                    "{} has no sources",
                    b.name
                )));
            }
            let mut zooms: Vec<(u8, u8)> = Vec::new();
            for src in &b.sources {
                let (min, max) = src.zooms();
                if min > max || max > MAX_RASTER_ZOOM {
                    return Err(ConfigError::BadZoomRange {
                        basemap: b.name.clone(),
                        min,
                        max,
                    });
                }
                if zooms.iter().any(|&(lo, hi)| min <= hi && lo <= max) {
                    return Err(ConfigError::BadBasemap(format!(
                        "{}: sources overlap at zooms {min}..={max}",
                        b.name
                    )));
                }
                zooms.push((min, max));
            }
        }
        let a = self.approach;
        if !(a.max_snap_m.is_finite() && a.max_snap_m > 0.0) {
            return Err(ConfigError::BadApproach(
                "max_snap_m must be a positive number",
            ));
        }
        if a.parkings_per_area == 0 {
            return Err(ConfigError::BadApproach(
                "parkings_per_area must be at least 1",
            ));
        }
        if !(a.off_trail_factor > 0.0 && a.off_trail_factor <= 1.0) {
            return Err(ConfigError::BadApproach(
                "off_trail_factor must be in (0, 1]",
            ));
        }
        Ok(self)
    }
}

/// Parses and validates a config from TOML text.
///
/// ```
/// use climbid_data_core::AreaConfig;
///
/// let cfg: AreaConfig = r#"
///     name = "Example Crag"
///     slug = "example_crag"
///     openbeta_root = "bf4481e8-d698-5b5f-a46d-81f807c26d7d"
///     bbox = { south = 43.0, west = -90.0, north = 43.1, east = -89.9 }
///
///     [[basemap]]
///     name = "topo"
///     source = [{ kind = "usgs_xyz", service = "USGSTopo", min_zoom = 13, max_zoom = 16 }]
/// "#.parse().unwrap();
/// assert_eq!(cfg.basemaps[0].sources[0].zooms(), (13, 16));
/// ```
impl std::str::FromStr for AreaConfig {
    type Err = ConfigError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        toml::from_str::<AreaConfig>(s)?.validate()
    }
}

fn is_uuid(s: &str) -> bool {
    let groups: Vec<&str> = s.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, len)| g.len() == len && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID: &str = r#"
        name = "Devils Lake"
        slug = "devils_lake"
        openbeta_root = "bf4481e8-d698-5b5f-a46d-81f807c26d7d"

        [bbox]
        south = 43.385
        west = -89.765
        north = 43.440
        east = -89.655

        [[basemap]]
        name = "imagery"
        [[basemap.source]]
        kind = "usgs_xyz"
        service = "USGSImageryTopo"
        min_zoom = 13
        max_zoom = 16
        [[basemap.source]]
        kind = "naip"
        min_zoom = 17
        max_zoom = 18

        [[basemap]]
        name = "topo"
        [[basemap.source]]
        kind = "usgs_xyz"
        service = "USGSTopo"
        min_zoom = 13
        max_zoom = 15
    "#;

    #[test]
    fn parses_a_valid_config() {
        let cfg: AreaConfig = VALID.parse().unwrap();
        assert_eq!(cfg.slug, "devils_lake");
        let names: Vec<_> = cfg.basemaps.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["imagery", "topo"]);
        assert_eq!(cfg.basemaps[0].sources[1].zooms(), (17, 18));
        assert_eq!(cfg.inputs, Inputs::default());
        assert!(cfg.bbox.contains(43.42, -89.72));
    }

    #[test]
    fn the_checked_in_devils_lake_config_is_valid_and_its_inputs_exist() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../areas/devils_lake.toml");
        let cfg = AreaConfig::load(&path).unwrap();
        for input in [&cfg.inputs.osm, &cfg.inputs.dem] {
            let input = input.as_ref().expect("devils_lake.toml names its inputs");
            assert!(
                input.exists(),
                "{} resolved relative to the config",
                input.display()
            );
        }
    }

    #[test]
    fn rejects_bad_slug() {
        let bad = VALID.replace("devils_lake", "Devils Lake!");
        assert!(matches!(
            bad.parse::<AreaConfig>(),
            Err(ConfigError::BadSlug(_))
        ));
    }

    #[test]
    fn rejects_bad_uuid() {
        let bad = VALID.replace("bf4481e8-d698", "bf4481e8d698");
        assert!(matches!(
            bad.parse::<AreaConfig>(),
            Err(ConfigError::BadUuid(_))
        ));
    }

    #[test]
    fn rejects_inverted_zoom_range() {
        let bad = VALID.replace("min_zoom = 17", "min_zoom = 19");
        assert!(matches!(
            bad.parse::<AreaConfig>(),
            Err(ConfigError::BadZoomRange {
                min: 19,
                max: 18,
                ..
            })
        ));
    }

    #[test]
    fn basemap_rules() {
        let check = |from: &str, to: &str| {
            let toml = VALID.replacen(from, to, 1);
            assert!(toml != VALID, "replacement {from:?} did nothing");
            toml.parse::<AreaConfig>()
        };
        let overlap = check("min_zoom = 17", "min_zoom = 16");
        assert!(
            matches!(&overlap, Err(ConfigError::BadBasemap(m)) if m.contains("overlap")),
            "{overlap:?}"
        );
        let dup = check("name = \"topo\"", "name = \"imagery\"");
        assert!(
            matches!(&dup, Err(ConfigError::BadBasemap(m)) if m.contains("duplicate")),
            "{dup:?}"
        );
        let bad_name = check("name = \"topo\"", "name = \"Topo Map\"");
        assert!(matches!(bad_name, Err(ConfigError::BadBasemap(_))));
        let bad_kind = check("kind = \"naip\"", "kind = \"bing\"");
        assert!(matches!(bad_kind, Err(ConfigError::Parse(_))));
        let no_basemaps = VALID[..VALID.find("[[basemap]]").unwrap()].parse::<AreaConfig>();
        assert!(
            no_basemaps.unwrap().basemaps.is_empty(),
            "basemaps are optional"
        );
    }

    #[test]
    fn relative_inputs_resolve_against_the_config_directory() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("areas");
        std::fs::create_dir(&sub).unwrap();
        let path = sub.join("x.toml");
        let toml = VALID.replace(
            "[bbox]",
            "[inputs]\nosm = \"../data/x.osm.pbf\"\ndem = \"/abs/x.tif\"\n\n[bbox]",
        );
        std::fs::write(&path, toml).unwrap();
        let cfg = AreaConfig::load(&path).unwrap();
        assert_eq!(cfg.inputs.osm.unwrap(), sub.join("../data/x.osm.pbf"));
        assert_eq!(cfg.inputs.dem.unwrap(), PathBuf::from("/abs/x.tif"));
    }

    #[test]
    fn rejects_invalid_bbox_via_toml() {
        let bad = VALID.replace("south = 43.385", "south = 44.0");
        let err = bad.parse::<AreaConfig>().unwrap_err();
        assert!(err.to_string().contains("south"), "{err}");
    }

    #[test]
    fn rejects_unknown_fields() {
        let bad = format!("{VALID}\nextra = 1\n");
        assert!(matches!(
            bad.parse::<AreaConfig>(),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn rejects_unknown_top_level_fields() {
        let bad = format!("extra = 1\n{VALID}");
        assert!(matches!(
            bad.parse::<AreaConfig>(),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn rejects_missing_fields() {
        let bad = VALID.replace("slug = \"devils_lake\"", "");
        let err = bad.parse::<AreaConfig>().unwrap_err();
        assert!(err.to_string().contains("slug"), "{err}");
    }

    #[test]
    fn slug_rules() {
        for bad in ["", "Devils", "devils lake", "devils.lake", "dévils"] {
            let toml = VALID.replace("slug = \"devils_lake\"", &format!("slug = {bad:?}"));
            assert!(
                matches!(toml.parse::<AreaConfig>(), Err(ConfigError::BadSlug(_))),
                "slug {bad:?} should be rejected"
            );
        }
        for good in ["a", "devils-lake", "area_51"] {
            let toml = VALID.replace("slug = \"devils_lake\"", &format!("slug = {good:?}"));
            assert!(
                toml.parse::<AreaConfig>().is_ok(),
                "slug {good:?} should be accepted"
            );
        }
    }

    #[test]
    fn uuid_rules() {
        let root = "bf4481e8-d698-5b5f-a46d-81f807c26d7d";
        for bad in [
            "",
            "bf4481e8-d698-5b5f-a46d-81f807c26d7", // last group too short
            "bf4481e8-d698-5b5f-a46d-81f807c26d7dd", // last group too long
            "bf4481e8-d698-5b5f-a46d-81f807c26d7g", // non-hex
            "bf4481e8-d698-5b5f-a46d81f807c26d7d", // four groups
        ] {
            let toml = VALID.replace(root, bad);
            assert!(
                matches!(toml.parse::<AreaConfig>(), Err(ConfigError::BadUuid(_))),
                "uuid {bad:?} should be rejected"
            );
        }
        let upper = VALID.replace(root, &root.to_uppercase());
        assert!(
            upper.parse::<AreaConfig>().is_ok(),
            "uppercase hex is a valid UUID"
        );
    }

    #[test]
    fn zoom_bounds() {
        let with = |max: u8| {
            VALID
                .replace("max_zoom = 18", &format!("max_zoom = {max}"))
                .parse::<AreaConfig>()
        };
        assert!(with(17).is_ok(), "a single zoom level is allowed");
        assert!(with(MAX_RASTER_ZOOM).is_ok());
        assert!(matches!(
            with(MAX_RASTER_ZOOM + 1),
            Err(ConfigError::BadZoomRange { .. })
        ));
        // Negative or > 255 zooms fail to deserialize into u8.
        assert!(matches!(
            VALID
                .replace("min_zoom = 17", "min_zoom = -1")
                .parse::<AreaConfig>(),
            Err(ConfigError::Parse(_))
        ));
    }

    #[test]
    fn approach_section_defaults_when_absent() {
        let cfg: AreaConfig = VALID.parse().unwrap();
        assert_eq!(cfg.approach, ApproachConfig::default());
    }

    #[test]
    fn approach_section_overrides_and_validates() {
        let with = |extra: &str| format!("{VALID}\n[approach]\n{extra}\n").parse::<AreaConfig>();
        let cfg = with("max_snap_m = 100\nspeed_model = \"naismith\"").unwrap();
        assert!((cfg.approach.max_snap_m - 100.0).abs() < f64::EPSILON);
        assert_eq!(cfg.approach.speed_model, SpeedModel::Naismith);
        assert_eq!(
            cfg.approach.parkings_per_area, 3,
            "unset fields keep defaults"
        );
        for bad in [
            "max_snap_m = 0",
            "max_snap_m = -5",
            "parkings_per_area = 0",
            "off_trail_factor = 0",
            "off_trail_factor = 1.5",
        ] {
            assert!(
                matches!(with(bad), Err(ConfigError::BadApproach(_))),
                "{bad} should be rejected"
            );
        }
        assert!(matches!(
            with("speed_model = \"fast\""),
            Err(ConfigError::Parse(_))
        ));
        assert!(matches!(with("bogus = 1"), Err(ConfigError::Parse(_))));
    }
}
