//! Mean ascending lunar node from IERS Conventions (2003), Simon et al. (1994).
//!
//! The mean longitude follows ERFA 2.0.1 `faom03`, evaluated in TDB Julian
//! centuries since J2000. IAU 2000B nutation refers it to the true equinox
//! of date; IAU 2006 true obliquity supplies right ascension and declination.
//! The node lies on the ecliptic, so its latitude is zero.
//!
//! The module also derives the true (osculating) node from the Moon's
//! geocentric state and Lilith, the Moon's mean apogee.
//!
//! Source: <https://github.com/liberfa/erfa/blob/v2.0.1/src/faom03.c>.
//! ERFA is derived from SOFA; see the repository `NOTICE` for its notice.

use super::{frame, ApparentPosition};
use crate::error::EphemerisError;
use crate::spk::{Body, Ephemeris};
use crate::time::TdbSeconds;

const SECONDS_PER_CENTURY: f64 = 36_525.0 * 86_400.0;

/// Mean ecliptic longitude, in degrees in [0, 360), using IERS 2003.
#[must_use]
pub fn mean_node_longitude_degrees(t: TdbSeconds) -> f64 {
    let centuries = t.0 / SECONDS_PER_CENTURY;
    let arcseconds = 450_160.398_036
        + centuries
            * (-6_962_890.543_1
                + centuries * (7.4722 + centuries * (0.007_702 - centuries * 0.000_059_39)));
    (arcseconds / 3600.0).rem_euclid(360.0)
}

/// Mean lunar node referred to the true equinox of date.
#[must_use]
pub fn mean_node(t: TdbSeconds) -> ApparentPosition {
    let centuries = t.0 / SECONDS_PER_CENTURY;
    let (dpsi, _) = frame::nut00b(centuries);
    ecliptic_of_date(
        mean_node_longitude_degrees(t) + dpsi.to_degrees(),
        0.0,
        frame::true_obliquity(t),
    )
}

/// Mean inclination of the lunar orbit to the ecliptic (ELP 2000-82B), degrees.
const MOON_MEAN_INCLINATION_DEG: f64 = 5.145_396_4;

/// Mean longitude of the lunar perigee, ELP 2000-82B as given by Meeus,
/// *Astronomical Algorithms* (2nd ed.), eq. 47.7, in degrees in [0, 360).
#[must_use]
pub fn mean_perigee_longitude_degrees(t: TdbSeconds) -> f64 {
    let c = t.0 / SECONDS_PER_CENTURY;
    (83.353_246_5
        + c * (4_069.013_728_7 + c * (-0.010_320_0 + c * (-1.0 / 80_053.0 + c / 18_999_000.0))))
        .rem_euclid(360.0)
}

/// Lilith, the Moon's mean apogee, on the true ecliptic and equinox of date.
///
/// The apogee lies 180° from the mean perigee in the plane of the mean lunar
/// orbit. Its argument from the mean node is rotated through the mean
/// inclination onto the ecliptic, the convention Swiss Ephemeris uses for its
/// mean apogee, so it carries an ecliptic latitude of up to about 5°.
#[must_use]
pub fn mean_lilith(t: TdbSeconds) -> ApparentPosition {
    let node = mean_node_longitude_degrees(t);
    let argument = (mean_perigee_longitude_degrees(t) + 180.0 - node).to_radians();
    let inclination = MOON_MEAN_INCLINATION_DEG.to_radians();
    let (sin_u, cos_u) = argument.sin_cos();
    let longitude = node + (sin_u * inclination.cos()).atan2(cos_u).to_degrees();
    let latitude = (sin_u * inclination.sin()).asin().to_degrees();
    let (dpsi, _) = frame::nut00b(t.0 / SECONDS_PER_CENTURY);
    ecliptic_of_date(
        longitude + dpsi.to_degrees(),
        latitude,
        frame::true_obliquity(t),
    )
}

/// Ecliptic longitude of the ascending node of the osculating orbit with
/// geocentric position `r` and velocity `v`, both on the ecliptic of date.
/// The node lies along `k × h`, where `h = r × v` is the orbit normal.
pub(crate) fn osculating_node_longitude_degrees(r: [f64; 3], v: [f64; 3]) -> Option<f64> {
    let h = [
        r[1] * v[2] - r[2] * v[1],
        r[2] * v[0] - r[0] * v[2],
        r[0] * v[1] - r[1] * v[0],
    ];
    if h[0].hypot(h[1]) < f64::EPSILON * h[2].abs().max(1.0) {
        return None;
    }
    Some(h[0].atan2(-h[1]).to_degrees().rem_euclid(360.0))
}

/// The true lunar node: the ascending node of the Moon's osculating
/// geocentric orbit on the true ecliptic and equinox of date.
///
/// Geometric (not light-time-corrected) Moon positions 60 seconds either side
/// of `t` give the velocity; both are rotated with the frame at `t`.
///
/// # Errors
///
/// Returns SPK lookup errors for the Moon or Earth, and
/// [`EphemerisError::InvalidGeocentricDirection`] for a degenerate orbit.
pub fn true_node(ephemeris: &Ephemeris, t: TdbSeconds) -> Result<ApparentPosition, EphemerisError> {
    const STEP_SECONDS: f64 = 60.0;
    let rotation = frame::bias_precession_nutation(t);
    let obliquity = frame::true_obliquity(t);
    let (sin_eps, cos_eps) = obliquity.sin_cos();
    let ecliptic = |instant: TdbSeconds| -> Result<[f64; 3], EphemerisError> {
        let moon = ephemeris.barycentric_position(Body::Moon, instant)?;
        let earth = ephemeris.barycentric_position(Body::Earth, instant)?;
        let icrf = [moon[0] - earth[0], moon[1] - earth[1], moon[2] - earth[2]];
        let e = std::array::from_fn::<f64, 3, _>(|row| {
            rotation[row][0] * icrf[0] + rotation[row][1] * icrf[1] + rotation[row][2] * icrf[2]
        });
        Ok([
            e[0],
            e[1] * cos_eps + e[2] * sin_eps,
            -e[1] * sin_eps + e[2] * cos_eps,
        ])
    };
    let r = ecliptic(t)?;
    let before = ecliptic(TdbSeconds(t.0 - STEP_SECONDS))?;
    let after = ecliptic(TdbSeconds(t.0 + STEP_SECONDS))?;
    let v = std::array::from_fn(|axis| (after[axis] - before[axis]) / (2.0 * STEP_SECONDS));
    let longitude = osculating_node_longitude_degrees(r, v)
        .ok_or(EphemerisError::InvalidGeocentricDirection)?;
    Ok(ecliptic_of_date(longitude, 0.0, obliquity))
}

/// A point given by ecliptic longitude and latitude of date, in degrees, with
/// its right ascension and declination on the true equator of date.
pub(crate) fn ecliptic_of_date(
    longitude_deg: f64,
    latitude_deg: f64,
    obliquity: f64,
) -> ApparentPosition {
    let longitude_deg = longitude_deg.rem_euclid(360.0);
    let (sin_eps, cos_eps) = obliquity.sin_cos();
    let (sin_lon, cos_lon) = longitude_deg.to_radians().sin_cos();
    let (sin_lat, cos_lat) = latitude_deg.to_radians().sin_cos();
    let x = cos_lat * cos_lon;
    let y = cos_lat * sin_lon * cos_eps - sin_lat * sin_eps;
    let z = cos_lat * sin_lon * sin_eps + sin_lat * cos_eps;
    ApparentPosition {
        ra_deg: y.atan2(x).to_degrees().rem_euclid(360.0),
        dec_deg: z.clamp(-1.0, 1.0).asin().to_degrees(),
        lon_deg: longitude_deg,
        lat_deg: latitude_deg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ERFA 2.0.1 `t_erfa_c.c::t_faom03`: IERS 2003 node at TDB T=0.8.
    #[test]
    fn mean_node_reproduces_the_iers_reference() {
        let actual = mean_node_longitude_degrees(TdbSeconds(0.8 * SECONDS_PER_CENTURY));
        let expected = (-5.973_618_440_951_302_f64).to_degrees().rem_euclid(360.0);
        assert!(
            (actual - expected).abs() < 1e-10,
            "mean node must match the IERS reference within 1e-10 degrees"
        );
    }

    /// The node lies on the ecliptic by definition; the convention reports
    /// latitude exactly zero, and the longitude must be the true-of-date
    /// value: mean longitude plus the IAU 2000B nutation in longitude.
    // Latitude is set to zero by convention, not computed: exact equality is
    // the contract under test.
    #[allow(clippy::float_cmp)]
    #[test]
    fn node_position_applies_nutation_in_longitude() {
        let t = TdbSeconds(-36_524.0 * 86_400.0);
        let position = mean_node(t);
        let (dpsi, _) = frame::nut00b(t.0 / SECONDS_PER_CENTURY);
        let expected_lon = (mean_node_longitude_degrees(t) + dpsi.to_degrees()).rem_euclid(360.0);
        assert!(
            (position.lon_deg - expected_lon).abs() < 1e-12,
            "node longitude must include nutation within 1e-12 degrees"
        );
        assert!(position.lat_deg == 0.0, "node latitude is exactly zero");
    }

    /// Meeus, *Astronomical Algorithms* (2nd ed.), example 47.a, 1992-04-12
    /// 0h TD: L' = 134.290182° and M' = 5.150833°, so the mean perigee
    /// (L' − M') is 129.139349°. Those series are independent of eq. 47.7
    /// and their constant terms differ from it by 0.7″, inside 1e-3°.
    #[test]
    fn mean_perigee_matches_meeus_example_47a() {
        let t = TdbSeconds((2_448_724.5 - 2_451_545.0) * 86_400.0);
        let actual = mean_perigee_longitude_degrees(t);
        assert!(
            (actual - (134.290_182 - 5.150_833)).abs() < 1e-3,
            "mean perigee {actual} must match Meeus 47.a"
        );
    }

    #[test]
    fn lilith_is_the_apogee_projected_from_the_inclined_lunar_orbit() {
        for day in [-20_000.0, -3_000.0, 0.0, 777.0, 9_000.0, 15_000.0] {
            let t = TdbSeconds(day * 86_400.0);
            let lilith = mean_lilith(t);
            let (dpsi, _) = frame::nut00b(t.0 / SECONDS_PER_CENTURY);
            let unprojected = mean_perigee_longitude_degrees(t) + 180.0 + dpsi.to_degrees();
            let shift = (lilith.lon_deg - unprojected + 180.0).rem_euclid(360.0) - 180.0;
            assert!(shift.abs() < 0.12, "projection moves Lilith at most ~7'");
            assert!(lilith.lat_deg.abs() <= MOON_MEAN_INCLINATION_DEG + 1e-12);
            let argument =
                (unprojected - dpsi.to_degrees() - mean_node_longitude_degrees(t)).to_radians();
            assert!(
                (lilith.lat_deg.to_radians().sin()
                    - argument.sin() * MOON_MEAN_INCLINATION_DEG.to_radians().sin())
                .abs()
                    < 1e-12,
                "latitude follows the argument from the node"
            );
        }
    }

    #[test]
    fn osculating_node_reads_the_orbit_normal() {
        let (node, inclination) = (40_f64.to_radians(), 5.0_f64.to_radians());
        let rotate = |p: [f64; 3]| {
            let y = p[1] * inclination.cos();
            let z = p[1] * inclination.sin();
            [
                p[0] * node.cos() - y * node.sin(),
                p[0] * node.sin() + y * node.cos(),
                z,
            ]
        };
        for argument in [0.3_f64, 2.0, 4.0] {
            let r = rotate([argument.cos() * 384_400.0, argument.sin() * 384_400.0, 0.0]);
            let v = rotate([-argument.sin(), argument.cos(), 0.0]);
            let longitude = osculating_node_longitude_degrees(r, v).expect("inclined orbit");
            assert!(
                (longitude - 40.0).abs() < 1e-9,
                "node {longitude} must be 40°"
            );
        }
        assert_eq!(
            osculating_node_longitude_degrees([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            None,
            "an orbit in the ecliptic has no node"
        );
    }

    #[test]
    fn ecliptic_points_convert_to_the_equator_of_date() {
        let obliquity = 23.44_f64.to_radians();
        let pole = ecliptic_of_date(0.0, 90.0, obliquity);
        assert!((pole.dec_deg - (90.0 - 23.44)).abs() < 1e-9);
        assert!((pole.ra_deg - 270.0).abs() < 1e-9);
        let solstice = ecliptic_of_date(90.0, 0.0, obliquity);
        assert!((solstice.dec_deg - 23.44).abs() < 1e-9);
        assert!((solstice.ra_deg - 90.0).abs() < 1e-9);
    }
}
