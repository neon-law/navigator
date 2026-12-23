//! Offline SVG astrocartography map: calculated lines, no JavaScript.
//!
//! [`AstrocartographyMap`] renders the Natural Earth 1:110m land silhouette
//! with any number of preprojected [`MapOverlay`]s. [`overlays`] adapts the
//! ephemeris crate's line-engine output — one [`AngularLine`] per body and
//! angle, carrying WGS84 longitude/latitude polylines — into those overlays.
//! The map stays purely presentational: every astronomy calculation happens
//! in the ephemeris engine, and this crate imports only the engine's geometry
//! types.
//!
//! The design specimen ([`AstrocartographyDesign`]) draws a real chart: the
//! line engine's output for a fixed specimen instant, embedded as a
//! provenance-stamped JSON fixture ([`specimen_lines`]) so the page renders
//! offline with no JavaScript and no kernel dependency at request time. The
//! fixture's provenance and regeneration path live in its metadata fields;
//! the kernel-gated test in `webapp/tests/specimen_fixture.rs` re-casts the
//! same instant through the engine and compares.

pub mod mercator;

use crate::ephemeris_labels::{body_display_name, body_symbol, line_body_named};
use std::sync::LazyLock;

use dioxus::prelude::*;
use ephemeris::lines::{Angle, AngularLine, LineBody, Point, LINE_BODIES};
use serde::{Deserialize, Serialize};

const WIDTH: f64 = 960.0;
const HEIGHT: f64 = 480.0;
// Natural Earth v5.1.2, 1:110m land. Public-domain coordinates projected to 960×480.
// Source: https://github.com/nvkelso/natural-earth-vector/blob/v5.1.2/geojson/ne_110m_land.geojson
// License: https://www.naturalearthdata.com/about/terms-of-use/
const LAND_PATH: &str = include_str!("assets/natural-earth-110m-land.path");

/// The specimen chart's civil instant, ISO-8601 UTC: noon on 2000-01-01, the
/// probe instant the ephemeris fixtures already anchor.
pub const SPECIMEN_INSTANT: &str = "2000-01-01T12:00:00Z";

// ---------------------------------------------------------------------------
// The MapLibre island
//
// A progressive enhancement over the SVG fallback above: the server renders
// the same specimen chart as an inline GeoJSON payload, and a first-party
// boot script (`/public/js/astrocartography-island.js`) mounts the vendored
// MapLibre GL JS bundle on the island div to draw it interactively. With
// JavaScript unavailable the payload is inert data and the SVG map below
// remains the whole experience — nothing on this page computes or sends
// birth data, and the only cross-origin request the island makes is the
// raster tile fetch at [`TILE_ORIGIN`].
// ---------------------------------------------------------------------------

/// The vendored `MapLibre` GL JS entry module (BSD-3-Clause, pinned in
/// `server/public/VENDOR.toml`). The 6.x dist is ESM: the bundle spawns
/// `maplibre-gl-worker.mjs` as a same-origin module worker resolved relative
/// to this URL, which the site's `script-src 'self'` policy admits without a
/// blob-worker exception.
pub(crate) const MAPLIBRE_MODULE_HREF: &str = "/public/vendor/maplibre/maplibre-gl.mjs";

/// The vendored `MapLibre` stylesheet (control chrome and attribution).
const MAPLIBRE_STYLESHEET_HREF: &str = "/public/vendor/maplibre/maplibre-gl.css";

/// The Vesta map style: parchment ground, OSM-derived raster tiles.
const VESTA_STYLE_HREF: &str = "/public/vendor/maplibre/vesta-style.json";

/// The first-party boot script that reads [`ISLAND_DATA_ID`] and mounts the
/// map. Loaded with `defer` so the SSR markup it enhances is complete.
pub const ISLAND_SCRIPT_HREF: &str = "/public/js/astrocartography-island.js";

/// The OSM raster tile origin the island's basemap loads tiles from. The only
/// external origin any part of the astrocartography surface touches; the
/// route CSP widens `img-src` and `connect-src` to exactly this origin when
/// the island renders. Tile requests carry zoom/x/y coordinates only —
/// never birth data, which the island never receives.
pub const TILE_ORIGIN: &str = "https://tile.openstreetmap.org";

/// The mount element's class; the island payload script's id is [`ISLAND_DATA_ID`].
pub const ISLAND_CLASS: &str = "astro-map-island";

/// The DOM id of the island's inline `GeoJSON` payload.
pub const ISLAND_DATA_ID: &str = "astro-map-island-data";

/// The embedded specimen chart: the line engine's real output at
/// [`SPECIMEN_INSTANT`], snapshotted with provenance metadata.
const SPECIMEN_JSON: &str = include_str!("assets/world-specimen-lines.json");

/// Project a validated longitude/latitude pair onto an equirectangular map.
/// Both antimeridian edges remain distinct so paths can be split at the seam.
pub(crate) fn project(longitude: f64, latitude: f64) -> Option<(f64, f64)> {
    if !longitude.is_finite()
        || !latitude.is_finite()
        || !(-180.0..=180.0).contains(&longitude)
        || !(-90.0..=90.0).contains(&latitude)
    {
        return None;
    }
    Some((
        (longitude + 180.0) / 360.0 * WIDTH,
        (90.0 - latitude) / 180.0 * HEIGHT,
    ))
}

/// Wrap a longitude into [−180, 180], preserving the positive seam endpoint. The engine's polylines run continuously
/// through the seam (e.g. a horizon curve may carry 190° rather than −170°);
/// mirroring the engine's `GeoJSON` per-point wrapping keeps every vertex on the
/// map while the engine's split segments prevent tears.
fn wrap_longitude(longitude: f64) -> f64 {
    if (0.0..=180.0).contains(&longitude) {
        return longitude;
    }
    let wrapped = longitude.rem_euclid(360.0);
    if wrapped >= 180.0 {
        wrapped - 360.0
    } else {
        wrapped
    }
}

/// Start a new SVG subpath at invalid points or a crossing of the map seam.
pub(crate) fn curve_path(points: &[(f64, f64)]) -> String {
    use std::fmt::Write;
    let mut path = String::new();
    let mut previous: Option<f64> = None;
    for &(longitude, latitude) in points {
        let longitude = wrap_longitude(longitude);
        let Some((x, y)) = project(longitude, latitude) else {
            previous = None;
            continue;
        };
        let connected = previous.is_some_and(|last| (longitude - last).abs() <= 180.0);
        let command = if connected { 'L' } else { 'M' };
        let _ = write!(path, "{command}{x:.2},{y:.2} ");
        previous = Some(longitude);
    }
    path
}

/// The theme style for a line: one of the specimen's four styles per angle,
/// so culmination meridians read solid and horizon curves read dashed on the
/// fallback map. Body identity belongs to the surrounding page's controls.
fn style_index(angle: Angle) -> usize {
    match angle {
        Angle::Mc => 0,
        Angle::Ic => 1,
        Angle::Asc => 2,
        Angle::Dsc => 3,
    }
}

/// Convert line-engine output into map overlays: one overlay per line, each
/// path joining the line's antimeridian-split polylines (which the engine's
/// [`AngularLine::segments`] already cut at ±180°).
#[must_use]
pub fn overlays(lines: &[AngularLine]) -> Vec<MapOverlay> {
    lines.iter().map(overlay).collect()
}

fn overlay(line: &AngularLine) -> MapOverlay {
    let mut path = String::new();
    for segment in line.segments() {
        let points: Vec<(f64, f64)> = segment.iter().map(|point| (point.0, point.1)).collect();
        path.push_str(&curve_path(&points));
    }
    MapOverlay {
        path,
        style_index: style_index(line.angle),
        selected: false,
    }
}

/// The fixture's provenance metadata: who generated the snapshot, for which
/// instant, and against which binding verification gate.
#[derive(Deserialize)]
struct SpecimenChart {
    generator: String,
    instant: String,
    swisseph_gate: String,
    rows: Vec<SpecimenRow>,
}

/// One line of the snapshot: a body, an angle, and the WGS84 polyline.
#[derive(Deserialize)]
struct SpecimenRow {
    body: String,
    angle: String,
    points: Vec<[f64; 2]>,
}

fn angle_named(name: &str) -> Option<Angle> {
    match name {
        "mc" => Some(Angle::Mc),
        "ic" => Some(Angle::Ic),
        "asc" => Some(Angle::Asc),
        "dsc" => Some(Angle::Dsc),
        _ => None,
    }
}

impl SpecimenRow {
    fn to_line(&self) -> Result<AngularLine, String> {
        let body = line_body_named(&self.body)
            .ok_or_else(|| format!("unknown line body {:?}", self.body))?;
        let angle =
            angle_named(&self.angle).ok_or_else(|| format!("unknown angle {:?}", self.angle))?;
        Ok(AngularLine {
            body,
            angle,
            points: self.points.iter().map(|p| Point(p[0], p[1])).collect(),
        })
    }
}

impl SpecimenChart {
    fn lines(&self) -> Result<Vec<AngularLine>, String> {
        self.rows.iter().map(SpecimenRow::to_line).collect()
    }
}

fn parse_specimen(json: &str) -> Result<SpecimenChart, String> {
    let chart: SpecimenChart = serde_json::from_str(json).map_err(|error| error.to_string())?;
    if chart.instant != SPECIMEN_INSTANT {
        return Err(format!(
            "fixture was generated for {} but this build expects {}",
            chart.instant, SPECIMEN_INSTANT
        ));
    }
    Ok(chart)
}

/// The fixture's provenance metadata: who generated the snapshot and against
/// which binding verification gate. Surfaced in the page's transparency copy.
static SPECIMEN_PROVENANCE: LazyLock<Result<(String, String), String>> = LazyLock::new(|| {
    parse_specimen(SPECIMEN_JSON)
        .map(|chart| (chart.generator, chart.swisseph_gate))
        .map_err(|error| format!("embedded specimen fixture is malformed: {error}"))
});

/// The embedded specimen chart as line-engine geometry: 48 calculated lines
/// (twelve bodies × four angles) at [`SPECIMEN_INSTANT`]. The fixture carries
/// the generator, instant, and Swiss Ephemeris gate in its metadata; the
/// kernel-gated test in `webapp/tests/specimen_fixture.rs` re-casts the same
/// instant through the engine and compares row by row.
///
/// # Errors
///
/// A malformed embedded fixture surfaces as a message the specimen renders
/// instead of a chart; the fixture ships with the crate, so this only fires
/// if the asset and its parser drift apart.
pub fn specimen_lines() -> Result<Vec<AngularLine>, String> {
    parse_specimen(SPECIMEN_JSON).and_then(|chart| chart.lines())
}

static SPECIMEN: LazyLock<Result<Vec<AngularLine>, String>> = LazyLock::new(specimen_lines);

// --- the island's GeoJSON payload ---
//
// The webapp owns this serializer rather than calling
// `ephemeris::lines::geojson::feature_collection_json`: that export binds its
// provenance block to a *verified kernel load* (file digests, time-scale and
// frame models from the manifest), and the specimen page deliberately performs
// no kernel load at request time. The fixture's own attestation (generator,
// instant, Swiss Ephemeris gate) is the provenance the webapp can honestly
// state, so the geometry serialization lives here beside it. The
// `island_geojson_matches_the_engine_export` test below pins the geometry to
// the engine's export byte for byte, so the two cannot drift.

/// The island payload's provenance block: the fixture's own attestation.
#[derive(Serialize)]
struct IslandProvenance<'a> {
    source: &'a str,
    instant: &'a str,
    swisseph_gate: &'a str,
}

#[derive(Serialize)]
struct IslandFeature {
    #[serde(rename = "type")]
    kind: &'static str,
    properties: IslandProperties,
    geometry: IslandGeometry,
}

#[derive(Serialize)]
struct IslandProperties {
    body: &'static str,
    angle: &'static str,
}

#[derive(Serialize)]
struct IslandGeometry {
    #[serde(rename = "type")]
    kind: &'static str,
    /// Antimeridian-split members, `[longitude, latitude]` pairs with the
    /// longitude wrapped into [−180, 180) — the same per-point convention as
    /// the engine's export.
    coordinates: Vec<Vec<[f64; 2]>>,
}

#[derive(Serialize)]
struct IslandCollection<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    provenance: &'a IslandProvenance<'a>,
    features: Vec<IslandFeature>,
}

/// Serialize line-engine output as the island's `FeatureCollection` geometry.
///
/// # Errors
///
/// A non-finite coordinate (a NaN would serialize as `null` and corrupt the
/// geometry silently) or a payload that fails to re-parse.
fn island_geojson(lines: &[AngularLine], provenance: &IslandProvenance) -> Result<String, String> {
    let mut features = Vec::with_capacity(lines.len());
    for line in lines {
        for point in &line.points {
            if !point.0.is_finite() || !point.1.is_finite() {
                return Err(format!("non-finite coordinate ({}, {})", point.0, point.1));
            }
        }
        let mut coordinates = Vec::new();
        for segment in line.segments() {
            let mut member = Vec::with_capacity(segment.len());
            for point in segment {
                member.push([wrap_longitude(point.0), point.1]);
            }
            coordinates.push(member);
        }
        features.push(IslandFeature {
            kind: "Feature",
            properties: IslandProperties {
                body: line.body.name(),
                angle: line.angle.name(),
            },
            geometry: IslandGeometry {
                kind: "MultiLineString",
                coordinates,
            },
        });
    }
    serde_json::to_string(&IslandCollection {
        kind: "FeatureCollection",
        provenance,
        features,
    })
    .map_err(|error| format!("island GeoJSON serialization failed: {error}"))
}

/// One person's line set on the island: an id for layer naming, a label for
/// controls, and the person's own `GeoJSON` source. The /world page will carry
/// up to five (the visitor plus four others); the specimen page carries one.
#[derive(Serialize)]
struct IslandPersonPayload<'a> {
    id: &'a str,
    label: &'a str,
    geojson: serde_json::Value,
}

#[derive(Serialize)]
struct IslandPayload<'a> {
    persons: Vec<IslandPersonPayload<'a>>,
}

/// The specimen page's island payload: one person (the calculated specimen)
/// whose `GeoJSON` source is the line engine's output, serialized once and
/// cached for the life of the process.
static ISLAND_PAYLOAD: LazyLock<Result<String, String>> = LazyLock::new(|| {
    let lines = specimen_lines()?;
    let (generator, gate) = SPECIMEN_PROVENANCE
        .as_ref()
        .map_err(std::clone::Clone::clone)?;
    let provenance = IslandProvenance {
        source: generator,
        instant: SPECIMEN_INSTANT,
        swisseph_gate: gate,
    };
    let geojson = island_geojson(&lines, &provenance)?;
    let payload = IslandPayload {
        persons: vec![IslandPersonPayload {
            id: "specimen",
            label: "Specimen chart",
            geojson: serde_json::from_str(&geojson)
                .map_err(|error| format!("island GeoJSON failed to re-parse: {error}"))?,
        }],
    };
    serde_json::to_string(&payload).map_err(|error| format!("island payload failed: {error}"))
});

/// One preprojected overlay for the reusable map. Coordinates use a 960×480 view box.
/// Callers supply paths computed from their own data; the map performs no astrology calculation.
#[derive(Clone, PartialEq)]
pub struct MapOverlay {
    /// SVG path in equirectangular map coordinates; split crossings at ±180°.
    pub path: String,
    /// Theme line style index (the specimen supplies styles zero through three).
    pub style_index: usize,
    /// Emphasize the overlay selected by the surrounding controls.
    pub selected: bool,
}

/// Offline world map renderer, independent of the specimen and its controls.
#[component]
pub fn AstrocartographyMap(overlays: Vec<MapOverlay>) -> Element {
    rsx! {
                svg { view_box: "-48 -28 1056 540", role: "img", "aria-label": "World map with planetary line overlays.",
                    title { "Astrocartography world map" }
                    desc { "Longitude runs from 180 degrees west to 180 degrees east; latitude runs from 90 degrees north to 90 degrees south. Public-domain Natural Earth land silhouettes provide geographic context." }
                    rect { x: "0", y: "0", width: "960", height: "480", class: "astro-map-background" }
                    path { d: LAND_PATH, class: "astro-map-land", fill_rule: "evenodd" }
                    for longitude in (-180..=180).step_by(30) {
                        line { x1: "{(f64::from(longitude) + 180.0) / 360.0 * WIDTH}", x2: "{(f64::from(longitude) + 180.0) / 360.0 * WIDTH}", y1: "0", y2: "480", class: "astro-map-grid" }
                        text { x: "{(f64::from(longitude) + 180.0) / 360.0 * WIDTH}", y: "504", text_anchor: "middle", class: "astro-map-coordinate", "{longitude}°" }
                    }
                    for latitude in (-90..=90).step_by(30) {
                        line { x1: "0", x2: "960", y1: "{(90.0 - f64::from(latitude)) / 180.0 * HEIGHT}", y2: "{(90.0 - f64::from(latitude)) / 180.0 * HEIGHT}", class: "astro-map-grid" }
                        text { x: "-8", y: "{(90.0 - f64::from(latitude)) / 180.0 * HEIGHT + 5.0}", text_anchor: "end", class: "astro-map-coordinate", "{latitude}°" }
                    }
                    for overlay in overlays {
                        path { d: overlay.path, fill: "none", class: "astro-map-line astro-map-line-{overlay.style_index}", stroke_width: if overlay.selected { "4" } else { "2" } }
                    }
                    text { x: "480", y: "-10", text_anchor: "middle", class: "astro-map-coordinate", "NORTH · +90°" }
                }
    }
}

fn body_index(body: LineBody) -> usize {
    LINE_BODIES
        .iter()
        .position(|candidate| *candidate == body)
        .unwrap_or(0)
}

/// A short reflection prompt per body, in the specimen's register. The four
/// prompts from the earlier synthetic specimen carry over unchanged; the rest
/// stay deliberately restrained.
fn body_reflection(body: LineBody) -> &'static str {
    match body {
        LineBody::Sun => {
            "Visibility and purpose. What would you like your life’s work to carry forward?"
        }
        LineBody::Moon => {
            "Roots and care. What traditions would you like the next generation to inherit?"
        }
        LineBody::Mercury => "Curiosity and conversation. Where do the questions you enjoy live?",
        LineBody::Venus => {
            "Connection and belonging. Which places and relationships feel like home?"
        }
        LineBody::Mars => "Energy and initiative. What would you like the courage to begin?",
        LineBody::Jupiter => {
            "Growth and generosity. Where do you imagine sharing what you have learned?"
        }
        LineBody::Saturn => {
            "Patience and structure. What foundations are you willing to build slowly?"
        }
        LineBody::Uranus => {
            "Independence and invention. Where does a fresh perspective welcome you?"
        }
        LineBody::Neptune => "Imagination and rest. Which places let your mind wander and recover?",
        LineBody::Pluto => "Change and depth. What transformation are you ready to honor?",
        LineBody::Chiron => {
            "Mentoring and mending. What have you learned that could guide someone else?"
        }
        LineBody::MeanNode
        | LineBody::TrueNode
        | LineBody::MeanSouthNode
        | LineBody::TrueSouthNode
        | LineBody::MeanLilith => {
            "Direction and connection. Which encounters pull your story onward?"
        }
    }
}

/// A self-contained design specimen: one real calculated chart, embedded.
/// The specimen lines use fixed inputs; the interactive basemap downloads tiles.
#[component]
pub fn AstrocartographyDesign(#[props(default)] aster_asset_href: String) -> Element {
    let Ok(lines) = &*SPECIMEN else {
        return rsx! {
            section { id: "astrocartography", class: "astro-map-design", role: "alert",
                p { "The calculated specimen chart could not be read. The embedded fixture and its parser have drifted apart; regenerate the fixture from the line engine." }
            }
        };
    };
    let mut visible = use_signal(|| [true; LINE_BODIES.len()]);
    let mut selected = use_signal(|| 0_usize);
    let body = LINE_BODIES[selected()];
    let chart_overlays: Vec<MapOverlay> = overlays(lines)
        .into_iter()
        .zip(lines.iter())
        .filter(|(overlay, line)| {
            let _ = overlay;
            visible()[body_index(line.body)]
        })
        .map(|(map_overlay, _)| map_overlay)
        .collect();
    rsx! {
        section { id: "astrocartography", class: "astro-map-design", "aria-label": "Astrocartography design specimen",
            header {
                p { class: "astro-eyebrow", "Places / Relationships / Legacy" }
                h2 { "A world of connection" }
                p { "Explore the places that invite reflection on belonging, purpose, and the people who carry your story forward." }
            }
            p { class: "astro-demo-notice", role: "note",
                strong { "Calculated specimen chart. " }
                "These specimen lines were calculated for {SPECIMEN_INSTANT}. The static map and lines are included in the page. The interactive map downloads tiles from OpenStreetMap without sending birth details."
                if let Ok((generator, gate)) = &*SPECIMEN_PROVENANCE {
                    span { class: "astro-map-provenance", " Snapshot: {generator}, verified against Swiss Ephemeris to within {gate}." }
                }
            }
            fieldset { class: "astro-map-layers",
                legend { "Visible planetary lines" }
                for (index, item) in LINE_BODIES.iter().enumerate() {
                    label {
                        input { class: "nav-checkbox", r#type: "checkbox", name: "astro-map-body", value: "{item.name()}", checked: visible()[index],
                            onchange: move |_| { visible.with_mut(|layers| layers[index] = !layers[index]); }
                        }
                        "{body_symbol(*item)} {body_display_name(*item)}"
                    }
                }
            }
            div { class: "astro-map-frame",
                AstrocartographyMap { overlays: chart_overlays }
            }
            AstrocartographyMapIsland { aster_asset_href }
            div { class: "astro-map-selection", role: "group", "aria-label": "Read about a planetary line",
                for (index, item) in LINE_BODIES.iter().enumerate() {
                    button { class: "nav-btn", r#type: "button", "aria-pressed": selected() == index,
                        onclick: move |_| selected.set(index),
                        "{body_symbol(*item)} {body_display_name(*item)}"
                    }
                }
            }
            div { class: "astro-map-detail", "aria-live": "polite",
                h3 { "{body_symbol(body)} {body_display_name(body)}" }
                p { "{body_reflection(body)}" }
                p { "Each body carries four calculated lines: MC and IC culmination meridians, and the ASC and DSC horizon curves. Line style follows the angle, so meridians read solid and horizon curves read dashed." }
                p { if visible()[selected()] { "This body’s lines are visible on the map." } else { "This body’s lines are hidden. Enable its checkbox to show them." } }
            }
            p { class: "astro-map-attribution", a { href: "https://www.naturalearthdata.com/about/terms-of-use/", "Made with Natural Earth · public domain" } " · " a { href: "https://github.com/nvkelso/natural-earth-vector/blob/v5.1.2/geojson/ne_110m_land.geojson", "110m land v5.1.2" } }
            details {
                summary { "Read the map" }
                p { "MC: Midheaven. IC: lower meridian. ASC: Ascendant. DSC: Descendant. These angles mark where a celestial body is on an angle for a particular moment — here, the calculated chart cast for {SPECIMEN_INSTANT}." }
                SpecimenCoordinateTable { body }
                p { "Coordinates use signed degrees: negative longitude is west, positive longitude is east; positive latitude is north, negative latitude is south. Lines crossing the 180th meridian are split there rather than drawn across the world." }
                p { "These reflection prompts do not determine your legal wishes or recommend relocation." }
            }
        }
    }
}

/// Readable coordinates from the same geometry as the reference map.
#[component]
fn SpecimenCoordinateTable(body: LineBody) -> Element {
    let Ok(lines) = &*SPECIMEN else {
        return rsx! {};
    };
    rsx! {
        table {
            caption { "{body_display_name(body)} reference line coordinates" }
            thead {
                tr {
                    th { scope: "col", "Angle" }
                    th { scope: "col", "Sample longitude" }
                    th { scope: "col", "Sample latitude" }
                }
            }
            tbody {
                for line in lines.iter().filter(|line| line.body == body) {
                    if let Some(Point(longitude, latitude)) = line.points.get(line.points.len() / 2) {
                        tr {
                            th { scope: "row", "{line.angle.name().to_uppercase()}" }
                            td { "{wrap_longitude(*longitude):.2}°" }
                            td { "{latitude:.2}°" }
                        }
                    }
                }
            }
        }
    }
}

/// The interactive `MapLibre` island: an empty mount the first-party boot script
/// (`/public/js/astrocartography-island.js`) populates from the inline
/// [`ISLAND_DATA_ID`] payload and the vendored `MapLibre` bundle.
///
/// Progressive enhancement in both directions: the mount ships empty (CSS
/// `:empty` hides it entirely without JavaScript, so the SVG map below is the
/// whole experience), and it renders a visible failure notice without ever
/// touching the frame if the map cannot start. Only after a successful boot
/// does the script flag the mount `data-live`, which the stylesheet reads to
/// retire the static frame — the "Read the map" text alternative below stays.
#[component]
fn AstrocartographyMapIsland(aster_asset_href: String) -> Element {
    let Ok(payload) = &*ISLAND_PAYLOAD else {
        return rsx! {
            p { class: "astro-demo-notice", role: "alert",
                "The interactive map payload could not be built from the embedded fixture. The static map remains the full experience."
            }
        };
    };
    rsx! {
        div {
            id: ISLAND_CLASS,
            class: ISLAND_CLASS,
            "data-module-src": MAPLIBRE_MODULE_HREF,
            "data-style-href": VESTA_STYLE_HREF,
            role: "application",
            "aria-label": "Interactive astrocartography map: pan and zoom a world map with the specimen's calculated planetary lines. The checkboxes above toggle each body's lines, and the map carries the same angles and styles as the static map.",
            tabindex: "0"
        }
        if !aster_asset_href.is_empty() {
            template { id: "astro-map-aster",
                crate::components::aster::AsterArtwork {
                    src: aster_asset_href,
                    pose: crate::components::aster::AsterPose::Illustrate,
                }
            }
        }
        script { r#type: "application/json", id: ISLAND_DATA_ID, "{payload}" }
        document::Stylesheet { href: MAPLIBRE_STYLESHEET_HREF }
        document::Script { src: ISLAND_SCRIPT_HREF, defer: true }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::{specimen_lines, wrap_longitude, SPECIMEN_INSTANT};
    use ephemeris::lines::{Angle, AngularLine, LineBody, Point};

    #[test]
    fn layer_toggles_and_line_buttons_change_what_the_specimen_shows() {
        let mut page = crate::test_events::Mounted::new(VirtualDom::new_with_props(
            AstrocartographyDesign,
            AstrocartographyDesignProps {
                aster_asset_href: String::new(),
            },
        ));
        let second = LINE_BODIES[1];
        let heading = format!(
            "<h3>{} {}</h3>",
            body_symbol(second),
            body_display_name(second)
        );
        let html = page.html();
        let visible = html.matches("checked=true").count();
        assert!(!html.contains(&heading), "{html}");
        page.form("change", 0, "");
        assert_eq!(page.html().matches("checked=true").count(), visible - 1);
        page.click(1);
        assert!(page.html().contains(&heading));
    }

    #[test]
    fn every_line_body_has_a_reflection_question() {
        for body in ephemeris::lines::LINE_BODIES
            .into_iter()
            .chain([LineBody::MeanNode, LineBody::TrueSouthNode])
        {
            let prompt = body_reflection(body);
            assert!(prompt.ends_with('?'), "{body:?}: {prompt}");
            assert!(prompt.contains(". "), "{body:?}: {prompt}");
        }
    }

    #[test]
    fn longitude_wraps_and_preserves_seam_endpoints() {
        fn assert_wrap(input: f64, expected: f64) {
            let wrapped = wrap_longitude(input);
            assert!(
                (wrapped - expected).abs() < 1e-9,
                "wrap({input}) = {wrapped}, expected {expected}"
            );
        }
        assert_wrap(0.0, 0.0);
        assert_wrap(190.0, -170.0);
        assert_wrap(531.6, 171.6);
        assert_wrap(-179.2, -179.2);
        assert_wrap(-180.0, -180.0);
        assert_wrap(180.0, 180.0);
        assert_wrap(359.9, -0.1);
    }

    #[test]
    fn split_overlays_reach_both_map_edges() {
        let crossing = line(
            LineBody::Sun,
            Angle::Dsc,
            vec![Point(179.75, 10.0), Point(-179.75, 10.0)],
        );
        let rendered = overlays(&[crossing]);
        assert!(
            rendered[0].path.contains("L960.00,"),
            "east segment reaches the right edge"
        );
        assert!(
            rendered[0].path.contains("M0.00,"),
            "west segment starts at the left edge"
        );
    }

    #[test]
    fn horizon_curve_across_the_seam_stays_on_the_map() {
        // A curve whose engine longitudes run past +180° must draw on both
        // sides of the seam instead of collapsing to an empty path.
        let points: Vec<(f64, f64)> = (0..=6)
            .map(|i| (170.0 + f64::from(i) * 5.0, 10.0))
            .collect();
        let path = curve_path(&points);
        assert!(path.contains('M'), "path draws");
        assert_eq!(path.matches('M').count(), 2, "one subpath per seam side");
        assert!(!path.contains("L-"), "no subpath crosses the seam");
    }

    #[test]
    fn projection_preserves_poles_and_antimeridian_edges() {
        assert_eq!(project(-180.0, 90.0), Some((0.0, 0.0)));
        assert_eq!(project(180.0, -90.0), Some((960.0, 480.0)));
        assert_eq!(project(0.0, 0.0), Some((480.0, 240.0)));
    }

    #[test]
    fn projection_rejects_invalid_coordinates() {
        for point in [
            (181.0, 0.0),
            (0.0, -91.0),
            (f64::NAN, 0.0),
            (0.0, f64::INFINITY),
        ] {
            assert_eq!(project(point.0, point.1), None);
        }
    }

    #[test]
    fn curves_split_at_antimeridian_and_invalid_samples() {
        let path = curve_path(&[(170.0, 0.0), (179.0, 1.0), (-179.0, 2.0), (-170.0, 3.0)]);
        assert_eq!(path.matches('M').count(), 2);
        assert_eq!(path.matches('L').count(), 2);
        let gap = curve_path(&[(0.0, 0.0), (f64::NAN, 0.0), (1.0, 1.0)]);
        assert_eq!(gap.matches('M').count(), 2);
        assert!(!gap.contains('L'));
    }

    fn line(body: LineBody, angle: Angle, points: Vec<Point>) -> AngularLine {
        AngularLine {
            body,
            angle,
            points,
        }
    }

    #[test]
    fn overlays_keep_engine_segments_as_separate_subpaths() {
        let crossing = line(
            LineBody::Sun,
            Angle::Asc,
            vec![
                Point(170.0, 10.0),
                Point(179.0, 12.0),
                Point(-179.0, 13.0),
                Point(-170.0, 14.0),
            ],
        );
        let rendered = overlays(&[crossing]);
        assert_eq!(rendered.len(), 1);
        assert_eq!(rendered[0].path.matches('M').count(), 2);
        assert_eq!(
            rendered[0].path.matches('L').count(),
            4,
            "both seam endpoints are drawn"
        );
        assert_eq!(rendered[0].style_index, 2);
        assert!(!rendered[0].selected);
    }

    #[test]
    fn overlays_style_follows_the_angle() {
        let lines = [
            line(LineBody::Sun, Angle::Mc, vec![Point(0.0, 0.0)]),
            line(LineBody::Sun, Angle::Ic, vec![Point(0.0, 0.0)]),
            line(LineBody::Sun, Angle::Asc, vec![Point(0.0, 0.0)]),
            line(LineBody::Sun, Angle::Dsc, vec![Point(0.0, 0.0)]),
        ];
        let style_indices: Vec<usize> = overlays(&lines).iter().map(|o| o.style_index).collect();
        assert_eq!(style_indices, vec![0, 1, 2, 3]);
    }

    #[test]
    fn specimen_fixture_casts_48_lines_in_stable_order() {
        let lines = specimen_lines().expect("embedded fixture parses");
        assert_eq!(lines.len(), 48);
        assert_eq!(lines[0].body, LineBody::Sun);
        assert_eq!(lines[0].angle, Angle::Mc);
        // Culmination meridians run pole to pole in one-degree steps.
        assert_eq!(lines[0].points.len(), 181);
        for pair in lines.chunks(4) {
            assert_eq!(pair[0].body, pair[1].body);
            assert_eq!(pair[1].body, pair[2].body);
            assert_eq!(pair[2].body, pair[3].body);
        }
    }

    /// The golden SVG path snapshot: the specimen chart's rendered overlay
    /// paths must stay byte-for-byte stable, so projection or path-building
    /// drift fails here rather than on the page.
    #[test]
    fn specimen_overlay_paths_match_the_golden_snapshot() {
        const GOLDEN_JSON: &str = include_str!("assets/world-specimen-paths.json");
        #[derive(serde::Deserialize)]
        struct GoldenPath {
            body: String,
            angle: String,
            path: String,
        }
        #[derive(serde::Deserialize)]
        struct GoldenTable {
            instant: String,
            paths: Vec<GoldenPath>,
        }

        let lines = specimen_lines().expect("embedded fixture parses");
        let rendered = overlays(&lines);
        let golden: GoldenTable = serde_json::from_str(GOLDEN_JSON).expect("golden fixture parses");
        assert_eq!(golden.instant, SPECIMEN_INSTANT);
        assert_eq!(golden.paths.len(), rendered.len());
        for (overlay, expected) in rendered.iter().zip(&golden.paths) {
            assert!(
                ["mc", "ic", "asc", "dsc"].contains(&expected.angle.as_str()),
                "golden row names a real angle: {}",
                expected.angle
            );
            assert!(
                !expected.path.is_empty(),
                "golden {} path draws",
                expected.body
            );
            assert_eq!(overlay.path, expected.path, "drift for {}", expected.body);
        }
    }

    /// The specimen renders fully offline: all 48 overlays in the server-side
    /// markup, the no-JS notice in place, and the map's accessibility text.
    #[test]
    fn specimen_renders_all_overlays_without_javascript() {
        fn app() -> Element {
            rsx! { crate::astrocartography::AstrocartographyDesign {} }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert_eq!(html.matches("astro-map-line astro-map-line-").count(), 48);
        assert!(html.contains("Calculated specimen chart"), "{html}");
        assert!(
            html.contains("static map and lines are included in the page"),
            "static geometry disclosure"
        );
        assert!(
            html.contains("interactive map downloads tiles from OpenStreetMap"),
            "tile provider disclosure"
        );
        assert!(
            html.contains("without sending birth details"),
            "birth-data privacy disclosure"
        );
        assert!(
            !html.contains("no network request is made"),
            "do not promise that the interactive map is offline"
        );
        assert!(html.contains("2000-01-01T12:00:00Z"), "{html}");
        assert!(
            html.contains("World map with planetary line overlays"),
            "{html}"
        );
    }

    // --- the MapLibre island ---

    fn test_provenance() -> IslandProvenance<'static> {
        IslandProvenance {
            source: "test",
            instant: SPECIMEN_INSTANT,
            swisseph_gate: "",
        }
    }

    #[test]
    fn island_geojson_maps_engine_lines_to_multilinestrings() {
        let crossing = line(
            LineBody::Sun,
            Angle::Asc,
            vec![Point(170.0, 10.0), Point(179.0, 12.0), Point(-179.0, 13.0)],
        );
        let simple = line(
            LineBody::Moon,
            Angle::Mc,
            vec![Point(0.0, 0.0), Point(1.0, 1.0)],
        );
        let json = island_geojson(&[crossing, simple], &test_provenance()).expect("serializes");
        let value: serde_json::Value = serde_json::from_str(&json).expect("parses");
        assert_eq!(value["type"], "FeatureCollection");
        assert_eq!(value["provenance"]["instant"], SPECIMEN_INSTANT);
        assert_eq!(value["features"].as_array().map(Vec::len), Some(2));

        let geometry = &value["features"][0]["geometry"];
        assert_eq!(geometry["type"], "MultiLineString");
        // The antimeridian crossing draws as two members, never one across
        // the seam.
        assert_eq!(geometry["coordinates"].as_array().map(Vec::len), Some(2));
        assert_eq!(geometry["coordinates"][0][0][0], 170.0);
        assert_eq!(geometry["coordinates"][0][2][0], 180.0);
        assert_eq!(geometry["coordinates"][1][0][0], -180.0);
        assert_eq!(geometry["coordinates"][1][1][0], -179.0);
        assert_eq!(value["features"][0]["properties"]["body"], "sun");
        assert_eq!(value["features"][0]["properties"]["angle"], "asc");
        assert_eq!(value["features"][1]["properties"]["body"], "moon");
        assert_eq!(value["features"][1]["properties"]["angle"], "mc");
    }

    #[test]
    fn island_geojson_rejects_non_finite_coordinates() {
        let nan_line = line(LineBody::Sun, Angle::Mc, vec![Point(f64::NAN, 0.0)]);
        let infinite_line = line(LineBody::Sun, Angle::Mc, vec![Point(0.0, f64::INFINITY)]);
        for bad in [&nan_line, &infinite_line] {
            let error = island_geojson(std::slice::from_ref(bad), &test_provenance())
                .expect_err("non-finite coordinates are refused");
            assert!(error.contains("non-finite"), "{error}");
        }
    }

    /// The webapp serializer exists because the engine's export binds its
    /// provenance to a verified kernel load the page does not perform. The
    /// geometry, though, is the same engine geometry — pinned feature for
    /// feature so the two serializers cannot drift.
    #[test]
    fn island_geojson_matches_the_engine_export() {
        let lines = specimen_lines().expect("embedded fixture parses");
        let ours: serde_json::Value =
            serde_json::from_str(&island_geojson(&lines, &test_provenance()).expect("serializes"))
                .expect("parses");
        let engine_provenance = ephemeris::lines::geojson::LineProvenance {
            instant_utc: Some(SPECIMEN_INSTANT.to_string()),
            reference: None,
            time_scales: None,
            time_scale_model: String::new(),
            reference_frame: String::new(),
            delta_t_model: "",
            delta_t_reading: None,
            delta_t_sources: &[],
            sidereal_model: "",
            node_convention: "",
            kernels: Vec::new(),
        };
        let engine: serde_json::Value = serde_json::from_str(
            &ephemeris::lines::geojson::feature_collection_json(&lines, &engine_provenance)
                .expect("engine serializes"),
        )
        .expect("parses");
        assert_eq!(ours["features"], engine["features"]);
        assert_eq!(ours["features"].as_array().map(Vec::len), Some(48));
    }

    #[test]
    fn island_payload_carries_the_specimen_geometry() {
        let payload = ISLAND_PAYLOAD.as_ref().expect("payload builds");
        let value: serde_json::Value = serde_json::from_str(payload).expect("parses");
        assert_eq!(value["persons"].as_array().map(Vec::len), Some(1));
        let person = &value["persons"][0];
        assert_eq!(person["id"], "specimen");
        assert_eq!(person["label"], "Specimen chart");
        assert_eq!(
            person["geojson"]["features"].as_array().map(Vec::len),
            Some(48)
        );
        assert_eq!(person["geojson"]["provenance"]["instant"], SPECIMEN_INSTANT);
    }

    /// The payload rides the page inside a `<script type="application/json">`
    /// element, which the HTML parser treats as raw text: it must contain no
    /// tag-unsafe character at all. The content is numeric coordinates plus
    /// the fixture's own attestation strings, so this holds by construction —
    /// and the test fails loudly if the fixture or serializer ever changes.
    #[test]
    fn island_payload_is_inert_inside_a_script_element() {
        let payload = ISLAND_PAYLOAD.as_ref().expect("payload builds");
        assert!(!payload.contains('<'), "no tag-unsafe character: {payload}");
        assert!(!payload.contains("</"), "no closing tag hazard");
    }

    #[test]
    fn specimen_exposes_calculated_coordinates_without_the_interactive_basemap() {
        fn app() -> Element {
            rsx! { AstrocartographyDesign {} }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        let table = html
            .split_once("reference line coordinates</caption>")
            .unwrap()
            .1;
        let table = table.split_once("</table>").unwrap().0;
        let body = LINE_BODIES[0];
        let lines = SPECIMEN.as_ref().unwrap();
        let mut rows = 0;
        for line in lines.iter().filter(|line| line.body == body) {
            let Point(longitude, latitude) = line.points[line.points.len() / 2];
            assert!(
                table.contains(&format!(
                    r#"<th scope="row">{}</th><td>{:.2}°</td><td>{latitude:.2}°</td>"#,
                    line.angle.name().to_uppercase(),
                    wrap_longitude(longitude)
                )),
                "{table}"
            );
            rows += 1;
        }
        assert_eq!(rows, 4);
    }

    /// The island ships as an empty mount (CSS `:empty` hides it without
    /// JavaScript), an inert JSON payload, the vendored bundle's stylesheet,
    /// and the deferred boot script — with body checkboxes carrying the
    /// values the boot script keys on.
    #[test]
    fn specimen_renders_the_island_as_progressive_enhancement() {
        fn app() -> Element {
            rsx! { AstrocartographyDesign { aster_asset_href: "/public/aster-board.png".to_string() } }
        }
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        let html = dioxus_ssr::render(&dom);
        assert!(html.contains(r#"class="astro-map-island""#), "{html}");
        assert!(
            html.contains(r#"data-module-src="/public/vendor/maplibre/maplibre-gl.mjs""#),
            "{html}"
        );
        assert!(
            html.contains(r#"data-style-href="/public/vendor/maplibre/vesta-style.json""#),
            "{html}"
        );
        assert!(html.contains(r#"id="astro-map-island-data""#), "{html}");
        assert!(html.contains(r#"id="astro-map-aster""#));
        assert!(html.contains(r#"data-aster-pose="illustrate""#));
        let payload = ISLAND_PAYLOAD.as_ref().expect("payload builds");
        assert!(
            html.contains(payload),
            "the payload rides the page verbatim"
        );
        assert!(html.contains(r#"name="astro-map-body""#), "{html}");
        assert!(html.contains(r#"value="mean_node""#), "{html}");
        // The stylesheet and boot script ride in the document head via
        // `document::Stylesheet`/`document::Script`, which the fullstack
        // server injects — `dioxus_ssr::render` on a bare `VirtualDom`
        // emits body markup only, so those nodes cannot appear here. Pin
        // the head contract to the vendored asset paths instead; the
        // vendor canon test guarantees the files exist.
        assert!(MAPLIBRE_STYLESHEET_HREF.starts_with("/public/vendor/maplibre/"));
        assert!(ISLAND_SCRIPT_HREF.starts_with("/public/js/"));
    }

    #[test]
    fn a_drifted_fixture_is_refused_with_the_reason() {
        let stale =
            r#"{"generator":"g","instant":"1900-01-01T00:00:00Z","swisseph_gate":"s","rows":[]}"#;
        let error = parse_specimen(stale)
            .err()
            .expect("a stale instant is refused");
        assert!(error.contains("1900-01-01T00:00:00Z"), "{error}");
        assert!(error.contains(SPECIMEN_INSTANT), "{error}");
        let mut chart = parse_specimen(SPECIMEN_JSON).expect("the shipped fixture parses");
        chart.rows[0].angle = "zenith".into();
        let unknown_angle = chart.lines().expect_err("an unknown angle is refused");
        assert_eq!(unknown_angle, "unknown angle \"zenith\"");
        chart.rows[0].body = "nibiru".into();
        let unknown_body = chart.lines().expect_err("an unknown body is refused");
        assert_eq!(unknown_body, "unknown line body \"nibiru\"");
        assert!(parse_specimen("not a chart").is_err());
    }
}
