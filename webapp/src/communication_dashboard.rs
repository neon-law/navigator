//! Parked call queue and per-Brand communications reporting.
use crate::people::ViewerRole;
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

pub const PARKED_CALLS_PATH: &str = "/app/inbox/calls";
pub const BRAND_COMMUNICATIONS_PATH: &str = "/app/admin/communications";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParkedCall {
    pub conversation_id: String,
    pub provider_message_id: String,
    pub started_at: String,
    pub seconds: String,
    pub tenths: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandReport {
    pub brand: String,
    pub calls: usize,
    pub sms: usize,
    pub tenths: i64,
    pub parked: usize,
    pub numbers: Vec<String>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct CommunicationsPage {
    pub role: ViewerRole,
    pub parked: Vec<ParkedCall>,
    pub brands: Vec<String>,
    pub report: Option<BrandReport>,
    pub logo: Option<crate::components::AppLogo>,
    pub tokens_href: String,
    /// The redesigned shell's person menu, Firms and sidebar counts.
    #[serde(default)]
    pub(crate) shell: crate::inbox::InboxShell,
}

#[server]
pub async fn communications_page() -> Result<CommunicationsPage, ServerFnError> {
    #[derive(Deserialize, Default)]
    struct Filter {
        brand: Option<String>,
    }
    let role = crate::admin_listing::require_firm_person().await?;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let actor = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::portal_project_list::PersonId>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::Extension(id)| id.0)
    .and_then(|id| id.parse::<uuid::Uuid>().ok())
    .ok_or_else(|| ServerFnError::new("firm access required"))?;
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(|_| ServerFnError::new("Call reporting is unavailable."))?;
    let filter =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Filter>, _>()
            .await
            .map(|axum::extract::Query(filter)| filter)
            .unwrap_or_default();
    let report = if let Some(brand) = filter.brand.filter(|brand| !brand.is_empty()) {
        crate::admin_listing::require_admin().await?;
        let report = store::communication_dashboard::for_brand(&pg, &db, actor, &brand)
            .await
            .map_err(|_| ServerFnError::new("Brand communications are unavailable."))?;
        Some(BrandReport {
            brand: report.brand_key,
            calls: report.calls,
            sms: report.sms,
            tenths: report.billed_tenths,
            parked: report.parked_calls,
            numbers: report.registered_numbers,
        })
    } else {
        None
    };
    let parked = store::billed_calls::parked_calls(&pg, &db, actor)
        .await
        .map_err(|_| ServerFnError::new("Call reporting is unavailable."))?
        .into_iter()
        .map(|call| ParkedCall {
            conversation_id: call.conversation_id.to_string(),
            provider_message_id: call.provider_message_id,
            started_at: call.occurred_at.to_rfc3339(),
            seconds: call
                .duration_seconds
                .map_or_else(|| "Not recorded".into(), |seconds| seconds.to_string()),
            tenths: call
                .tenths
                .map_or_else(|| "Not billed".into(), |tenths| tenths.to_string()),
        })
        .collect();
    let brands = if role.is_admin_tier() {
        store::communication_dashboard::brand_keys_for_actor(&db, actor)
            .await
            .map_err(|_| ServerFnError::new("Brand communications are unavailable."))?
    } else {
        Vec::new()
    };
    Ok(CommunicationsPage {
        role,
        parked,
        brands,
        report,
        logo: crate::app_chrome::app_logo_from_context().await,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        shell: crate::inbox::inbox_shell(role).await,
    })
}

#[component]
pub fn Communications() -> Element {
    let resource = use_server_future(communications_page)?;
    let state = resource.read();
    match &*state {
        Some(Ok(page)) => communications_body(page),
        Some(Err(_)) => rsx! { main { p { "Communications are unavailable." } } },
        None => rsx! { main { p { "Loading…" } } },
    }
}

/// Calls and texts (`PAGES['calls']` in the prototype): Navigator's parked calls — calls it could not match to a
/// matter — to link from the conversation, and, for an Admin, one Brand's call and text totals and numbers.
pub fn communications_body(page: &CommunicationsPage) -> Element {
    rsx! {
        document::Title { "Calls and texts · Navigator" }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(page.role, None, false),
            active: "Inbox",
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: None, path: PARKED_CALLS_PATH.into() },
            alerts: page.shell.counts.overdue(),
            div { id: "communications",
                a { class: "pm-back", href: "/app/inbox", {crate::redesign::ic("left")} "Inbox" }
                div { class: "page-head",
                    div {
                        h1 { "Calls and texts" }
                        p { "Calls and texts through the firm’s numbers, each kept on its matter as a Communication. A parked call is one Navigator could not match to a matter." }
                    }
                }
                if page.role.is_admin_tier() {
                    form { class: "filters", method: "get", action: BRAND_COMMUNICATIONS_PATH,
                        label { class: "nav-visually-hidden", r#for: "communications-brand", "Brand" }
                        select { class: "nav-select", id: "communications-brand", name: "brand", required: true, style: "width:auto",
                            option { value: "", "Choose a Brand" }
                            for brand in &page.brands {
                                option {
                                    value: "{brand}",
                                    selected: page.report.as_ref().is_some_and(|report| report.brand == *brand),
                                    "{brand}"
                                }
                            }
                        }
                        button { class: "nav-btn nav-btn--primary", r#type: "submit", "View communications" }
                    }
                }
                if let Some(report) = &page.report {
                    section { "aria-label": "Brand communications",
                        dl { class: "pm-stat-row calls-stats",
                            for (label, value) in [("Calls", report.calls), ("SMS", report.sms), ("Parked calls", report.parked)] {
                                div { class: "card stat", dt { class: "label", "{label}" } dd { class: "v", "{value}" } }
                            }
                            div { class: "card stat", dt { class: "label", "Billed tenths" } dd { class: "v", "{report.tenths}" } }
                        }
                        div { class: "card", style: "margin-bottom:16px",
                            div { class: "card-head", h2 { "{report.brand}" } span { class: "sub", "Registered numbers" } }
                            div { class: "card-body",
                                if report.numbers.is_empty() { p { class: "muted", style: "margin:0", "No registered numbers." } }
                                ul { class: "plain", for number in &report.numbers { li { "{number}" } } }
                            }
                        }
                    }
                }
                section { class: "card table-wrap", "aria-label": "Parked calls",
                    div { class: "card-head", h2 { "Parked calls" }
                        span { class: "sub", "Open a conversation and link it to a Project. Duration and billed tenths stay unchanged." }
                    }
                    if page.parked.is_empty() {
                        div { class: "empty", "No parked calls." }
                    } else {
                        table { class: "table",
                            thead { tr { th { "Call" } th { "Started" } th { "Seconds" } th { "Tenths" } } }
                            tbody { for call in &page.parked {
                                tr { key: "{call.provider_message_id}",
                                    td { a { href: "/app/inbox/{call.conversation_id}", "{call.provider_message_id}" } }
                                    td { "{call.started_at}" } td { "{call.seconds}" } td { "{call.tenths}" }
                                }
                            } }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_parked_queue_remains_usable_without_a_brand_report() {
        let page = CommunicationsPage {
            role: ViewerRole::Lawyer,
            parked: Vec::new(),
            brands: Vec::new(),
            report: None,
            logo: None,
            tokens_href: String::new(),
            shell: crate::inbox::InboxShell::default(),
        };
        let html = dioxus_ssr::render_element(communications_body(&page));
        assert!(html.contains("No parked calls."));
        assert!(html.contains("href=\"/app/inbox\""));
        assert!(!html.contains("communications-brand"));
        assert!(!html.contains(BRAND_COMMUNICATIONS_PATH));
        assert!(!html.contains("Registered numbers"));
    }

    #[test]
    fn empty_brand_report_keeps_the_selected_brand_and_explicit_zero_totals() {
        let page = CommunicationsPage {
            role: ViewerRole::Admin,
            parked: Vec::new(),
            brands: vec!["other".into(), "example".into()],
            report: Some(BrandReport {
                brand: "example".into(),
                calls: 0,
                sms: 0,
                tenths: 0,
                parked: 0,
                numbers: Vec::new(),
            }),
            logo: None,
            tokens_href: String::new(),
            shell: crate::inbox::InboxShell::default(),
        };
        let html = dioxus_ssr::render_element(communications_body(&page));
        assert!(html.contains("No registered numbers."));
        assert!(html.contains("No parked calls."));
        assert!(html.contains("class=\"nav-select\""));
        assert!(html.contains("class=\"nav-btn nav-btn--primary\""));
        assert_eq!(html.matches(r#"<dd class="v">0</dd>"#).count(), 4);
        let selected = html
            .split("<option")
            .find(|option| option.starts_with(" value=\"example\""))
            .expect("the selected Brand remains in the report filter");
        assert!(selected.split('>').next().unwrap().contains("selected"));
        let other = html
            .split("<option")
            .find(|option| option.starts_with(" value=\"other\""))
            .expect("other allowed Brands remain available");
        assert!(!other.split('>').next().unwrap().contains("selected"));
    }

    #[test]
    fn reporting_escapes_source_metadata_and_exposes_no_credential_fields() {
        let page = CommunicationsPage {
            role: ViewerRole::Admin,
            parked: vec![ParkedCall {
                conversation_id: "conversation".into(),
                provider_message_id: "<script>alert(1)</script>".into(),
                started_at: "2026-10-30T18:00:00Z".into(),
                seconds: "361".into(),
                tenths: "2".into(),
            }],
            brands: vec!["example".into()],
            report: Some(BrandReport {
                brand: "example".into(),
                calls: 1,
                sms: 2,
                tenths: 2,
                parked: 1,
                numbers: vec!["+15555550123".into()],
            }),
            logo: None,
            tokens_href: String::new(),
            shell: crate::inbox::InboxShell::default(),
        };
        let html = dioxus_ssr::render_element(communications_body(&page));
        assert!(!html.contains("<script"), "{html}");
        assert!(
            html.contains("&lt;script") || html.contains("&#60;script"),
            "{html}"
        );
        assert!(html.contains("alert(1)"));
        assert!(html.contains("Billed tenths"));
        assert!(html.contains("+15555550123"));
        assert!(html.contains("/app/inbox/conversation"));
        assert!(!html.contains("auth_token_secret_ref"));
    }
}
