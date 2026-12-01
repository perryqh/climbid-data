//! Geographic bounding boxes in WGS84 degrees.

use serde::Deserialize;

/// An axis-aligned WGS84 bounding box. Does not cross the antimeridian.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(try_from = "RawBbox")]
pub struct Bbox {
    south: f64,
    west: f64,
    north: f64,
    east: f64,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum BboxError {
    #[error("{name} must be a finite number")]
    NotFinite { name: &'static str },
    #[error("latitude {name} = {value} is outside -90..=90")]
    LatitudeOutOfRange { name: &'static str, value: f64 },
    #[error("longitude {name} = {value} is outside -180..=180")]
    LongitudeOutOfRange { name: &'static str, value: f64 },
    #[error("south ({south}) must be less than north ({north})")]
    SouthNotBelowNorth { south: f64, north: f64 },
    #[error("west ({west}) must be less than east ({east})")]
    WestNotBelowEast { west: f64, east: f64 },
}

impl Bbox {
    /// Builds a validated bounding box.
    ///
    /// # Errors
    /// Returns an error if any edge is not finite, out of range, or the
    /// edges are not strictly ordered (south < north, west < east).
    pub fn new(south: f64, west: f64, north: f64, east: f64) -> Result<Self, BboxError> {
        for (name, value) in [
            ("south", south),
            ("west", west),
            ("north", north),
            ("east", east),
        ] {
            if !value.is_finite() {
                return Err(BboxError::NotFinite { name });
            }
        }
        for (name, value) in [("south", south), ("north", north)] {
            if !(-90.0..=90.0).contains(&value) {
                return Err(BboxError::LatitudeOutOfRange { name, value });
            }
        }
        for (name, value) in [("west", west), ("east", east)] {
            if !(-180.0..=180.0).contains(&value) {
                return Err(BboxError::LongitudeOutOfRange { name, value });
            }
        }
        if south >= north {
            return Err(BboxError::SouthNotBelowNorth { south, north });
        }
        if west >= east {
            return Err(BboxError::WestNotBelowEast { west, east });
        }
        Ok(Self {
            south,
            west,
            north,
            east,
        })
    }

    #[must_use]
    pub fn south(&self) -> f64 {
        self.south
    }

    #[must_use]
    pub fn west(&self) -> f64 {
        self.west
    }

    #[must_use]
    pub fn north(&self) -> f64 {
        self.north
    }

    #[must_use]
    pub fn east(&self) -> f64 {
        self.east
    }

    /// True if the point lies inside or on the edge of the box.
    #[must_use]
    pub fn contains(&self, lat: f64, lon: f64) -> bool {
        (self.south..=self.north).contains(&lat) && (self.west..=self.east).contains(&lon)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawBbox {
    south: f64,
    west: f64,
    north: f64,
    east: f64,
}

impl TryFrom<RawBbox> for Bbox {
    type Error = BboxError;

    fn try_from(raw: RawBbox) -> Result<Self, Self::Error> {
        Bbox::new(raw.south, raw.west, raw.north, raw.east)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_a_valid_box() {
        let b = Bbox::new(43.385, -89.765, 43.440, -89.655).unwrap();
        assert!((b.south() - 43.385).abs() < f64::EPSILON);
        assert!((b.east() - -89.655).abs() < f64::EPSILON);
    }

    #[test]
    fn contains_is_inclusive_of_edges() {
        let b = Bbox::new(0.0, 0.0, 1.0, 1.0).unwrap();
        assert!(b.contains(0.5, 0.5));
        assert!(b.contains(0.0, 1.0));
        assert!(!b.contains(1.1, 0.5));
        assert!(!b.contains(0.5, -0.1));
    }

    #[test]
    fn rejects_inverted_edges() {
        assert_eq!(
            Bbox::new(2.0, 0.0, 1.0, 1.0),
            Err(BboxError::SouthNotBelowNorth {
                south: 2.0,
                north: 1.0
            })
        );
        assert_eq!(
            Bbox::new(0.0, 1.0, 1.0, 1.0),
            Err(BboxError::WestNotBelowEast {
                west: 1.0,
                east: 1.0
            })
        );
    }

    #[test]
    fn rejects_out_of_range_and_non_finite() {
        assert_eq!(
            Bbox::new(-91.0, 0.0, 1.0, 1.0),
            Err(BboxError::LatitudeOutOfRange {
                name: "south",
                value: -91.0
            })
        );
        assert_eq!(
            Bbox::new(0.0, 0.0, 1.0, 181.0),
            Err(BboxError::LongitudeOutOfRange {
                name: "east",
                value: 181.0
            })
        );
        assert_eq!(
            Bbox::new(0.0, f64::NAN, 1.0, 1.0),
            Err(BboxError::NotFinite { name: "west" })
        );
    }
}
