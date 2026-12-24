//! Tropical angles and house cusps from the local sidereal angle.

use crate::{ChartError, HouseSystem};
use serde::Serialize;

/// Tropical ecliptic longitudes of local angles and optional house cusps.
/// These are chart longitudes, separate from geographic line coordinates.
#[derive(Clone, Serialize)]
pub struct ChartAngles {
    /// Ecliptic longitude rising on the eastern horizon.
    pub ascendant_deg: f64,
    /// Ecliptic longitude on the upper meridian.
    pub midheaven_deg: f64,
    /// Opposite the ascendant.
    pub descendant_deg: f64,
    /// Opposite the midheaven.
    pub imum_coeli_deg: f64,
    /// Twelve ecliptic cusp longitudes in house order, when requested.
    pub house_cusps_deg: Option<[f64; 12]>,
}

/// Intersect the ecliptic plane with the local horizon and meridian.
/// ARMC is local apparent sidereal time in degrees; obliquity is true-of-date.
/// A geographic pole or coincident horizon/ecliptic has no unique rising angle.
pub(crate) fn chart_angles(
    armc_deg: f64,
    latitude_deg: f64,
    obliquity_deg: f64,
    houses: &HouseSystem,
) -> Result<Option<ChartAngles>, ChartError> {
    if !armc_deg.is_finite()
        || !latitude_deg.is_finite()
        || !obliquity_deg.is_finite()
        || !(-90.0..=90.0).contains(&latitude_deg)
        || !(0.0..90.0).contains(&obliquity_deg)
    {
        return Err(ChartError::InvalidGeometry);
    }
    if latitude_deg.abs() >= 90.0 {
        return Ok(None);
    }
    let (sin_theta, cos_theta) = armc_deg.rem_euclid(360.0).to_radians().sin_cos();
    let (sin_phi, cos_phi) = latitude_deg.to_radians().sin_cos();
    let (sin_eps, cos_eps) = obliquity_deg.to_radians().sin_cos();
    // Cross product of the ecliptic normal and zenith, expressed on the ecliptic.
    let mut x = -sin_eps * sin_phi - cos_eps * cos_phi * sin_theta;
    let mut y = cos_phi * cos_theta;
    if x.hypot(y) < 1e-12 {
        return Ok(None);
    }
    // Choose the intersection whose altitude increases with Earth rotation.
    if cos_eps * cos_phi + sin_eps * sin_phi * sin_theta < 0.0 {
        x = -x;
        y = -y;
    }
    let ascendant_deg = y.atan2(x).to_degrees().rem_euclid(360.0);
    let midheaven_deg = sin_theta
        .atan2(cos_theta * cos_eps)
        .to_degrees()
        .rem_euclid(360.0);
    let house_cusps_deg = match houses {
        HouseSystem::None => None,
        HouseSystem::Equal | HouseSystem::WholeSign => {
            let start = if *houses == HouseSystem::WholeSign {
                (ascendant_deg / 30.0).floor() * 30.0
            } else {
                ascendant_deg
            };
            let mut cusps = [0.0; 12];
            for (index, cusp) in cusps.iter_mut().enumerate() {
                let step = u32::try_from(index).map_err(|_| ChartError::InvalidGeometry)?;
                *cusp = (start + f64::from(step) * 30.0).rem_euclid(360.0);
            }
            Some(cusps)
        }
        HouseSystem::Placidus => Some(placidus(
            armc_deg,
            latitude_deg,
            obliquity_deg,
            ascendant_deg,
            midheaven_deg,
        )?),
    };
    Ok(Some(ChartAngles {
        ascendant_deg,
        midheaven_deg,
        descendant_deg: (ascendant_deg + 180.0).rem_euclid(360.0),
        imum_coeli_deg: (midheaven_deg + 180.0).rem_euclid(360.0),
        house_cusps_deg,
    }))
}

/// Placidus cusps: each intermediate cusp is the ecliptic point whose hour
/// angle is a third or two thirds of its own semi-diurnal (houses 11, 12) or
/// semi-nocturnal (houses 2, 3) arc. Solved by fixed-point iteration on right
/// ascension. Inside a polar circle some ecliptic points never rise or set,
/// so Placidus is undefined there and is refused rather than replaced.
fn placidus(
    armc_deg: f64,
    latitude_deg: f64,
    obliquity_deg: f64,
    ascendant_deg: f64,
    midheaven_deg: f64,
) -> Result<[f64; 12], ChartError> {
    const POLAR: ChartError =
        ChartError::UnsupportedSetting("Placidus houses inside a polar circle");
    if latitude_deg.abs() >= 90.0 - obliquity_deg {
        return Err(POLAR);
    }
    let (sin_eps, cos_eps) = obliquity_deg.to_radians().sin_cos();
    let tan_phi = latitude_deg.to_radians().tan();
    // `diurnal` cusps sit above the horizon between MC and ASC; `fraction` is
    // the share of the semi-arc measured from the meridian.
    let cusp = |fraction: f64, diurnal: bool| -> Result<f64, ChartError> {
        let ra_of = |ascensional_difference: f64| {
            if diurnal {
                armc_deg + fraction * (90.0 + ascensional_difference)
            } else {
                armc_deg + 180.0 - fraction * (90.0 - ascensional_difference)
            }
        };
        let mut ra = ra_of(0.0);
        for _ in 0..100 {
            let (sin_ra, cos_ra) = ra.to_radians().sin_cos();
            let longitude = sin_ra.atan2(cos_ra * cos_eps);
            let sin_dec = sin_eps * longitude.sin();
            let product = tan_phi * sin_dec / (1.0 - sin_dec * sin_dec).sqrt();
            if !product.is_finite() || product.abs() >= 1.0 {
                return Err(POLAR);
            }
            let next = ra_of(product.asin().to_degrees());
            if ((next - ra + 180.0).rem_euclid(360.0) - 180.0).abs() < 1e-11 {
                let (sin_ra, cos_ra) = next.to_radians().sin_cos();
                return Ok(sin_ra
                    .atan2(cos_ra * cos_eps)
                    .to_degrees()
                    .rem_euclid(360.0));
            }
            ra = next;
        }
        Err(ChartError::InvalidGeometry)
    };
    let eleventh = cusp(1.0 / 3.0, true)?;
    let twelfth = cusp(2.0 / 3.0, true)?;
    let second = cusp(2.0 / 3.0, false)?;
    let third = cusp(1.0 / 3.0, false)?;
    let opposite = |longitude: f64| (longitude + 180.0).rem_euclid(360.0);
    Ok([
        ascendant_deg,
        second,
        third,
        opposite(midheaven_deg),
        opposite(eleventh),
        opposite(twelfth),
        opposite(ascendant_deg),
        opposite(second),
        opposite(third),
        midheaven_deg,
        eleventh,
        twelfth,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::HouseSystem;
    use serde::Deserialize;

    #[derive(Deserialize)]
    struct Table {
        obliquity_deg: f64,
        rows: Vec<Row>,
    }
    #[derive(Deserialize)]
    struct Row {
        armc_deg: f64,
        latitude_deg: f64,
        house_system: String,
        ascendant_deg: f64,
        midheaven_deg: f64,
        cusps_deg: [f64; 12],
    }
    fn difference(a: f64, b: f64) -> f64 {
        (a - b + 180.0).rem_euclid(360.0) - 180.0
    }

    #[test]
    fn placidus_refuses_a_cusp_it_cannot_settle() {
        let cusps = |armc, latitude, obliquity| placidus(armc, latitude, obliquity, 0.0, 0.0).err();
        // An obliquity that is not a number leaves every ecliptic point undefined.
        let polar = ChartError::UnsupportedSetting("Placidus houses inside a polar circle");
        assert_eq!(
            cusps(10.0, 45.0, f64::NAN).unwrap().to_string(),
            polar.to_string()
        );
        // Just outside the polar circle the second cusp grazes the horizon, and
        // rounding keeps the iteration for some meridians from ever settling.
        let unsettled: Vec<_> = (0..1000_i32)
            .filter_map(|step| {
                let armc = 209.9 + f64::from(step) * 1e-4;
                cusps(armc, 90.0 - 23.4 - 1e-9, 23.4)
            })
            .collect();
        assert!(!unsettled.is_empty());
        assert!(unsettled
            .iter()
            .all(|error| matches!(error, ChartError::InvalidGeometry)));
    }

    #[test]
    fn geometry_matches_independent_swiss_vectors_with_identical_inputs() {
        let table: Table =
            serde_json::from_str(include_str!("../fixtures/swisseph_house_reference.json"))
                .expect("valid independent reference table");
        assert!(
            !table.rows.is_empty(),
            "reference measurements must be present"
        );
        for (index, row) in table.rows.iter().enumerate() {
            let system = match row.house_system.as_str() {
                "equal" => HouseSystem::Equal,
                convention => {
                    assert_eq!(convention, "whole_sign", "unsupported reference convention");
                    HouseSystem::WholeSign
                }
            };
            let computed =
                chart_angles(row.armc_deg, row.latitude_deg, table.obliquity_deg, &system)
                    .expect("valid reference inputs")
                    .expect("nonpolar reference");
            assert!(
                difference(computed.ascendant_deg, row.ascendant_deg).abs() < 1e-8,
                "ascendant differs at reference row {index}"
            );
            assert!(
                difference(computed.midheaven_deg, row.midheaven_deg).abs() < 1e-8,
                "midheaven differs at reference row {index}"
            );
            let cusps = computed.house_cusps_deg.expect("requested house cusps");
            for (actual, expected) in cusps.iter().zip(row.cusps_deg) {
                assert!(
                    difference(*actual, expected).abs() < 1e-8,
                    "house cusp differs at reference row {index}"
                );
            }
        }
    }

    #[test]
    fn polar_locations_do_not_invent_a_rising_angle() {
        for latitude in [-90.0, 90.0] {
            assert!(
                chart_angles(37.0, latitude, 23.439, &HouseSystem::Equal)
                    .expect("finite polar input")
                    .is_none(),
                "a geographic pole has no unique rising angle"
            );
        }
    }

    /// The Placidus definition, checked directly: every intermediate cusp's
    /// hour angle is the stated fraction of its own diurnal or nocturnal
    /// semi-arc, and the cusps run in zodiac order from the ascendant.
    #[test]
    fn placidus_cusps_trisect_their_own_semi_arcs() {
        let obliquity = 23.44_f64;
        let (sin_eps, cos_eps) = obliquity.to_radians().sin_cos();
        for latitude in [-55.0_f64, -33.9, 0.0, 19.43, 40.7, 51.5, 60.0] {
            for armc in [0.0_f64, 47.0, 133.0, 181.5, 269.0, 333.3] {
                let angles = chart_angles(armc, latitude, obliquity, &HouseSystem::Placidus)
                    .expect("supported latitude")
                    .expect("nonpolar");
                let cusps = angles.house_cusps_deg.expect("placidus cusps");
                for (house, fraction, diurnal) in [
                    (11, 1.0 / 3.0, true),
                    (12, 2.0 / 3.0, true),
                    (2, 2.0 / 3.0, false),
                    (3, 1.0 / 3.0, false),
                ] {
                    let longitude = cusps[house - 1].to_radians();
                    let ra = (longitude.sin() * cos_eps)
                        .atan2(longitude.cos())
                        .to_degrees();
                    let dec = (sin_eps * longitude.sin()).asin();
                    let ad = (latitude.to_radians().tan() * dec.tan())
                        .asin()
                        .to_degrees();
                    let hour_angle_east = difference(ra, armc);
                    let expected = if diurnal {
                        fraction * (90.0 + ad)
                    } else {
                        180.0 - fraction * (90.0 - ad)
                    };
                    assert!(
                        difference(hour_angle_east, expected).abs() < 1e-8,
                        "house {house} at latitude {latitude}, ARMC {armc}"
                    );
                }
                for pair in 0..12 {
                    let step = (cusps[(pair + 1) % 12] - cusps[pair]).rem_euclid(360.0);
                    assert!(step > 0.0 && step < 180.0, "cusps run in zodiac order");
                }
                assert!(difference(cusps[0], angles.ascendant_deg).abs() < 1e-12);
                assert!(difference(cusps[9], angles.midheaven_deg).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn placidus_at_the_equator_divides_right_ascension_evenly() {
        let obliquity = 23.44_f64;
        let cusps = chart_angles(100.0, 0.0, obliquity, &HouseSystem::Placidus)
            .expect("equator")
            .expect("nonpolar")
            .house_cusps_deg
            .expect("cusps");
        let ra = 130_f64.to_radians();
        let expected = ra
            .sin()
            .atan2(ra.cos() * obliquity.to_radians().cos())
            .to_degrees()
            .rem_euclid(360.0);
        assert!(difference(cusps[10], expected).abs() < 1e-9);
    }

    #[test]
    fn placidus_is_refused_inside_the_polar_circles() {
        for latitude in [66.6, -70.0, 89.0] {
            assert!(matches!(
                chart_angles(10.0, latitude, 23.44, &HouseSystem::Placidus),
                Err(ChartError::UnsupportedSetting(_))
            ));
        }
        assert!(chart_angles(10.0, 66.6, 23.44, &HouseSystem::Equal).is_ok());
    }

    #[test]
    fn unusable_inputs_and_a_horizon_on_the_ecliptic_give_no_angles() {
        for (armc, latitude, obliquity) in [
            (f64::NAN, 10.0, 23.44),
            (0.0, 90.1, 23.44),
            (0.0, 10.0, 90.0),
        ] {
            assert!(matches!(
                chart_angles(armc, latitude, obliquity, &HouseSystem::Equal),
                Err(ChartError::InvalidGeometry)
            ));
        }
        let obliquity = 23.44;
        let coincident = chart_angles(270.0, 90.0 - obliquity, obliquity, &HouseSystem::Equal);
        assert!(coincident.is_ok_and(|angles| angles.is_none()));
    }
}
