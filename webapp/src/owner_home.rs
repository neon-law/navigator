//! The `/app/owner` listing — every practice and the house brands it wears.
//!
//! Owner only. Admin is denied here: an Admin is scoped to the firms they
//! belong to, and this page is the deployment-wide inventory of those firms.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::people::ViewerRole;

/// One practice on the listing, with the entity it is and the brand keys it wears.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct FirmCard {
    pub id: String,
    pub name: String,
    pub status: String,
    pub entity_name: String,
    pub brand_keys: Vec<String>,
}

/// Everything the owner listing renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct OwnerHomeView {
    pub role: ViewerRole,
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    #[serde(default)]
    pub tokens_href: String,
    #[serde(default)]
    pub firm_name: String,
    #[serde(default)]
    pub firms: Vec<FirmCard>,
}

/// Resolve the Owner viewer and every practice.
#[server]
pub async fn owner_home_view() -> Result<OwnerHomeView, ServerFnError> {
    let role = crate::admin_listing::require_owner().await?;
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let firms = store::firms::all(&application_store)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let mut cards = Vec::new();
    for firm in firms {
        let entity_name = match firm.entity_id {
            Some(entity_id) => store::entities::find_by_id(&application_store, entity_id)
                .await
                .map_err(|error| ServerFnError::new(error.to_string()))?
                .map_or_else(|| "Unlinked entity".to_string(), |entity| entity.name),
            None => "Unlinked entity".to_string(),
        };
        let brand_keys = store::firms::brand_keys_for_firm(&application_store, firm.id)
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?;
        cards.push(FirmCard {
            id: firm.id.to_string(),
            name: firm.name,
            status: firm.status,
            entity_name,
            brand_keys,
        });
    }
    Ok(OwnerHomeView {
        role,
        logo: crate::app_chrome::app_logo_from_context().await,
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        firms: cards,
    })
}

/// The route entry for `/app/owner`.
#[component]
pub fn OwnerHome() -> Element {
    let resource = use_server_future(owner_home_view)?;

    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "owner-home", p { "Failed to load the owner listing." } }
            }
        }
        None => {
            return rsx! {
                main { id: "owner-home", p { "Loading…" } }
            }
        }
    };

    owner_home_body(&view)
}

/// The pages under Firm in the sidebar: the firms, moving a brand between them and the scheduled jobs.
pub(crate) fn firm_subnav(current: &str) -> Vec<(String, String, bool)> {
    [
        ("Firms", crate::app_chrome::APP_OWNER_HREF),
        ("Move brand", "/app/owner/firms/move-brand"),
        ("Scheduled jobs", crate::schedules::SCHEDULES_PATH),
        ("Social app keys", crate::deployment_keys::PATH),
    ]
    .into_iter()
    .map(|(label, href)| (label.to_string(), href.to_string(), href == current))
    .collect()
}

/// The loaded page in the redesigned shell. Split from the component so tests render a fixed view.
pub fn owner_home_body(view: &OwnerHomeView) -> Element {
    rsx! {
        document::Title { "Firm · Navigator" }
        crate::redesign::AppShell {
            active: "Firm",
            path: crate::app_chrome::APP_OWNER_HREF,
            subnav: firm_subnav(crate::app_chrome::APP_OWNER_HREF),
            {firms_content(view)}
        }
    }
}

/// The page itself: one card per firm, with its entity, status and the brands it wears.
pub(crate) fn firms_content(view: &OwnerHomeView) -> Element {
    let count = view.firms.len();
    let plural = if count == 1 { "" } else { "s" };
    rsx! {
        div { id: "owner-home",
            div { class: "page-head",
                div {
                    h1 { "Firms" }
                    p { "{count} firm{plural} on this deployment, the entity each one is and the brands it wears. Owner only." }
                }
                div { class: "actions",
                    a { class: "btn", href: "/app/owner/firms/move-brand", "Move brand" }
                    a { class: "btn primary", href: "/app/owner/firms/new", {crate::redesign::ic("plus")} "New firm" }
                }
            }
            if view.firms.is_empty() {
                div { class: "card empty", "No practices are recorded on this deployment." }
            } else {
                div { class: "stack", "aria-label": "Firms",
                    for firm in &view.firms { {firm_card(firm)} }
                }
            }
        }
    }
}

fn firm_card(firm: &FirmCard) -> Element {
    let detail_href = format!("{}/{}", crate::firm_show::FIRM_SHOW_PATH, firm.id);
    let status_class = if firm.status == "active" {
        "tag green"
    } else {
        "tag grey"
    };
    let mut status = firm.status.clone();
    if let Some(first) = status.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    rsx! {
        div { class: "card table-wrap", id: "firm-card-{firm.id}", key: "{firm.id}",
            div { class: "card-head",
                h2 { a { href: "{detail_href}", "{firm.name}" } }
                span { class: "sub", "Entity: {firm.entity_name}" }
                span { class: "{status_class}", "{status}" }
            }
            {brand_table(&firm.brand_keys)}
        }
    }
}

/// A firm's brands, one row each: the brand, its public website and whether the site is live.
pub(crate) fn brand_table(keys: &[String]) -> Element {
    let sites: Vec<_> = keys
        .iter()
        .map(crate::brand_website::BrandWebsite::from_key)
        .collect();
    rsx! {
        if sites.is_empty() {
            div { class: "empty", "No house brands attached." }
        } else {
            table { class: "table",
                thead { tr { th { style: "width:34%", "Brand" } th { "Website" } th { style: "width:110px", "Site" } } }
                tbody {
                    for site in sites {
                        tr { key: "{site.key}",
                            td { b { "{site.key}" } }
                            td {
                                match site.production_host {
                                    Some(host) => rsx! { a { class: "link", href: "https://{host}", "{host}" } },
                                    None => rsx! { span { class: "muted", "No public host" } },
                                }
                            }
                            td {
                                if site.live { span { class: "tag green", "Live" } } else { span { class: "tag grey", "Not live" } }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{firms_content, FirmCard, OwnerHomeView};
    use crate::people::ViewerRole;

    fn render(firms: Vec<FirmCard>) -> String {
        dioxus_ssr::render_element(firms_content(&OwnerHomeView {
            tokens_href: String::new(),
            firm_name: "Neon Law".to_string(),
            role: ViewerRole::Owner,
            logo: None,
            firms,
        }))
    }

    #[test]
    fn lists_a_firm_with_its_entity_and_brands() {
        let html = render(vec![FirmCard {
            id: "firm-1".to_string(),
            name: "Guieb & Shook P.C.".to_string(),
            status: "active".to_string(),
            entity_name: "Guieb & Shook P.C.".to_string(),
            brand_keys: vec!["neon".to_string(), "delete-your-data".to_string()],
        }]);
        assert!(html.contains("Guieb &#38; Shook P.C."), "{html}");
        assert!(html.contains("Entity: Guieb &#38; Shook P.C."), "{html}");
        assert!(html.contains(r#"href="https://www.neonlaw.com""#), "{html}");
        assert!(html.contains("www.deleteyourdata.com"), "{html}");
        assert!(html.contains(r#"id="owner-home""#), "{html}");
    }

    #[test]
    fn empty_inventory_still_renders_the_heading() {
        let html = render(Vec::new());
        assert!(html.contains("<h1>Firms</h1>"), "{html}");
        assert!(
            html.contains("No practices are recorded on this deployment."),
            "{html}"
        );
        assert!(!html.contains("firm-card-"), "{html}");
    }

    /// ENG-585: Owner opens a second Firm from this listing.
    #[test]
    fn offers_a_link_to_create_a_firm() {
        let html = render(Vec::new());
        assert!(html.contains(r#"href="/app/owner/firms/new""#), "{html}");
        assert!(html.contains("New firm"), "{html}");
        assert!(
            html.contains(r#"href="/app/owner/firms/move-brand""#),
            "{html}"
        );
        assert!(!html.contains(r#"href="/app/owner/inbox""#), "{html}");
        assert!(!html.contains(r#"href="/app/owner/keys""#), "{html}");
    }
}
