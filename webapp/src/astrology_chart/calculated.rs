//! Provider-derived chart rendering and calculation provenance.

use super::{AstrologyChart, BodyPosition};
use crate::ephemeris_labels::{body_symbol, line_body_named};
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum ClockPrecision {
    Exact,
    Approximate,
    Unknown,
}

/// Provider-derived rendering values and complete calculation provenance.
/// Personal calculation values deliberately have no debug formatting.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct CalculatedChart {
    positions: Vec<BodyPosition>,
    house_cusps: Option<[f64; 12]>,
    precision: ClockPrecision,
    metadata: serde_json::Value,
}

impl CalculatedChart {
    /// Adapt the provider's actual output without recomputing astronomy or retaining the request.
    pub fn from_response(
        response: &ephemeris::AstrologyChartResponse,
    ) -> Result<Self, ephemeris::ChartError> {
        #[derive(Serialize)]
        struct Metadata<'a> {
            provenance: &'a ephemeris::ChartProvenance,
            settings: &'a ephemeris::ChartSettings,
            body_states: &'a [ephemeris::BodyPosition],
        }
        response.request.resolve()?;
        let precision = match response.time.original() {
            ephemeris::BirthTime::Exact(_) => ClockPrecision::Exact,
            ephemeris::BirthTime::Approximate { .. } => ClockPrecision::Approximate,
            ephemeris::BirthTime::Unknown { .. } => ClockPrecision::Unknown,
        };
        let positions = if precision == ClockPrecision::Unknown {
            Vec::new()
        } else {
            response
                .positions
                .as_ref()
                .ok_or(ephemeris::ChartError::CalculationFailed)?
                .iter()
                .map(display_position)
                .collect::<Result<Vec<_>, _>>()?
        };
        let house_cusps = if precision == ClockPrecision::Exact {
            response
                .angles
                .as_ref()
                .and_then(|angles| angles.house_cusps_deg)
        } else {
            None
        };
        if house_cusps.is_some_and(|cusps| cusps.iter().any(|cusp| !cusp.is_finite())) {
            return Err(ephemeris::ChartError::InvalidGeometry);
        }
        let metadata = serde_json::to_value(Metadata {
            provenance: &response.provenance,
            settings: &response.request.settings,
            body_states: if precision == ClockPrecision::Unknown {
                &[]
            } else {
                response.positions.as_deref().unwrap_or(&[])
            },
        })
        .map_err(|_| ephemeris::ChartError::SerializationFailed)?;
        Ok(Self {
            positions,
            house_cusps,
            precision,
            metadata,
        })
    }

    /// Calculation identity/settings for application-side provenance; never a basemap payload.
    #[must_use]
    pub fn metadata(&self) -> &serde_json::Value {
        &self.metadata
    }

    fn detail(&self, pointer: &str) -> String {
        self.metadata
            .pointer(pointer)
            .and_then(serde_json::Value::as_str)
            .unwrap_or("Unavailable")
            .to_owned()
    }
}

fn display_position(
    position: &ephemeris::BodyPosition,
) -> Result<BodyPosition, ephemeris::ChartError> {
    let finite_angles_and_rates = [
        position.longitude_deg,
        position.latitude_deg,
        position.right_ascension_deg,
        position.declination_deg,
        position.longitude_speed_deg_per_day,
        position.latitude_speed_deg_per_day,
    ]
    .into_iter()
    .all(f64::is_finite);
    if !finite_angles_and_rates
        || !position.distance_km.is_none_or(f64::is_finite)
        || !position
            .distance_speed_km_per_day
            .is_none_or(f64::is_finite)
    {
        return Err(ephemeris::ChartError::InvalidGeometry);
    }
    let body = line_body_named(position.body).ok_or(ephemeris::ChartError::InvalidBodySelection)?;
    if body.spk_body().map(ephemeris::Body::naif_id) != position.source_id {
        return Err(ephemeris::ChartError::InvalidBodySelection);
    }
    let name = crate::ephemeris_labels::chart_body_label(body);
    Ok(BodyPosition {
        name: name.to_owned(),
        glyph: body_symbol(body).to_owned(),
        longitude: position.longitude_deg,
        longitude_speed_deg_per_day: Some(position.longitude_speed_deg_per_day),
    })
}

/// Render calculated positions with their precision policy and source identity.
#[component]
pub fn CalculatedAstrologyChart(chart: CalculatedChart) -> Element {
    let details = [
        ("Algorithm", chart.detail("/provenance/algorithm")),
        ("Version", chart.detail("/provenance/version")),
        (
            "Kernel frame",
            chart.detail("/provenance/manifest/reference_frame"),
        ),
        (
            "Output frame",
            match chart.detail("/settings/frame").as_str() {
                "true_of_date" => "True equator and ecliptic of date".to_owned(),
                "icrf_j2000" => "ICRF / J2000".to_owned(),
                _ => "Unavailable".to_owned(),
            },
        ),
        ("House convention", chart.detail("/settings/houses")),
        ("Lunar node", chart.detail("/settings/north_node")),
        (
            "Universal calendar",
            chart.detail("/provenance/time_scales/reference/calendar"),
        ),
        (
            "Time scale",
            chart.detail("/provenance/time_scales/reference/scale"),
        ),
    ];
    rsx! {
        section { class: "calculated-astrology-chart", "aria-label": "Calculated astrology chart",
            match chart.precision {
                ClockPrecision::Unknown => rsx! { p { role: "status", "Birth time is unknown. No positions, angles or houses are calculated." } },
                ClockPrecision::Approximate => rsx! { p { role: "status", "Approximate birth time: positions are nominal; angles and houses are unavailable." } },
                ClockPrecision::Exact => rsx! { p { "Calculated from the supplied clock and the recorded ephemeris settings." } },
            }
            if chart.precision != ClockPrecision::Unknown {
                AstrologyChart { positions: chart.positions, house_cusps: chart.house_cusps }
            }
            details {
                summary { "Calculation details" }
                dl {
                    for (label, value) in details {
                        dt { "{label}" }
                        dd { "{value}" }
                    }
                }
            }
        }
    }
}

/// The fixed public reference generated by `webapp/examples/chart_specimen.rs`.
/// No request-time ephemeris load or personal input is involved.
#[must_use]
pub fn specimen_chart() -> CalculatedChart {
    serde_json::from_str(include_str!("../assets/chart-specimen.json"))
        .expect("invariant: the compiled-in reference chart parses")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ephemeris::{AstrologyChartRequest, AstrologyChartResponse, BirthTime, LocalBirthTime};

    fn response(approximate: bool, unknown: bool) -> AstrologyChartResponse {
        let local = LocalBirthTime {
            local: "2000-01-01T12:00:00"
                .parse()
                .expect("synthetic civil clock"),
            zone: "UTC".parse().expect("reference zone"),
            offset_seconds: None,
        };
        let birth_time = if unknown {
            BirthTime::Unknown {
                date: local.local.date(),
                zone: local.zone,
            }
        } else if approximate {
            BirthTime::Approximate {
                local,
                uncertainty_seconds: std::num::NonZeroU32::new(900).expect("positive uncertainty"),
            }
        } else {
            BirthTime::Exact(local)
        };
        let mut request = AstrologyChartRequest::new(birth_time, 0.0, 0.0);
        request.bodies = vec![ephemeris::lines::LineBody::Mercury];
        request.settings.houses = ephemeris::HouseSystem::Equal;
        let time = request.resolve().expect("valid synthetic request");
        let instant = time.instant().expect("reference clock converts");
        let provenance = ephemeris::ChartProvenance {
            algorithm: "synthetic-provider-adapter-test",
            version: "test",
            manifest: ephemeris::EphemerisManifest {
                version: ephemeris::MANIFEST_VERSION,
                time_scale_model: "synthetic clock".to_owned(),
                reference_frame: "synthetic frame".to_owned(),
                files: Vec::new(),
            },
            tzdb_version: time.tzdb_version(),
            delta_t_model: "synthetic",
            delta_t_sources: &[],
            sidereal_model: "synthetic",
            node_model: "mean",
            time_scales: instant.map(ephemeris::ChartInstant::time_scales),
        };
        AstrologyChartResponse {
            request,
            time,
            instant,
            positions: (!unknown).then(|| {
                vec![ephemeris::BodyPosition {
                    body: "mercury",
                    source_id: Some(199),
                    longitude_deg: 73.125,
                    latitude_deg: 0.5,
                    right_ascension_deg: 72.0,
                    declination_deg: 20.0,
                    distance_km: Some(100_000_000.0),
                    longitude_speed_deg_per_day: -0.25,
                    latitude_speed_deg_per_day: 0.0,
                    distance_speed_km_per_day: Some(1.0),
                }]
            }),
            // Even a malformed caller must not enable precise houses for uncertain clocks.
            angles: Some(ephemeris::ChartAngles {
                ascendant_deg: 7.25,
                midheaven_deg: 97.25,
                descendant_deg: 187.25,
                imum_coeli_deg: 277.25,
                house_cusps_deg: Some(std::array::from_fn(|index| {
                    7.25 + f64::from(u32::try_from(index).expect("twelve houses")) * 30.0
                })),
            }),
            provenance,
        }
    }

    fn render(response: &AstrologyChartResponse) -> String {
        let chart = CalculatedChart::from_response(response).expect("provider result adapts");
        let mut dom = VirtualDom::new_with_props(
            CalculatedAstrologyChart,
            CalculatedAstrologyChartProps { chart },
        );
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn calculated_wheel_uses_provider_positions_motion_houses_and_provenance() {
        let html = render(&response(false, false));
        assert!(
            html.contains("73.1° longitude"),
            "the rendered wheel must consume the supplied provider result"
        );
        assert!(html.contains("Retrograde") && html.contains("House cusp longitudes"));
        assert!(
            html.contains("synthetic-provider-adapter-test") && html.contains("synthetic frame")
        );
        assert!(
            !html.contains("Illustrative design"),
            "a computed result must carry its own calculation state"
        );
    }

    #[test]
    fn adapter_metadata_keeps_stable_body_ids_and_full_states() {
        let chart = CalculatedChart::from_response(&response(false, false))
            .expect("synthetic adapter input");
        let state = &chart.metadata()["body_states"][0];
        assert_eq!(state["body"], "mercury");
        assert_eq!(state["source_id"], 199);
        assert_eq!(state["right_ascension_deg"], 72.0);
    }

    #[test]
    fn adapter_refuses_non_finite_equatorial_metadata() {
        let mut input = response(false, false);
        input.positions.as_mut().expect("known positions")[0].declination_deg = f64::NAN;
        let refused = CalculatedChart::from_response(&input).err().unwrap();
        assert!(
            matches!(refused, ephemeris::ChartError::InvalidGeometry),
            "non-finite provider data must not become null metadata in a calculated result"
        );
    }

    #[test]
    fn adapter_refuses_a_mislabeled_source_identity() {
        let mut input = response(false, false);
        input.positions.as_mut().expect("known positions")[0].source_id = Some(499);
        let refused = CalculatedChart::from_response(&input).err().unwrap();
        assert!(
            matches!(refused, ephemeris::ChartError::InvalidBodySelection),
            "a display label must not conceal a different source body"
        );
    }

    #[test]
    fn fixed_reference_preserves_the_public_core_inventory_and_source_pins() {
        let chart = specimen_chart();
        let states = chart.metadata()["body_states"]
            .as_array()
            .expect("full reference states");
        assert_eq!(states.len(), 11);
        assert!(
            states.iter().all(|state| state["body"] != "chiron"),
            "the fixed public reference excludes minor-body output"
        );
        let files = chart.metadata()["provenance"]["manifest"]["files"]
            .as_array()
            .expect("verified sources");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["name"], "de440.bsp");
        assert_eq!(
            chart.metadata()["reference"]["instant_utc"],
            crate::astrocartography::SPECIMEN_INSTANT
        );
    }

    /// One kernel that places every body at rest on its own bearing.
    struct SyntheticKernel(Vec<u8>);

    impl ephemeris::EphemerisStore for SyntheticKernel {
        fn read(&self, _name: &str) -> Result<Vec<u8>, ephemeris::EphemerisError> {
            Ok(self.0.clone())
        }
    }

    impl SyntheticKernel {
        /// A DAF/SPK file: its file record, a summary and a name record, then one type 2 segment of 12 words a body.
        fn new() -> Self {
            const RECORD: usize = 1024;
            const REACH: f64 = 6_000_000_000.0;
            let bodies = [399, 10, 301, 199, 299, 4, 5, 6, 7, 8, 9];
            let mut bytes = vec![0; 3 * RECORD];
            let mut put =
                |at: usize, value: &[u8]| bytes[at..at + value.len()].copy_from_slice(value);
            put(0, b"DAF/SPK ");
            for (at, value) in [(8, 2_i32), (12, 6), (76, 2), (80, 2)] {
                put(at, &value.to_le_bytes());
            }
            put(88, b"LTL-IEEE");
            put(RECORD + 16, &11_f64.to_le_bytes());
            let mut words = Vec::new();
            for (summary, (body, bearing)) in (RECORD + 24..)
                .step_by(40)
                .zip(bodies.into_iter().zip(0_i32..))
            {
                put(summary, &(-REACH).to_le_bytes());
                put(summary + 8, &REACH.to_le_bytes());
                let first = 385 + bearing * 12;
                for (at, value) in
                    (summary + 16..)
                        .step_by(4)
                        .zip([body, 0, 1, 2, first, first + 11])
                {
                    put(at, &value.to_le_bytes());
                }
                let distance = 150_000_000.0 * f64::from(bearing.min(1));
                let (y, x) = (f64::from(bearing) * 0.5).sin_cos();
                // The record's midpoint, radius, and position, then the segment's start, record length, and sizes.
                words.extend([0.0, REACH, x * distance, 0.0, y * distance, 0.0, 0.0, 0.0]);
                words.extend([-REACH, 2.0 * REACH, 8.0, 1.0]);
            }
            bytes.extend(words.into_iter().flat_map(f64::to_le_bytes));
            bytes.resize(bytes.len().next_multiple_of(RECORD), 0);
            Self(bytes)
        }
    }

    /// The store the environment names, or the stand-in without that setting. A named store never falls back.
    fn reference_store(
        named: Option<std::ffi::OsString>,
        stand_in: SyntheticKernel,
    ) -> Box<dyn ephemeris::EphemerisStore> {
        match named {
            Some(root) => Box::new(ephemeris::FilesystemStore::new(root)),
            None => Box::new(stand_in),
        }
    }

    #[test]
    fn a_named_kernel_store_never_falls_back() {
        let named = reference_store(Some("/nonexistent/kernels".into()), SyntheticKernel::new());
        assert!(named.read("de440.bsp").is_err());
    }

    /// With `NAVIGATOR_EPHEMERIS_DIR` set, the pinned kernel recomputes the published reference exactly. Without it, a
    /// synthetic kernel runs the same calculation, and the comparison names what a different source changes.
    #[test]
    fn fixed_reference_recomputes_from_the_exact_provider_sources() {
        use sha2::{Digest as _, Sha256};
        use std::fmt::Write as _;
        let named = std::env::var_os(ephemeris::DATA_DIR_ENV);
        let pinned = named.is_some();
        eprintln!(
            "reference kernel: {}",
            ["synthetic", "pinned"][usize::from(pinned)]
        );
        let mut manifest: ephemeris::EphemerisManifest =
            serde_json::from_str(include_str!("../../../ephemeris/manifest.json"))
                .expect("source manifest");
        manifest.files.retain(|file| file.name == "de440.bsp");
        let stand_in = SyntheticKernel::new();
        for file in manifest.files.iter_mut().filter(|_| !pinned) {
            file.bytes = stand_in.0.len() as u64;
            file.sha256.clear();
            for byte in Sha256::digest(&stand_in.0) {
                write!(file.sha256, "{byte:02x}").unwrap();
            }
        }
        let provider = ephemeris::AstrologyChartProvider::load(
            &*reference_store(named, stand_in),
            &manifest,
            std::num::NonZeroUsize::new(1).expect("positive cache capacity"),
        )
        .expect("exact pins verify");
        let mut input = response(false, false).request;
        input.bodies = ephemeris::lines::LINE_BODIES
            .into_iter()
            .filter(|body| *body != ephemeris::lines::LineBody::Chiron)
            .collect();
        let computed = provider
            .calculate(&input)
            .expect("fixed reference calculates");
        let computed =
            CalculatedChart::from_response(&computed).expect("validated rendering model");
        let mut expected = vec!["manifest", "positions", "rates"];
        expected.retain(|_| !pinned);
        assert_eq!(differences(&computed, &specimen_chart()), expected);
    }

    fn differences(actual: &CalculatedChart, reference: &CalculatedChart) -> Vec<&'static str> {
        let close = |first: f64, second: f64, tolerance: f64| (first - second).abs() < tolerance;
        let same_provenance = |key: &str| {
            actual.metadata()["provenance"][key] == reference.metadata()["provenance"][key]
        };
        let mut pairs = actual.positions.iter().zip(&reference.positions);
        [
            ("manifest", same_provenance("manifest")),
            ("algorithm", same_provenance("algorithm")),
            (
                "bodies",
                actual
                    .positions
                    .iter()
                    .map(|position| &position.name)
                    .eq(reference.positions.iter().map(|position| &position.name)),
            ),
            (
                "positions",
                pairs
                    .clone()
                    .all(|(first, second)| close(first.longitude, second.longitude, 1e-8)),
            ),
            (
                "rates",
                pairs.all(|(first, second)| {
                    first
                        .longitude_speed_deg_per_day
                        .zip(second.longitude_speed_deg_per_day)
                        .is_some_and(|(first, second)| close(first, second, 1e-7))
                }),
            ),
            (
                "houses",
                actual
                    .house_cusps
                    .zip(reference.house_cusps)
                    .is_some_and(|(first, second)| {
                        first
                            .into_iter()
                            .zip(second)
                            .all(|(first, second)| close(first, second, 1e-8))
                    }),
            ),
        ]
        .into_iter()
        .filter_map(|(name, same)| (!same).then_some(name))
        .collect()
    }

    #[test]
    fn a_recomputed_reference_must_agree_on_sources_positions_rates_and_houses() {
        let reference = specimen_chart();
        assert_eq!(differences(&reference, &reference), [""; 0]);

        let mut drifted = specimen_chart();
        drifted.positions[0].longitude += 1e-6;
        drifted.positions[0].longitude_speed_deg_per_day = None;
        drifted.house_cusps = None;
        assert_eq!(
            differences(&drifted, &reference),
            ["positions", "rates", "houses"]
        );

        let other = CalculatedChart::from_response(&response(false, false)).expect("other chart");
        assert!(differences(&other, &reference).starts_with(&["manifest", "algorithm", "bodies"]));
    }

    #[test]
    fn display_distinguishes_apparent_output_from_the_raw_kernel_frame() {
        let html = render(&response(false, false));
        assert!(html.contains("Kernel frame") && html.contains("synthetic frame"));
        assert!(
            html.contains("Output frame") && html.contains("True equator and ecliptic of date"),
            "the raw SPK frame must not be presented as the apparent chart's frame"
        );
    }

    #[test]
    fn adapter_refuses_settings_that_would_mislabel_the_display() {
        let mut input = response(false, false);
        input.request.settings.zodiac = ephemeris::Zodiac::Sidereal {
            ayanamsa: ephemeris::Ayanamsa::Lahiri,
        };
        let refused = CalculatedChart::from_response(&input).err().unwrap();
        assert!(
            matches!(refused, ephemeris::ChartError::UnsupportedSetting(_)),
            "unsupported settings must not acquire a tropical chart label"
        );
    }

    #[test]
    fn unknown_clock_does_not_fabricate_positions_or_geometry() {
        let html = render(&response(false, true));
        assert!(html.contains("Birth time is unknown"));
        assert!(!html.contains("<svg") && !html.contains("House cusp longitudes"));
    }

    #[test]
    fn approximate_clock_keeps_nominal_positions_and_suppresses_houses() {
        let html = render(&response(true, false));
        assert!(html.contains("Approximate birth time") && html.contains("73.1° longitude"));
        assert!(
            !html.contains("House cusp longitudes"),
            "uncertain clocks cannot acquire precise houses through the display adapter"
        );
    }

    /// One meridian line reaches the projected map once per requested world, under its own body and source.
    #[test]
    fn projected_chart_lines_keep_their_body_source_and_angle() {
        use crate::astrocartography::mercator::project_lines;
        let mut exact = response(false, false);
        exact.provenance.manifest.files = vec![ephemeris::EphemerisFile {
            upstream_version: "synthetic".into(),
            retrieved_at: chrono::DateTime::UNIX_EPOCH,
            name: "synthetic.bsp".into(),
            sha256: "0".repeat(64),
            bytes: 1,
            source: "synthetic".into(),
            coverage_start: "1900-01-01".into(),
            coverage_end: "2100-01-01".into(),
        }];
        let geometry = ephemeris::AstrocartographyGeometry::from_response(&exact)
            .expect("the synthetic response is well formed")
            .expect("an exact clock has angles");
        let projected = project_lines(geometry.lines(), &[0, 1]).expect("finite geometry projects");
        let named = |angle: &str| {
            let lines = projected.iter().filter(|line| line.angle == angle);
            lines
                .map(|line| (line.body, line.source_id, line.world_copy))
                .collect::<Vec<_>>()
        };
        for angle in ["mc", "ic"] {
            assert_eq!(
                named(angle),
                [("mercury", Some(199), 0), ("mercury", Some(199), 1)]
            );
        }
    }

    #[test]
    fn adapter_refuses_non_finite_house_cusps() {
        let mut response = response(false, false);
        let angles = response.angles.as_mut().expect("the fixture has angles");
        angles.house_cusps_deg.as_mut().expect("twelve cusps")[3] = f64::NAN;
        assert!(CalculatedChart::from_response(&response).is_err());
    }
}
