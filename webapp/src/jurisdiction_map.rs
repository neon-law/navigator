//! The matter's Jurisdiction and the map it opens.
//!
//! The maps are OpenStreetMap images built ahead of time and served from this deployment, one per seeded courthouse and
//! one per area a seeded court sits in. Opening the dialog asks no map service for anything, so no outside service
//! learns which matter, or that any matter, was looked at.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// The Jurisdiction codes with an image at `/public/maps/<lowercase code>.png`. Each is centered on the place it shows.
#[cfg(any(test, feature = "server"))]
const MAPS: &[&str] = &[
    "CA",
    "CA-KERN",
    "CA-KERN-SUPERIOR-METROPOLITAN",
    "CA-LOS-ANGELES",
    "CA-LOS-ANGELES-SUPERIOR-PASADENA",
    "CA-LOS-ANGELES-SUPERIOR-STANLEY-MOSK",
    "CA-SAN-LUIS-OBISPO",
    "CA-SAN-LUIS-OBISPO-SUPERIOR-MONTEREY-STREET",
    "CA-SAN-LUIS-OBISPO-SUPERIOR-PASO-ROBLES",
    "NV",
    "NV-CLARK",
    "NV-CLARK-DISTRICT-FAMILY",
    "NV-CLARK-DISTRICT-REGIONAL-JUSTICE",
    "NV-NYE",
    "NV-NYE-DISTRICT-PAHRUMP",
    "NV-WASHOE",
    "NV-WASHOE-DISTRICT-FAMILY",
    "NV-WASHOE-RENO-JUSTICE-SIERRA-STREET",
    "US-DE",
    "US-DE-BANKRUPTCY-WILMINGTON",
    "WA",
    "WA-BENTON",
    "WA-BENTON-SUPERIOR-JUSTICE-CENTER",
    "WA-CLARK",
    "WA-CLARK-SUPERIOR-COURTHOUSE",
    "WA-KING",
    "WA-KING-SUPERIOR-KENT",
    "WA-KLICKITAT",
    "WA-KLICKITAT-SUPERIOR-COURTHOUSE",
];

const DIALOG_ID: &str = "matter-jurisdiction";

/// A matter's Jurisdiction, from the narrowest row its venue supports up to the state or country that governs it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JurisdictionView {
    pub name: String,
    /// The wider places it sits in, nearest first.
    pub within: Vec<String>,
    /// A courthouse's postal lines; empty for every wider place.
    pub address: Vec<String>,
    /// The department the matter's caption names, shown with a courthouse.
    pub department: Option<String>,
    /// The image of this place, or of the nearest wider place that has one.
    pub map: Option<String>,
    /// The courthouse on openstreetmap.org, for directions.
    pub directions: Option<String>,
}

impl JurisdictionView {
    /// Whether the map centers on one building, so a pin marks it.
    fn pinned(&self) -> bool {
        !self.address.is_empty()
    }
}

/// Read a lineage ([`store::jurisdictions::lineage`]), narrowest first. `None` for an empty one.
#[cfg(feature = "server")]
pub(crate) fn from_lineage(
    lineage: &[store::jurisdictions::Jurisdiction],
    department: Option<String>,
) -> Option<JurisdictionView> {
    let (narrowest, wider) = lineage.split_first()?;
    let image = |row: &store::jurisdictions::Jurisdiction| {
        MAPS.contains(&row.code.as_str())
            .then(|| format!("/public/maps/{}.png", row.code.to_ascii_lowercase()))
    };
    // A courthouse with no image of its own shows none: a pin on its county's map would mark the wrong spot.
    let map = match narrowest.point {
        Some(_) => image(narrowest),
        None => lineage.iter().find_map(image),
    };
    Some(JurisdictionView {
        name: narrowest.name.clone(),
        within: wider.iter().map(|row| row.name.clone()).collect(),
        address: narrowest.address_lines.clone(),
        department: department.filter(|_| narrowest.point.is_some()),
        map,
        directions: narrowest.point.map(|point| {
            let (longitude, latitude) = point.degrees();
            format!(
                "https://www.openstreetmap.org/?mlat={latitude}&mlon={longitude}#map=17/{latitude}/{longitude}"
            )
        }),
    })
}

/// The places as nested lists, widest outermost, with the Jurisdiction itself innermost.
fn tree(name: &str, within: &[String]) -> Element {
    let innermost =
        rsx! { ul { class: "jurisdiction-tree", li { b { "aria-current": "true", "{name}" } } } };
    within.iter().fold(innermost, |inside, place| {
        rsx! { ul { class: "jurisdiction-tree", li { "{place}" {inside} } } }
    })
}

/// The Jurisdiction's name as a button, and the dialog it opens.
#[component]
pub fn JurisdictionMap(jurisdiction: JurisdictionView) -> Element {
    let subject = if jurisdiction.pinned() {
        format!("Map centered on {}", jurisdiction.name)
    } else {
        format!("Map of the area around {}", jurisdiction.name)
    };
    rsx! {
        button {
            class: "nav-jurisdiction-open",
            r#type: "button",
            "command": "show-modal",
            "commandfor": DIALOG_ID,
            "aria-haspopup": "dialog",
            "{jurisdiction.name}"
        }
        dialog { id: DIALOG_ID, class: "inbox-pane jurisdiction-pane", "closedby": "any", "aria-labelledby": "{DIALOG_ID}-title",
            div { class: "inbox-pane__body",
                div { class: "inbox-pane__header",
                    h2 { id: "{DIALOG_ID}-title", class: "inbox-pane__title", "Jurisdiction" }
                    button {
                        class: "nav-btn nav-btn--secondary inbox-compose__close",
                        r#type: "button",
                        "command": "close",
                        "commandfor": DIALOG_ID,
                        "aria-label": "Close",
                        span { "aria-hidden": "true", "×" }
                    }
                }
                div { class: "inbox-pane__thread",
                    div {
                        {tree(&jurisdiction.name, &jurisdiction.within)}
                        for line in &jurisdiction.address {
                            span { class: "postal-address__line", "{line}" }
                        }
                        if let Some(department) = &jurisdiction.department {
                            span { class: "postal-address__line", "Department {department}" }
                        }
                    }
                    if let Some(map) = &jurisdiction.map {
                        figure { class: "jurisdiction-map",
                            div { class: "postal-address__tile",
                                img { src: "{map}", alt: "{subject}", width: "640", height: "400", loading: "lazy" }
                                if jurisdiction.pinned() {
                                    span { class: "postal-address__pin", style: "left:50%;top:50%", aria_hidden: "true" }
                                }
                            }
                            figcaption {
                                a { href: "https://www.openstreetmap.org/copyright", target: "_blank", rel: "noopener noreferrer", "© OpenStreetMap contributors" }
                            }
                        }
                    }
                    if let Some(directions) = &jurisdiction.directions {
                        a { class: "link", href: "{directions}", target: "_blank", rel: "noopener noreferrer", "Open in OpenStreetMap" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{JurisdictionMap, JurisdictionMapProps, JurisdictionView, MAPS};

    fn render(jurisdiction: JurisdictionView) -> String {
        dioxus_ssr::render_element(JurisdictionMap(JurisdictionMapProps { jurisdiction }))
    }

    #[test]
    fn a_courthouse_opens_a_pinned_map_with_its_address() {
        let html = render(JurisdictionView {
            name: "Example Courthouse".into(),
            within: vec!["Example County Court".into(), "Example County".into()],
            address: vec!["12 Main St".into(), "Example City, NV 00001".into()],
            department: Some("7".into()),
            map: Some("/public/maps/example.png".into()),
            directions: Some("https://www.openstreetmap.org/?mlat=36&mlon=-115".into()),
        });
        for expected in [
            r#"command="show-modal""#,
            r#"commandfor="matter-jurisdiction""#,
            r#"<dialog id="matter-jurisdiction""#,
            r#"<ul class="jurisdiction-tree"><li>Example County<ul class="jurisdiction-tree"><li>Example County Court<ul class="jurisdiction-tree"><li><b aria-current="true">Example Courthouse</b>"#,
            "12 Main St",
            "Department 7",
            r#"src="/public/maps/example.png""#,
            "postal-address__pin",
            "© OpenStreetMap contributors",
            "Open in OpenStreetMap",
        ] {
            assert!(html.contains(expected), "{expected}: {html}");
        }
        assert!(!html.contains("tile.openstreetmap.org"), "{html}");
    }

    #[test]
    fn a_wider_place_shows_its_area_without_a_pin() {
        let html = render(JurisdictionView {
            name: "Example County".into(),
            map: Some("/public/maps/example.png".into()),
            ..Default::default()
        });
        assert!(
            html.contains("Map of the area around Example County"),
            "{html}"
        );
        for absent in ["postal-address__pin", "Department", "Open in OpenStreetMap"] {
            assert!(!html.contains(absent), "{absent}: {html}");
        }
        let bare = render(JurisdictionView {
            name: "Example State".into(),
            ..Default::default()
        });
        assert!(
            bare.contains("Example State") && !bare.contains("<img"),
            "{bare}"
        );
    }

    #[test]
    fn every_seeded_courthouse_has_a_map_and_every_map_a_seeded_row() {
        let seed = include_str!("../../store/seeds/Jurisdiction.yaml");
        let mut code = "";
        let mut codes = Vec::new();
        for line in seed.lines().map(str::trim) {
            if let Some(value) = line.strip_prefix("code: ") {
                code = value;
                codes.push(code);
            }
            if line == "jurisdiction_type: courthouse" {
                assert!(MAPS.contains(&code), "{code} has no map");
            }
        }
        for code in MAPS {
            assert!(codes.contains(code), "{code} is not seeded");
            let file = format!(
                "{}/../server/public/maps/{}.png",
                env!("CARGO_MANIFEST_DIR"),
                code.to_ascii_lowercase()
            );
            assert!(std::path::Path::new(&file).is_file(), "{file}");
        }
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_lineage_reads_narrowest_first_and_borrows_only_an_area_map() {
        use super::from_lineage;
        use store::{addresses::AddressPoint, jurisdictions::Jurisdiction};

        let row = |name: &str, code: &str| Jurisdiction {
            id: uuid::Uuid::now_v7(),
            name: name.into(),
            code: code.into(),
            jurisdiction_type: "court".into(),
            parent_id: None,
            address_lines: Vec::new(),
            point: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let house = Jurisdiction {
            address_lines: vec!["12 Main St".into()],
            point: AddressPoint::new(-115.0, 36.0),
            ..row("Example Courthouse", "NV-EXAMPLE-MAIN")
        };
        let court = row("Example Court", "NV-EXAMPLE");
        let state = row("Nevada", "NV");
        let department = Some("7".to_string());

        let narrow =
            from_lineage(&[house, court.clone(), state.clone()], department.clone()).unwrap();
        assert_eq!(narrow.name, "Example Courthouse");
        assert_eq!(narrow.within, ["Example Court", "Nevada"]);
        assert_eq!(narrow.department, department);
        assert_eq!(narrow.map, None);
        assert_eq!(
            narrow.directions.as_deref(),
            Some("https://www.openstreetmap.org/?mlat=36&mlon=-115#map=17/36/-115")
        );

        let wide = from_lineage(&[court, state], department).unwrap();
        assert_eq!(wide.map.as_deref(), Some("/public/maps/nv.png"));
        assert_eq!((wide.department, wide.directions), (None, None));
        assert_eq!(from_lineage(&[], None), None);
    }
}
