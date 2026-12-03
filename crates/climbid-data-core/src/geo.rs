//! Small geometry helpers: a local metric projection and polyline encoding.

/// Mean Earth radius (IUGG), meters.
pub const EARTH_RADIUS_M: f64 = 6_371_008.8;

/// Equirectangular projection to meters around a reference point.
///
/// Over an area the size of a state park (about 10 km across) the distance
/// error is well under 0.1%, far below GPS and DEM error, and it makes
/// segment math plain 2D geometry.
#[derive(Debug, Clone, Copy)]
pub struct LocalProjection {
    lat0: f64,
    lon0: f64,
    cos_lat0: f64,
}

impl LocalProjection {
    #[must_use]
    pub fn new(lat0: f64, lon0: f64) -> Self {
        Self {
            lat0,
            lon0,
            cos_lat0: lat0.to_radians().cos(),
        }
    }

    /// (lat, lon) in degrees to (x east, y north) in meters.
    #[must_use]
    pub fn project(&self, lat: f64, lon: f64) -> [f64; 2] {
        [
            EARTH_RADIUS_M * (lon - self.lon0).to_radians() * self.cos_lat0,
            EARTH_RADIUS_M * (lat - self.lat0).to_radians(),
        ]
    }

    /// Inverse of [`project`](Self::project).
    #[must_use]
    pub fn unproject(&self, [x, y]: [f64; 2]) -> (f64, f64) {
        (
            self.lat0 + (y / EARTH_RADIUS_M).to_degrees(),
            self.lon0 + (x / (EARTH_RADIUS_M * self.cos_lat0)).to_degrees(),
        )
    }
}

/// Euclidean distance between two projected points.
#[must_use]
pub fn dist(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

/// Encodes (lat, lon) points with Google's polyline algorithm at precision 5
/// (about 1 m), the format `MapLibre` and most map SDKs decode natively.
#[must_use]
pub fn encode_polyline(points: &[(f64, f64)]) -> String {
    let mut out = String::new();
    let (mut prev_lat, mut prev_lon) = (0i64, 0i64);
    for &(lat, lon) in points {
        let (lat, lon) = (to_e5(lat), to_e5(lon));
        encode_value(lat - prev_lat, &mut out);
        encode_value(lon - prev_lon, &mut out);
        (prev_lat, prev_lon) = (lat, lon);
    }
    out
}

#[allow(clippy::cast_possible_truncation)] // coordinates are within ±180°
fn to_e5(deg: f64) -> i64 {
    (deg * 1e5).round() as i64
}

fn encode_value(v: i64, out: &mut String) {
    let mut v = if v < 0 { !(v << 1) } else { v << 1 };
    while v >= 0x20 {
        out.push(char::from(u8::try_from((0x20 | (v & 0x1f)) + 63).unwrap()));
        v >>= 5;
    }
    out.push(char::from(u8::try_from(v + 63).unwrap()));
}

/// Decodes a precision-5 polyline. Returns `None` on malformed input.
#[must_use]
pub fn decode_polyline(s: &str) -> Option<Vec<(f64, f64)>> {
    let mut bytes = s.bytes().peekable();
    let mut points = Vec::new();
    let (mut lat, mut lon) = (0i64, 0i64);
    // Ok(None) = clean end of input; Err = input ends mid-value or holds a
    // byte outside the encoding's range.
    let mut next = || -> Result<Option<i64>, ()> {
        let (mut result, mut shift) = (0i64, 0u32);
        loop {
            let Some(byte) = bytes.next() else {
                return if shift == 0 { Ok(None) } else { Err(()) };
            };
            let b = i64::from(byte.checked_sub(63).ok_or(())?);
            result |= (b & 0x1f) << shift;
            shift += 5;
            if b < 0x20 {
                break;
            }
            if shift > 60 {
                return Err(());
            }
        }
        Ok(Some(if result & 1 == 1 {
            !(result >> 1)
        } else {
            result >> 1
        }))
    };
    while let Some(dlat) = next().ok()? {
        let dlon = next().ok()??;
        lat += dlat;
        lon += dlon;
        #[allow(clippy::cast_precision_loss)] // values are bounded by ±18,000,000
        points.push((lat as f64 / 1e5, lon as f64 / 1e5));
    }
    Some(points)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polyline_matches_googles_reference_example() {
        // From Google's "Encoded Polyline Algorithm Format" documentation.
        let pts = [(38.5, -120.2), (40.7, -120.95), (43.252, -126.453)];
        let encoded = encode_polyline(&pts);
        assert_eq!(encoded, "_p~iF~ps|U_ulLnnqC_mqNvxq`@");
        assert_eq!(decode_polyline(&encoded).unwrap(), pts);
    }

    #[test]
    fn polyline_round_trips_to_five_decimals() {
        let pts = [
            (43.414_697_5, -89.724_495),
            (43.4, -89.7),
            (43.400_01, -89.700_01),
        ];
        let back = decode_polyline(&encode_polyline(&pts)).unwrap();
        for (a, b) in pts.iter().zip(&back) {
            // Half a unit in the fifth decimal, plus float noise.
            let tol = 0.5e-5 + 1e-9;
            assert!(
                (a.0 - b.0).abs() <= tol && (a.1 - b.1).abs() <= tol,
                "{a:?} {b:?}"
            );
        }
        assert_eq!(encode_polyline(&[]), "");
        assert_eq!(decode_polyline("").unwrap(), []);
    }

    #[test]
    fn decode_rejects_truncated_input() {
        assert!(decode_polyline("_p~iF~ps|U_").is_none(), "ends mid-value");
        assert!(
            decode_polyline("_p~iF").is_none(),
            "latitude without longitude"
        );
        assert!(
            decode_polyline("_p~iF~ps|U ").is_none(),
            "byte below the range"
        );
    }

    #[test]
    fn projection_distances_match_known_values() {
        let p = LocalProjection::new(43.4, -89.7);
        // One minute of latitude is about 1853 m.
        let north = p.project(43.4 + 1.0 / 60.0, -89.7);
        assert!((dist([0.0, 0.0], north) - 1853.2).abs() < 1.0, "{north:?}");
        // East-west distances shrink by cos(lat).
        let east = p.project(43.4, -89.7 + 1.0 / 60.0);
        assert!((east[0] - 1853.2 * 43.4f64.to_radians().cos()).abs() < 1.0);
    }

    #[test]
    fn projection_round_trips() {
        let p = LocalProjection::new(43.4125, -89.71);
        let (lat, lon) = p.unproject(p.project(43.385, -89.765));
        assert!((lat - 43.385).abs() < 1e-12 && (lon + 89.765).abs() < 1e-12);
    }
}
