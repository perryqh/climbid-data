//! Per-area build configuration, loaded from a TOML file such as
//! `areas/devils_lake.toml`.

use std::path::Path;

use serde::Deserialize;

use crate::bbox::Bbox;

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
    pub raster: RasterConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RasterConfig {
    pub min_zoom: u8,
    pub max_zoom: u8,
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
        "raster zooms must satisfy min_zoom <= max_zoom <= {MAX_RASTER_ZOOM} (got {min}..={max})"
    )]
    BadZoomRange { min: u8, max: u8 },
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
        text.parse()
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
        let RasterConfig { min_zoom, max_zoom } = self.raster;
        if min_zoom > max_zoom || max_zoom > MAX_RASTER_ZOOM {
            return Err(ConfigError::BadZoomRange {
                min: min_zoom,
                max: max_zoom,
            });
        }
        Ok(self)
    }
}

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

        [raster]
        min_zoom = 13
        max_zoom = 18
    "#;

    #[test]
    fn parses_a_valid_config() {
        let cfg: AreaConfig = VALID.parse().unwrap();
        assert_eq!(cfg.slug, "devils_lake");
        assert_eq!(
            cfg.raster,
            RasterConfig {
                min_zoom: 13,
                max_zoom: 18
            }
        );
        assert!(cfg.bbox.contains(43.42, -89.72));
    }

    #[test]
    fn the_checked_in_devils_lake_config_is_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../areas/devils_lake.toml");
        AreaConfig::load(&path).unwrap();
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
        let bad = VALID.replace("min_zoom = 13", "min_zoom = 19");
        assert!(matches!(
            bad.parse::<AreaConfig>(),
            Err(ConfigError::BadZoomRange { min: 19, max: 18 })
        ));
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
}
