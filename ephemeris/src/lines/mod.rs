//! Astrocartography line generation: the pure geometry layer.
//!
//! [`lines_for`] turns one civil instant into the full set of astrocartography
//! lines — for every rendered body, the MC and IC meridians (where the body
//! culminates and anti-culminates) and the ASC and DSC horizon curves (where
//! the body rises and sets). Points are WGS84 geodetic longitude/latitude in
//! degrees, the native vocabulary of both `GeoJSON` (`MapLibre`) and the SVG
//! fallback's projection helpers, so the output stays renderer-agnostic.
//!
//! The astronomy underneath:
//!
//! * **MC/IC** — the body culminates where local sidereal time equals its
//!   right ascension of date, so the MC meridian is λ = RA − GAST and the IC
//!   meridian sits 180° away. Straight meridians in longitude.
//! * **ASC/DSC** — the set of points where the body's altitude is exactly
//!   zero, the "horizon locus": a great circle through every longitude once,
//!   solved per longitude λ from the hour angle H = GAST + λ − RA and the
//!   declination δ: sin φ · sin δ + cos φ · cos δ · cos H = 0, so
//!   tan φ = −cos H / tan δ. The culmination meridian cuts it into the
//!   western ASC and eastern DSC semicircles, each spanning 180° of
//!   longitude between the two meridians. Sampled adaptively (finer where
//!   the curve is steep) and split at the antimeridian; an exactly
//!   equatorial body degenerates to two meridians.
//!
//! Nothing here touches the webapp, I/O, or persistence: the module consumes
//! an [`LoadedEphemeris`] and a civil instant and returns values.

pub mod deltat;
pub mod geojson;
pub mod horizon;
pub mod sidereal;
pub mod vertical;

use crate::apparent::{apparent_geocentric, mean_node};
use crate::loader::LoadedEphemeris;
use crate::spk::Body;
use crate::time::utc_to_tdb;
use hifitime::Epoch;

/// A geodetic point: WGS84 longitude and latitude in degrees.
///
/// Longitude is east-positive; latitude north-positive. Tuple fields keep
/// the `GeoJSON` serialization direct (`[lon, lat]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point(pub f64, pub f64);

/// The celestial bodies the /world page renders lines for, in stable order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineBody {
    /// The Sun.
    Sun,
    /// The Moon.
    Moon,
    /// Mercury.
    Mercury,
    /// Venus.
    Venus,
    /// Mars.
    Mars,
    /// Jupiter.
    Jupiter,
    /// Saturn.
    Saturn,
    /// Uranus.
    Uranus,
    /// Neptune.
    Neptune,
    /// Pluto.
    Pluto,
    /// 2060 Chiron.
    Chiron,
    /// The Moon's mean ascending node (North Node), IERS 2003 longitude
    /// referred to the true equinox of date.
    MeanNode,
    /// The Moon's osculating ascending node (true North Node) on the
    /// ecliptic of date. Chart-only; never drawn as a line.
    TrueNode,
    /// The mean descending node (South Node), opposite [`LineBody::MeanNode`].
    MeanSouthNode,
    /// The true descending node, opposite [`LineBody::TrueNode`].
    TrueSouthNode,
    /// Lilith: the Moon's mean apogee, projected onto the ecliptic of date.
    MeanLilith,
}

impl LineBody {
    /// The SPK body to look up, or `None` for the mean node, which is lunar
    /// orbital geometry rather than an ephemeris body.
    #[must_use]
    pub fn spk_body(self) -> Option<Body> {
        match self {
            LineBody::Sun => Some(Body::Sun),
            LineBody::Moon => Some(Body::Moon),
            LineBody::Mercury => Some(Body::Mercury),
            LineBody::Venus => Some(Body::Venus),
            LineBody::Mars => Some(Body::Mars),
            LineBody::Jupiter => Some(Body::Jupiter),
            LineBody::Saturn => Some(Body::Saturn),
            LineBody::Uranus => Some(Body::Uranus),
            LineBody::Neptune => Some(Body::Neptune),
            LineBody::Pluto => Some(Body::Pluto),
            LineBody::Chiron => Some(Body::Chiron),
            LineBody::MeanNode
            | LineBody::TrueNode
            | LineBody::MeanSouthNode
            | LineBody::TrueSouthNode
            | LineBody::MeanLilith => None,
        }
    }

    /// The stable lowercase name used in `GeoJSON` properties and fixtures.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            LineBody::Sun => "sun",
            LineBody::Moon => "moon",
            LineBody::Mercury => "mercury",
            LineBody::Venus => "venus",
            LineBody::Mars => "mars",
            LineBody::Jupiter => "jupiter",
            LineBody::Saturn => "saturn",
            LineBody::Uranus => "uranus",
            LineBody::Neptune => "neptune",
            LineBody::Pluto => "pluto",
            LineBody::Chiron => "chiron",
            LineBody::MeanNode => "mean_node",
            LineBody::TrueNode => "true_node",
            LineBody::MeanSouthNode => "mean_south_node",
            LineBody::TrueSouthNode => "true_south_node",
            LineBody::MeanLilith => "mean_lilith",
        }
    }
}

/// Every rendered body in stable generation order: ephemeris bodies first,
/// then the geometry-only mean node.
pub const LINE_BODIES: [LineBody; 12] = [
    LineBody::Sun,
    LineBody::Moon,
    LineBody::Mercury,
    LineBody::Venus,
    LineBody::Mars,
    LineBody::Jupiter,
    LineBody::Saturn,
    LineBody::Uranus,
    LineBody::Neptune,
    LineBody::Pluto,
    LineBody::Chiron,
    LineBody::MeanNode,
];

/// Every body an Astrology Chart may request, in stable order: the line
/// bodies, then the chart-only lunar points.
pub const CHART_BODIES: [LineBody; 16] = [
    LineBody::Sun,
    LineBody::Moon,
    LineBody::Mercury,
    LineBody::Venus,
    LineBody::Mars,
    LineBody::Jupiter,
    LineBody::Saturn,
    LineBody::Uranus,
    LineBody::Neptune,
    LineBody::Pluto,
    LineBody::Chiron,
    LineBody::MeanNode,
    LineBody::TrueNode,
    LineBody::MeanSouthNode,
    LineBody::TrueSouthNode,
    LineBody::MeanLilith,
];

/// The four astrocartography angles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Angle {
    /// Midheaven: where the body culminates (hour angle 0°).
    Mc,
    /// Imum coeli: where the body anti-culminates (hour angle 180°).
    Ic,
    /// Ascendant: where the body rises (altitude zero, crossing upward).
    Asc,
    /// Descendant: where the body sets (altitude zero, crossing downward).
    Dsc,
}

impl Angle {
    /// The stable lowercase name used in `GeoJSON` properties and fixtures.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Angle::Mc => "mc",
            Angle::Ic => "ic",
            Angle::Asc => "asc",
            Angle::Dsc => "dsc",
        }
    }
}

/// One rendered line: which body and angle, and the polyline that draws it.
///
/// `points` is one or more polylines' worth of vertices after pole clipping
/// and antimeridian splitting (see [`AngularLine::segments`]).
#[derive(Clone, Debug, PartialEq)]
pub struct AngularLine {
    /// The celestial body the line belongs to.
    pub body: LineBody,
    /// The angle the line expresses.
    pub angle: Angle,
    /// The polyline vertices, WGS84 longitude/latitude in degrees. For
    /// lines that cross the antimeridian this holds the segments joined in
    /// order; [`AngularLine::segments`] recovers the drawing pieces.
    pub points: Vec<Point>,
}

impl AngularLine {
    /// The line split into drawable polylines: curves that cross the
    /// antimeridian become one segment per side, everything else is a
    /// single segment.
    #[must_use]
    pub fn segments(&self) -> Vec<Vec<Point>> {
        split_antimeridian(&self.points)
    }
}

/// Computes every astrocartography line for `utc` from the loaded ephemeris.
///
/// # Errors
///
/// Returns SPK lookup failures from the apparent-position layer (kernel
/// coverage, light-time non-convergence); the node and all geometry are
/// infallible.
pub fn lines_for(
    loaded: &LoadedEphemeris,
    utc: Epoch,
) -> Result<Vec<AngularLine>, crate::EphemerisError> {
    lines_at(loaded, utc, sidereal::gast_degrees(utc))
}

/// Lines for a resolved chart instant, preserving historical UT1 and physical TT/TDB.
///
/// Returns the same source-coverage and apparent-position errors as [`lines_for`].
pub fn lines_for_instant(
    loaded: &LoadedEphemeris,
    instant: crate::ChartInstant,
) -> Result<Vec<AngularLine>, crate::EphemerisError> {
    lines_at(loaded, instant.epoch(), sidereal::gast_degrees_for(instant))
}

fn lines_at(
    loaded: &LoadedEphemeris,
    epoch: Epoch,
    gast: f64,
) -> Result<Vec<AngularLine>, crate::EphemerisError> {
    let t = utc_to_tdb(epoch);

    // Four lines per body: two culmination meridians and two horizon-curve
    // semicircles.
    let mut lines = Vec::with_capacity(LINE_BODIES.len() * 4);
    for body in LINE_BODIES {
        let position = match body.spk_body() {
            Some(spk_body) => apparent_geocentric(&loaded.ephemeris, spk_body, t)?,
            None => mean_node(t),
        };

        let (mc, ic) = vertical::mc_ic_longitudes(position.ra_deg, gast);
        lines.push(vertical::vertical_line(body, Angle::Mc, mc));
        lines.push(vertical::vertical_line(body, Angle::Ic, ic));

        let (asc, dsc) = horizon::asc_dsc_curves(body, position.dec_deg, mc);
        lines.push(asc);
        lines.push(dsc);
    }
    Ok(lines)
}

/// Splits a polyline at the antimeridian so no segment jumps between ±180°.
///
/// Returns drawable polylines with at least two vertices, without a wrap seam. A
/// crossing is detected where consecutive vertices' wrapped longitudes jump
/// by more than 180° — the signature of stepping over the ±180° seam.
#[must_use]
pub fn split_antimeridian(points: &[Point]) -> Vec<Vec<Point>> {
    let Some(&first) = points.first() else {
        return Vec::new();
    };
    let mut segments = Vec::new();
    let mut previous = Point(wrap_longitude(first.0), first.1);
    let mut current = vec![previous];
    for &point in &points[1..] {
        let point = Point(wrap_longitude(point.0), point.1);
        if (point.0 - previous.0).abs() > 180.0 {
            let edge = if previous.0 > 0.0 { 180.0 } else { -180.0 };
            let latitude = if previous.0 <= -180.0 {
                previous.1
            } else if point.0 <= -180.0 {
                point.1
            } else {
                antimeridian_latitude(previous, point)
            };
            let endpoint = Point(edge, latitude);
            if current.last() != Some(&endpoint) {
                current.push(endpoint);
            }
            if current.len() >= 2 {
                segments.push(std::mem::take(&mut current));
            }
            current = vec![Point(-edge, latitude)];
        }
        if current.last() != Some(&point) {
            current.push(point);
        }
        previous = point;
    }
    if current.len() >= 2 {
        segments.push(current);
    }
    segments
}

/// Intersect the two vertices' great-circle plane with the antimeridian.
/// Spherical interpolation keeps the inserted vertices on the horizon locus.
fn antimeridian_latitude(start: Point, end: Point) -> f64 {
    let vector = |point: Point| {
        let (sin_lon, cos_lon) = point.0.to_radians().sin_cos();
        let (sin_lat, cos_lat) = point.1.to_radians().sin_cos();
        [cos_lat * cos_lon, cos_lat * sin_lon, sin_lat]
    };
    let a = vector(start);
    let b = vector(end);
    let normal_x = a[1] * b[2] - a[2] * b[1];
    let normal_z = a[0] * b[1] - a[1] * b[0];
    (normal_x / normal_z).atan().to_degrees()
}

/// Wraps a longitude into \[−180, 180).
#[must_use]
pub fn wrap_longitude(lon: f64) -> f64 {
    let mut lon = lon.rem_euclid(360.0);
    if lon >= 180.0 {
        lon -= 360.0;
    }
    lon
}

#[cfg(test)]
mod seam_tests {
    use super::*;

    #[test]
    fn exact_seam_vertices_do_not_leave_short_members() {
        for points in [
            vec![],
            vec![Point(0.0, 0.0)],
            vec![Point(179.0, 10.0), Point(180.0, 10.0)],
            vec![Point(180.0, 10.0), Point(179.0, 10.0)],
            vec![Point(-179.0, 10.0), Point(-180.0, 10.0)],
            vec![Point(-180.0, 10.0), Point(-179.0, 10.0)],
        ] {
            for member in split_antimeridian(&points) {
                assert!(
                    member.len() >= 2,
                    "no singleton segments at an exact seam vertex"
                );
                assert!(
                    member
                        .windows(2)
                        .all(|pair| (pair[0].0 - pair[1].0).abs() <= 180.0),
                    "no member jumps across the map"
                );
            }
        }
    }
}

#[cfg(test)]
mod synthetic_kernel_tests {
    use super::*;
    use crate::spk::test_support::synthetic_type2;
    use crate::{
        BirthTimeReference, BirthTimeScale, ChartInstant, Ephemeris, EphemerisError,
        EphemerisManifest, TdbSeconds,
    };

    const RADIUS: f64 = 6_000_000_000.0;

    /// Every line body sits still on its own axis offset; the Moon alone
    /// moves, on an inclined path, so its osculating node is defined.
    fn loaded(moon_moves: bool) -> LoadedEphemeris {
        let mut bodies = vec![Body::Earth];
        bodies.extend(LINE_BODIES.iter().filter_map(|body| body.spk_body()));
        let files = bodies
            .iter()
            .enumerate()
            .map(|(index, body)| {
                let offset = 150_000_000.0 + f64::from(u32::try_from(index).unwrap()) * 1_000_000.0;
                let (x, y, z) = match body {
                    Body::Earth => ([0.0, 0.0], [0.0, 0.0], [0.0, 0.0]),
                    Body::Moon if moon_moves => {
                        ([384_400.0, 0.0], [0.0, 1.0 * RADIUS], [0.0, 0.1 * RADIUS])
                    }
                    Body::Moon => ([384_400.0, 0.0], [0.0, 0.0], [0.0, 0.0]),
                    _ => ([offset, 0.0], [0.0, 0.0], [0.0, 0.0]),
                };
                synthetic_type2(
                    body.naif_id(),
                    0,
                    -RADIUS,
                    2.0 * RADIUS,
                    &[(0.0, RADIUS, &x, &y, &z)],
                )
            })
            .collect();
        LoadedEphemeris {
            ephemeris: Ephemeris::new(files),
            manifest: EphemerisManifest {
                version: crate::MANIFEST_VERSION,
                time_scale_model: "synthetic".to_owned(),
                reference_frame: "synthetic".to_owned(),
                files: Vec::new(),
            },
        }
    }

    fn assert_four_lines_per_body(lines: &[AngularLine]) {
        assert_eq!(lines.len(), LINE_BODIES.len() * 4);
        for (body, group) in LINE_BODIES.iter().zip(lines.chunks(4)) {
            assert!(group.iter().all(|line| line.body == *body));
            let angles: Vec<Angle> = group.iter().map(|line| line.angle).collect();
            assert_eq!(angles, [Angle::Mc, Angle::Ic, Angle::Asc, Angle::Dsc]);
            assert!(group.iter().all(|line| !line.points.is_empty()));
        }
    }

    #[test]
    fn every_line_body_draws_two_meridians_and_two_horizon_curves() {
        let loaded = loaded(false);
        let utc = Epoch::from_gregorian_utc_at_noon(2000, 1, 1);
        assert_four_lines_per_body(&lines_for(&loaded, utc).unwrap());
        let instant = ChartInstant::from_reference(BirthTimeReference {
            calendar: chrono::NaiveDate::from_ymd_opt(1950, 6, 1)
                .and_then(|date| date.and_hms_opt(0, 0, 0))
                .unwrap(),
            scale: BirthTimeScale::Ut1,
        })
        .unwrap();
        assert_four_lines_per_body(&lines_for_instant(&loaded, instant).unwrap());
    }

    #[test]
    fn a_missing_body_kernel_fails_the_whole_set() {
        let empty = LoadedEphemeris {
            ephemeris: Ephemeris::new(Vec::new()),
            manifest: loaded(false).manifest,
        };
        assert!(lines_for(&empty, Epoch::from_gregorian_utc_at_noon(2000, 1, 1)).is_err());
    }

    #[test]
    fn the_true_node_needs_a_moving_moon() {
        let t = TdbSeconds(0.0);
        let node = crate::true_node(&loaded(true).ephemeris, t).unwrap();
        assert!((0.0..360.0).contains(&node.lon_deg), "{}", node.lon_deg);
        assert!(node.lat_deg.abs() < 1e-9);
        assert!(matches!(
            crate::true_node(&loaded(false).ephemeris, t),
            Err(EphemerisError::InvalidGeocentricDirection)
        ));
        assert!(crate::true_node(&Ephemeris::new(Vec::new()), t).is_err());
    }
}
