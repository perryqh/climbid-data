//! Walking-time models: how long a stretch of ground takes on foot.

use serde::Deserialize;

/// Slopes beyond ±100% are DEM artifacts (a sample straddling a cliff edge),
/// not walkable grades; clamp so one bad sample can't add an hour.
const MAX_SLOPE: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeedModel {
    /// Tobler's hiking function: 6 km/h peak at a 5% descent, slowing
    /// exponentially with grade either way. Direction-aware.
    #[default]
    Tobler,
    /// Naismith's rule: 5 km/h on the flat plus one hour per 600 m of
    /// ascent; descents cost nothing extra.
    Naismith,
}

impl SpeedModel {
    /// Seconds to walk `dist_m` horizontally while climbing `dz_m` (negative
    /// for descent), on a trail.
    #[must_use]
    pub fn seconds(self, dist_m: f64, dz_m: f64) -> f64 {
        if dist_m <= 0.0 {
            return 0.0;
        }
        match self {
            SpeedModel::Tobler => {
                let slope = (dz_m / dist_m).clamp(-MAX_SLOPE, MAX_SLOPE);
                let kmh = 6.0 * (-3.5 * (slope + 0.05).abs()).exp();
                dist_m / (kmh / 3.6)
            }
            SpeedModel::Naismith => {
                let climb = dz_m.clamp(0.0, dist_m * MAX_SLOPE);
                dist_m / (5.0 / 3.6) + climb / 600.0 * 3600.0
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kmh(model: SpeedModel, slope: f64) -> f64 {
        1000.0 / model.seconds(1000.0, 1000.0 * slope) * 3.6
    }

    #[test]
    fn tobler_reference_speeds() {
        let t = SpeedModel::Tobler;
        assert!((kmh(t, 0.0) - 5.036).abs() < 0.01, "flat {}", kmh(t, 0.0));
        assert!((kmh(t, -0.05) - 6.0).abs() < 1e-9, "peak at -5%");
        // About 3 km/h at a 10% climb.
        assert!((kmh(t, 0.1) - 3.548).abs() < 0.01);
    }

    #[test]
    fn tobler_is_direction_aware() {
        let t = SpeedModel::Tobler;
        let up = t.seconds(100.0, 10.0);
        let down = t.seconds(100.0, -10.0);
        assert!(up > down, "climbing should be slower: {up} vs {down}");
    }

    #[test]
    fn naismith_adds_an_hour_per_600m_climb() {
        let n = SpeedModel::Naismith;
        assert!((n.seconds(5000.0, 0.0) - 3600.0).abs() < 1e-9);
        assert!((n.seconds(5000.0, 600.0) - 7200.0).abs() < 1e-9);
        assert!((n.seconds(5000.0, -600.0) - 3600.0).abs() < 1e-9);
    }

    #[test]
    fn absurd_slopes_are_clamped() {
        for model in [SpeedModel::Tobler, SpeedModel::Naismith] {
            assert_eq!(model.seconds(10.0, 500.0), model.seconds(10.0, 10.0));
        }
        assert_eq!(
            SpeedModel::Tobler.seconds(10.0, -500.0),
            SpeedModel::Tobler.seconds(10.0, -10.0)
        );
    }

    #[test]
    fn zero_distance_is_free() {
        assert_eq!(SpeedModel::Tobler.seconds(0.0, 5.0), 0.0);
        assert_eq!(SpeedModel::Naismith.seconds(0.0, 5.0), 0.0);
    }
}
