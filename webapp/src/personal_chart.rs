//! `/app/chart` — the signed-in Person's own Astrology Chart.
//!
//! The page carries only server-resolved chrome and the session CSRF token.
//! Birth inputs and the calculated chart stay in the hydrated form's
//! page-owned state and one private `POST /app/api/astrology-chart`; they
//! never cross the server-rendering seam.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// The `/app/chart` path.
pub const PERSONAL_CHART_PATH: &str = "/app/chart";

/// Everything the page renders from the server: chrome and the CSRF token.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct PersonalChartView {
    pub tokens_href: String,
    pub firm_name: String,
    pub role: ViewerRole,
    pub logo: Option<crate::components::AppLogo>,
    pub csrf_token: String,
}

/// Resolve the page chrome and the caller's CSRF token. Every signed-in tier
/// reaches this page; the calculation door refuses machine sessions.
#[server]
pub async fn get_personal_chart() -> Result<PersonalChartView, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();
    Ok(PersonalChartView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        csrf_token,
    })
}

/// The `/app/chart` page.
#[component]
pub fn PersonalChart() -> Element {
    let resource = use_server_future(get_personal_chart)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "personal-chart", p { "Failed to load the chart page." } }
            }
        }
        None => {
            return rsx! {
                main { id: "personal-chart", p { "Loading…" } }
            }
        }
    };
    rsx! { PersonalChartPage { view } }
}

#[component]
fn PersonalChartPage(view: PersonalChartView) -> Element {
    let page_title = format!("{} | Chart", view.firm_name);
    rsx! {
        document::Title { "{page_title}" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        crate::components::AppNavbar {
            destinations: crate::app_chrome::app_destinations(view.role),
            logo: view.logo.clone(),
        }
        main { id: "personal-chart", class: "nav-theme",
            header { class: "page-header",
                h1 { "Your astrology chart" }
                p { class: "nav-muted",
                    "Tropical, geocentric positions from NASA JPL's DE440 ephemeris for your birth date, local time, and city."
                }
            }
            if view.csrf_token.is_empty() {
                p { "Private calculation is unavailable in this view." }
            } else {
                crate::private_chart::PersonalChartForm { csrf_token: view.csrf_token.clone() }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(csrf_token: &str) -> String {
        let view = PersonalChartView {
            firm_name: "Synthetic Firm".into(),
            csrf_token: csrf_token.into(),
            ..PersonalChartView::default()
        };
        let mut dom =
            VirtualDom::new_with_props(PersonalChartPage, PersonalChartPageProps { view });
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn the_page_asks_for_date_time_and_place_and_posts_only_to_the_private_door() {
        let html = render("synthetic-csrf");
        for name in [
            "birth-date",
            "birth-time",
            "birth-city",
            "birth-country",
            "consent",
        ] {
            assert!(html.contains(&format!("name=\"{name}\"")), "{name} field");
        }
        for absent in ["birth-zone", "birth-longitude", "birth-latitude"] {
            assert!(!html.contains(absent), "{absent} is resolved server-side");
        }
        assert!(html.contains("action=\"/app/api/astrology-chart\""));
        assert!(html.contains("value=\"placidus\""));
        for body in ["true_node", "true_south_node", "mean_lilith", "chiron"] {
            assert!(html.contains(&format!("value=\"{body}\"")), "{body} toggle");
        }
        // Birth data never travels in a URL: the form posts, and no link or
        // action carries a query string.
        assert!(html.contains("method=\"post\""));
        assert!(!html.contains("astrology-chart?"));
    }

    #[test]
    fn a_page_without_a_session_token_offers_no_calculation() {
        let html = render("");
        assert!(!html.contains("birth-date"));
        assert!(html.contains("Private calculation is unavailable"));
    }
}
