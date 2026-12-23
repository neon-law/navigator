//! The signed-in Person’s Astrology Chart on `/app/chart` and Vesta’s `/me`.
//!
//! The page carries only server-resolved chrome, profile readiness, and the session CSRF token.
//! Birth inputs and the calculated chart stay in the hydrated form's
//! page-owned state and one private `POST /app/api/astrology-chart`; they
//! never cross the server-rendering seam.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// The `/app/chart` path.
pub const PERSONAL_CHART_PATH: &str = "/app/chart";
/// Vesta’s personal chart, calculated from the signed-in Person’s profile.
pub const VESTA_CHART_PATH: &str = "/me";

/// Scoped by the portal to an interactive Vesta session with a linked Person.
#[derive(Clone)]
pub struct BirthDetailsPerson(pub Option<uuid::Uuid>);

#[cfg(feature = "server")]
pub(crate) async fn birth_details_person() -> Option<uuid::Uuid> {
    dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<BirthDetailsPerson>, _>()
        .await
        .ok()
        .and_then(|axum::Extension(person)| person.0)
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Default)]
pub enum ChartBirthSource {
    #[default]
    Form,
    ProfileMissing,
    ProfileSaved,
    ProfileUnavailable,
}

/// Everything the page renders from the server: chrome and the CSRF token.
#[derive(Serialize, Deserialize, Clone, PartialEq, Default)]
pub struct PersonalChartView {
    pub tokens_href: String,
    pub firm_name: String,
    pub role: ViewerRole,
    pub logo: Option<crate::components::AppLogo>,
    pub csrf_token: String,
    pub birth_source: ChartBirthSource,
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
    let profile_chart =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::OriginalUri, _>()
            .await
            .is_ok_and(|axum::extract::OriginalUri(uri)| uri.path() == VESTA_CHART_PATH);
    let birth_source = if profile_chart {
        profile_birth_source().await
    } else {
        ChartBirthSource::Form
    };
    Ok(PersonalChartView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        csrf_token,
        birth_source,
    })
}

#[cfg(feature = "server")]
async fn profile_birth_source() -> ChartBirthSource {
    use ChartBirthSource::{ProfileMissing, ProfileSaved, ProfileUnavailable};
    let Some(person_id) = birth_details_person().await else {
        return ProfileUnavailable;
    };
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let Ok(db) = application_store.postgres().await else {
        return ProfileUnavailable;
    };
    match store::person_birth_details::read(&db, person_id).await {
        Ok(Some(_)) => ProfileSaved,
        Ok(None) => ProfileMissing,
        Err(_) => ProfileUnavailable,
    }
}

/// The signed-in chart page.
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
        crate::redesign::AppShell { active: "Profile", path: "/app/chart",
        div { id: "personal-chart", class: "nav-theme",
            header { class: "page-header",
                h1 { "Your astrology chart" }
                p { class: "nav-muted",
                    "Tropical, geocentric positions from NASA JPL's DE440 ephemeris for your birth date, local time, and city."
                }
            }
            if view.csrf_token.is_empty() || view.birth_source == ChartBirthSource::ProfileUnavailable {
                p { "Private calculation is unavailable in this view." }
            } else {
                match view.birth_source {
                    ChartBirthSource::Form => rsx! {
                        crate::private_chart::PersonalChartForm { csrf_token: view.csrf_token.clone() }
                    },
                    ChartBirthSource::ProfileMissing => rsx! {
                        p { "Save your birth date, local birth time, city, and country in your profile to calculate your chart." }
                        a { class: "nav-btn nav-btn--primary", href: if view.role == ViewerRole::Client { "/portal/profile#birth-details" } else { crate::profile::BIRTH_DETAILS_HREF }, "Open your profile" }
                    },
                    ChartBirthSource::ProfileSaved => rsx! {
                        p { class: "nav-muted", "Your chart uses the birth details saved in your profile." }
                        a { href: if view.role == ViewerRole::Client { "/portal/profile#birth-details" } else { crate::profile::BIRTH_DETAILS_HREF }, "Edit birth details" }
                        crate::private_chart::PersonalChartForm { csrf_token: view.csrf_token.clone(), saved: true }
                    },
                    ChartBirthSource::ProfileUnavailable => rsx! {},
                }
            }
        }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(csrf_token: &str, birth_source: ChartBirthSource) -> String {
        let view = PersonalChartView {
            firm_name: "Synthetic Firm".into(),
            csrf_token: csrf_token.into(),
            birth_source,
            ..PersonalChartView::default()
        };
        let mut dom =
            VirtualDom::new_with_props(PersonalChartPage, PersonalChartPageProps { view });
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn the_page_asks_for_date_time_and_place_and_posts_only_to_the_private_door() {
        let html = render("synthetic-csrf", ChartBirthSource::Form);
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
    fn vesta_chart_opens_the_profile_until_birth_details_are_saved() {
        let empty = render("synthetic-csrf", ChartBirthSource::ProfileMissing);
        assert!(empty.contains(r#"href="/portal/profile#birth-details""#));
        assert!(!empty.contains("Calculate chart"));

        let saved = render("synthetic-csrf", ChartBirthSource::ProfileSaved);
        assert!(saved.contains("Edit birth details"));
        assert!(saved.contains("Calculate chart"));
        assert!(!saved.contains(r#"name="birth-date""#));
    }

    #[test]
    fn a_page_without_a_session_token_offers_no_calculation() {
        let html = render("", ChartBirthSource::Form);
        assert!(!html.contains("birth-date"));
        assert!(html.contains("Private calculation is unavailable"));
    }
}

#[cfg(all(test, feature = "server"))]
mod server_tests {
    use super::{get_personal_chart, BirthDetailsPerson, ChartBirthSource, VESTA_CHART_PATH};
    use crate::people::ViewerRole;
    use crate::workspace_agenda::server_harness::serve_at;
    use store::application_store::ApplicationStore;

    #[tokio::test]
    async fn the_chart_page_uses_the_form_and_the_vesta_page_reads_the_profile() {
        let form = serve_at(
            super::PERSONAL_CHART_PATH,
            (),
            ViewerRole::Client,
            None,
            ApplicationStore::uninitialized(),
            get_personal_chart(),
        )
        .await
        .unwrap();
        assert!(form.birth_source == ChartBirthSource::Form);
        assert_eq!(form.csrf_token, "synthetic-csrf");
        assert_eq!(form.role, ViewerRole::Client);

        let unlinked = serve_at(
            VESTA_CHART_PATH,
            BirthDetailsPerson(None),
            ViewerRole::Client,
            None,
            ApplicationStore::uninitialized(),
            get_personal_chart(),
        )
        .await
        .unwrap();
        assert!(unlinked.birth_source == ChartBirthSource::ProfileUnavailable);

        let offline = serve_at(
            VESTA_CHART_PATH,
            BirthDetailsPerson(Some(uuid::Uuid::nil())),
            ViewerRole::Client,
            None,
            ApplicationStore::uninitialized(),
            get_personal_chart(),
        )
        .await
        .unwrap();
        assert!(matches!(
            offline.birth_source,
            ChartBirthSource::ProfileMissing | ChartBirthSource::ProfileUnavailable
        ));
    }

    /// The Vesta page follows the profile: missing until birth details are saved, and unavailable when unreadable.
    #[tokio::test]
    async fn the_vesta_page_follows_the_saved_birth_details() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let person = store::test_support::dri_person(&db).await;
            let source = || {
                let db = db.clone();
                async move {
                    serve_at(
                        VESTA_CHART_PATH,
                        BirthDetailsPerson(Some(person)),
                        ViewerRole::Client,
                        Some(person),
                        db,
                        get_personal_chart(),
                    )
                    .await
                    .unwrap()
                    .birth_source
                }
            };
            assert!(source().await == ChartBirthSource::ProfileMissing);
            store::person_birth_details::save(
                &pg,
                person,
                &store::person_birth_details::BirthDetails {
                    birth_date: "2000-01-01".parse().unwrap(),
                    birth_time: "12:00:00".parse().unwrap(),
                    city: "Sample City".into(),
                    country: "NZ".into(),
                },
            )
            .await
            .unwrap();
            assert!(source().await == ChartBirthSource::ProfileSaved);
            store::test_support::hide_table(&pg, "person_birth_details").await;
            assert!(source().await == ChartBirthSource::ProfileUnavailable);
            store::test_support::restore_table(&pg, "person_birth_details").await;
        })
        .await;
    }
}
