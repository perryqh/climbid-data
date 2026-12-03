//! Elevation lookups from a single-band float32 `GeoTIFF` in EPSG:4326, such
//! as the USGS 3DEP clip `scripts/fetch_fixtures.sh` downloads.

use std::fs::File;
use std::path::Path;

use tiff::decoder::{Decoder, DecodingResult};
use tiff::tags::Tag;

#[derive(Debug, thiserror::Error)]
pub enum DemError {
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("{path}: {source}")]
    Tiff {
        path: String,
        #[source]
        source: tiff::TiffError,
    },
    #[error("{path}: {reason}")]
    Unsupported { path: String, reason: String },
}

/// A regular lat/lon grid of elevations in meters.
///
/// Uses `GeoTIFF`'s default pixel-is-area convention: the tiepoint is the
/// outer corner of pixel (0, 0), and each sample sits at its pixel's center.
#[derive(Debug, Clone)]
pub struct Dem {
    width: usize,
    height: usize,
    /// Longitude of the raster's west edge.
    west: f64,
    /// Latitude of the raster's north edge.
    north: f64,
    /// Pixel size in degrees (lon, lat).
    step_lon: f64,
    step_lat: f64,
    data: Vec<f32>,
}

impl Dem {
    /// Loads a `GeoTIFF`.
    ///
    /// # Errors
    /// Returns an error if the file is not a float32 `GeoTIFF` with pixel
    /// scale and tiepoint tags.
    pub fn load(path: &Path) -> Result<Self, DemError> {
        let p = path.display().to_string();
        let tiff_err = |source| DemError::Tiff {
            path: p.clone(),
            source,
        };
        let file = File::open(path).map_err(|source| DemError::Io {
            path: p.clone(),
            source,
        })?;
        let mut dec = Decoder::new(file).map_err(tiff_err)?;
        let (w, h) = dec.dimensions().map_err(tiff_err)?;
        let scale = dec
            .get_tag_f64_vec(Tag::ModelPixelScaleTag)
            .map_err(tiff_err)?;
        let tie = dec
            .get_tag_f64_vec(Tag::ModelTiepointTag)
            .map_err(tiff_err)?;
        if scale.len() < 2 || tie.len() < 6 || tie[0] != 0.0 || tie[1] != 0.0 {
            return Err(DemError::Unsupported {
                path: p,
                reason: "expected one tiepoint at raster (0, 0) and a pixel scale".into(),
            });
        }
        let DecodingResult::F32(data) = dec.read_image().map_err(tiff_err)? else {
            return Err(DemError::Unsupported {
                path: p,
                reason: "expected float32 samples".into(),
            });
        };
        Ok(Self::from_grid(
            w as usize, h as usize, tie[3], tie[4], scale[0], scale[1], data,
        ))
    }

    /// Builds a DEM from raw parts (row-major, north row first).
    ///
    /// # Panics
    /// Panics if `data.len() != width * height`.
    #[must_use]
    pub fn from_grid(
        width: usize,
        height: usize,
        west: f64,
        north: f64,
        step_lon: f64,
        step_lat: f64,
        data: Vec<f32>,
    ) -> Self {
        assert_eq!(data.len(), width * height, "grid size mismatch");
        Self {
            width,
            height,
            west,
            north,
            step_lon,
            step_lat,
            data,
        }
    }

    /// True if (lat, lon) is inside the raster's outer edges.
    #[must_use]
    pub fn covers(&self, lat: f64, lon: f64) -> bool {
        #[allow(clippy::cast_precision_loss)] // raster sizes are far below 2^52
        let (w, h) = (self.width as f64, self.height as f64);
        (self.west..=self.west + w * self.step_lon).contains(&lon)
            && (self.north - h * self.step_lat..=self.north).contains(&lat)
    }

    /// Bilinearly interpolated elevation in meters, or `None` outside the
    /// raster. Within half a pixel of the edge the nearest edge samples are
    /// used.
    #[must_use]
    pub fn elevation(&self, lat: f64, lon: f64) -> Option<f64> {
        if !self.covers(lat, lon) {
            return None;
        }
        // Continuous pixel coordinates of the sample centers.
        let fx = (lon - self.west) / self.step_lon - 0.5;
        let fy = (self.north - lat) / self.step_lat - 0.5;
        let (x0, tx) = Self::split(fx, self.width);
        let (y0, ty) = Self::split(fy, self.height);
        let x1 = (x0 + 1).min(self.width - 1);
        let y1 = (y0 + 1).min(self.height - 1);
        let at = |x: usize, y: usize| f64::from(self.data[y * self.width + x]);
        let top = at(x0, y0) * (1.0 - tx) + at(x1, y0) * tx;
        let bottom = at(x0, y1) * (1.0 - tx) + at(x1, y1) * tx;
        Some(top * (1.0 - ty) + bottom * ty)
    }

    /// Splits a continuous pixel coordinate into a clamped index and weight.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped to 0..len
    fn split(f: f64, len: usize) -> (usize, f64) {
        #[allow(clippy::cast_precision_loss)]
        let max = (len - 1) as f64;
        let f = f.clamp(0.0, max);
        let i = f.floor();
        (i as usize, f - i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 3x2 grid, 1-degree pixels, west edge 0, north edge 2:
    /// row 0 (lat center 1.5): 10 20 30
    /// row 1 (lat center 0.5): 40 50 60
    fn grid() -> Dem {
        Dem::from_grid(3, 2, 0.0, 2.0, 1.0, 1.0, vec![10., 20., 30., 40., 50., 60.])
    }

    #[test]
    fn samples_sit_at_pixel_centers() {
        let d = grid();
        assert_eq!(d.elevation(1.5, 0.5), Some(10.0));
        assert_eq!(d.elevation(0.5, 2.5), Some(60.0));
    }

    #[test]
    fn interpolates_between_centers() {
        let d = grid();
        assert_eq!(d.elevation(1.5, 1.0), Some(15.0)); // halfway along row 0
        assert_eq!(d.elevation(1.0, 0.5), Some(25.0)); // halfway down column 0
        assert_eq!(d.elevation(1.0, 1.0), Some(30.0)); // center of 4
    }

    #[test]
    fn clamps_near_edges_and_rejects_outside() {
        let d = grid();
        assert_eq!(d.elevation(1.9, 0.1), Some(10.0));
        assert_eq!(d.elevation(2.0, 3.0), Some(30.0));
        assert_eq!(d.elevation(2.01, 1.0), None);
        assert_eq!(d.elevation(1.0, -0.01), None);
    }

    #[test]
    fn loads_the_devils_lake_fixture() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/dem/devils_lake.tif");
        let d = Dem::load(&path).unwrap();
        let lake = d.elevation(43.4175, -89.7275).unwrap();
        assert!((290.0..297.0).contains(&lake), "{lake}");
        assert!(d.elevation(43.45, -89.7).is_none());
    }
}
