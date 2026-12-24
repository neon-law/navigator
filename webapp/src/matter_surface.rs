//! The one matter surface: `/app/projects` and `/app/projects/{code}`.
//!
//! These two components are *dispatchers*, not pages. Each resolves who the
//! caller is to this matter and then renders the page for that relationship.
//! The lens is a fact about the person, never about the URL they typed — a path
//! is chosen by the requester, so it can never be an authorization input.
//!
//! Each built-in section has its own path (`/app/projects/{code}/{segment}`,
//! see [`MatterTab`]) on this one mount; [`serves`] answers which of them a
//! rendering has, and any other is the same `404` as an invisible matter.
//!
//! The matter page has six renderings. Five are keyed on
//! [`store::access::MatterViewer`] rather than on the tier alone, because the
//! accountable participant on each side is a different reader from an ordinary
//! one; the sixth exists only because `matter_viewer` answered `None`:
//!
//! | Viewer | Page |
//! | --- | --- |
//! | `Client` | service, invoice, agreements, documents |
//! | `ClientDri` | the client page plus the controls only the accountable client may fire |
//! | `Clerk` | supervised matter facts, collaboration links and court-date proposals |
//! | `Lawyer` | the firm workbench |
//! | `LawyerDri` | the workbench plus the matter-level accountability actions |
//! | *(no row, Owner/Admin)* | [`MatterViewerKind::AdminUnassigned`] — participation only |
//!
//! **The Clerk branch is the load-bearing one.** A Clerk is a supervised
//! non-lawyer, and `docs/access-model.md` is explicit that they never reach
//! documents, legal work, or a write. Falling a Clerk through to the client
//! page would hand them the client\'s document list, so the branch is a real
//! third rendering rather than a narrowed client view.
//!
//! Rendering each page unchanged is also what keeps module toggle-blindness
//! structural: the client branch emits exactly the markup the client page has
//! always emitted, so a module the firm has not enabled has no row for any
//! query to return and no section that renders empty.
//!
//! A viewer that cannot be resolved renders nothing — for every tier except
//! Owner/Admin. `store::access::matter_viewer` keeps ENG-81's rule
//! undisturbed: it still answers `None` for an unassigned Owner/Admin exactly
//! as it does for anyone else, so the matter surface's access decision is
//! unchanged. What this dispatcher adds is a *sixth rendering* for that one
//! `None` shape, gated on the tier rather than the ledger: an Owner/Admin
//! reaches [`crate::admin_unassigned_project_detail::AdminUnassignedProjectDetail`],
//! a page that discloses only the participation ledger — never a document, a
//! notation, or any other matter content — so that adding the first
//! participant to a matter, or reassigning one on a matter nobody put them on,
//! does not first require being put on it. Every other tier still gets the
//! committed `404`.

use dioxus::prelude::*;

#[cfg(feature = "server")]
use crate::people::ViewerRole;
use crate::sections::page::MatterTab;

/// The caller\'s relationship to the matter in the request path, in a
/// wasm-safe shape. Mirrors `store::access::MatterViewer`; the store type does
/// not cross to the client because it is built behind the `server` feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MatterViewerKind {
    None,
    Client,
    ClientDri,
    Clerk,
    Lawyer,
    LawyerDri,
    /// The matter exists and `matter_viewer` answered `None` (no participation
    /// row), but the caller is Owner or Admin tier: the participation-only
    /// page renders instead of the `404` every other tier gets in this shape.
    AdminUnassigned,
}

/// Commit the `404` for a caller who is nobody to this matter, so the status
/// matches the page rather than a `200` carrying a not-found body.
#[cfg(feature = "server")]
fn commit_not_found() {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::NOT_FOUND,
        None,
    );
}

/// Resolve the caller\'s relationship to the matter named in the request path.
#[server]
pub async fn matter_viewer_kind() -> Result<MatterViewerKind, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(matter_viewer_kind_data())).await
}

#[cfg(feature = "server")]
async fn matter_viewer_kind_data() -> Result<MatterViewerKind, ServerFnError> {
    use store::access::MatterViewer;

    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let person_id = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::portal_project_list::PersonId>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::Extension(pid)| pid.0)
    .and_then(|raw| raw.parse::<uuid::Uuid>().ok());
    let uri = dioxus_fullstack_core::FullstackContext::extract::<axum::http::Uri, _>().await?;
    let Some(code) = crate::client_preview::request_matter_code(&uri).await else {
        commit_not_found();
        return Ok(MatterViewerKind::None);
    };

    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let project = if store_role.is_admin_tier() {
        store::projects::administrative_project(
            store_role,
            person_id,
            store::projects::ProjectLookup::Code(&code),
        )
        .await
    } else {
        store::projects::find_by_code(&application_store, &code).await
    };
    let Some(project) = project.map_err(|e| ServerFnError::new(e.to_string()))? else {
        commit_not_found();
        return Ok(MatterViewerKind::None);
    };
    let viewer =
        store::access::matter_viewer(&application_store, person_id, store_role, project.id)
            .await
            .map_err(|e| ServerFnError::new(e.clone()))?;
    // A firm-side reader may ask for a client rendering instead of the workbench.
    let preview =
        crate::client_preview::preview_for(viewer, crate::client_preview::requested().await);
    if uri.path() == crate::client_preview::PORTAL_PATH
        && (preview.is_none() || crate::app_chrome::request_brand().await.as_str() != project.brand)
    {
        commit_not_found();
        return Ok(MatterViewerKind::None);
    }
    let viewer = preview.map_or(viewer, |preview| Some(preview.viewer()));
    let kind = match viewer {
        // `matter_viewer` itself carries no privileged short-circuit (ENG-81)
        // — this branch is the dispatcher's own, on top of that unchanged
        // answer: an Owner/Admin with no row gets the participation-only page
        // rather than the `404` everyone else gets here. Requiring
        // `person_id` too keeps the same fail-closed rule `matter_viewer`
        // itself applies before it ever queries: a session naming no linked
        // person is not an identified admin to hand a page to, whatever its
        // tier claims.
        None if person_id.is_some() && store_role.is_admin_tier() => {
            MatterViewerKind::AdminUnassigned
        }
        None => {
            commit_not_found();
            MatterViewerKind::None
        }
        Some(MatterViewer::Client) => MatterViewerKind::Client,
        Some(MatterViewer::ClientDri) => MatterViewerKind::ClientDri,
        Some(MatterViewer::Clerk) => MatterViewerKind::Clerk,
        Some(MatterViewer::Lawyer) => MatterViewerKind::Lawyer,
        Some(MatterViewer::LawyerDri) => MatterViewerKind::LawyerDri,
    };
    // Every built-in section shares this mount, so a section the reader's page
    // does not have is the same `404` as a matter they cannot see.
    let tab = crate::sections::page::request_tab().await;
    if kind != MatterViewerKind::None && !tab.is_some_and(|tab| serves(kind, tab)) {
        commit_not_found();
        return Ok(MatterViewerKind::None);
    }
    Ok(kind)
}

/// Whether `kind`'s page has a section at `tab`'s path. Overview is every
/// page; the workbench's sections are a lawyer's; the testimonial is the
/// client DRI's; the unassigned-admin page is the participation ledger.
#[must_use]
pub fn serves(kind: MatterViewerKind, tab: MatterTab) -> bool {
    match kind {
        _ if matches!(tab, MatterTab::Overview | MatterTab::Onboarding) => {
            kind != MatterViewerKind::None
        }
        MatterViewerKind::Lawyer | MatterViewerKind::LawyerDri
            if matches!(tab, MatterTab::Deadlines | MatterTab::Billing) =>
        {
            true
        }
        MatterViewerKind::Lawyer | MatterViewerKind::LawyerDri => {
            MatterTab::WORKBENCH.contains(&tab)
        }
        MatterViewerKind::ClientDri => matches!(
            tab,
            MatterTab::Testimonial
                | MatterTab::Documents
                | MatterTab::Billing
                | MatterTab::Timeline
                | MatterTab::Fields
        ),
        MatterViewerKind::Client => matches!(
            tab,
            MatterTab::Documents | MatterTab::Billing | MatterTab::Timeline | MatterTab::Fields
        ),
        MatterViewerKind::AdminUnassigned => tab == MatterTab::Participants,
        MatterViewerKind::None | MatterViewerKind::Clerk => false,
    }
}

/// Which of the three matter lists the caller reads.
///
/// A Clerk is not a narrower client here: their list is the *supervised* set,
/// which is its own query and its own page. Falling a Clerk through to the
/// client dashboard would show them a client\'s services and invoices.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MatterListKind {
    Client,
    Clerk,
    Firm,
}

/// Which matter list this caller reads, from their tier.
#[server]
pub async fn matter_list_kind() -> Result<MatterListKind, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    Ok(match role {
        ViewerRole::Owner | ViewerRole::Admin | ViewerRole::Lawyer => MatterListKind::Firm,
        ViewerRole::Clerk => MatterListKind::Clerk,
        ViewerRole::Client => MatterListKind::Client,
    })
}

/// `/app/projects` — the matter list, through the caller\'s own lens.
#[component]
pub fn Projects() -> Element {
    let resource = use_server_future(matter_list_kind)?;
    // An unresolved tier reads as a client: the narrowest of the three, and
    // each list re-scopes its own rows anyway.
    let kind = match &*resource.read() {
        Some(Ok(kind)) => *kind,
        _ => MatterListKind::Client,
    };
    rsx! {
        match kind {
            MatterListKind::Firm => rsx! { crate::project_list::LawyerProjects {} },
            MatterListKind::Clerk => rsx! { crate::clerk::ClerkProjects {} },
            MatterListKind::Client => rsx! { crate::portal_project_list::ClientProjects {} },
        }
    }
}

/// `/app/projects/{code}` — the matter, through the caller\'s own relationship
/// to it.
#[component]
pub fn ProjectDetail() -> Element {
    let resource = use_server_future(matter_viewer_kind)?;
    // The loader answers with a viewer kind, not a view, so the not-found
    // title has nowhere to ride along; it asks the brand seam directly.
    let firm = use_server_future(crate::app_chrome::firm_name)?;
    let firm_name = match &*firm.read() {
        Some(Ok(name)) => name.clone(),
        _ => String::new(),
    };
    let kind = match &*resource.read() {
        Some(Ok(kind)) => *kind,
        // A failed resolution is not a reason to render something; it is a
        // reason to render nothing.
        _ => MatterViewerKind::None,
    };
    rsx! {
        match kind {
            MatterViewerKind::Lawyer | MatterViewerKind::LawyerDri => rsx! {
                crate::lawyer_project_detail::LawyerProjectDetail {}
            },
            MatterViewerKind::Client | MatterViewerKind::ClientDri => rsx! {
                crate::portal_project_detail::ClientProjectDetail {}
            },
            MatterViewerKind::Clerk => rsx! {
                crate::clerk::ClerkProjectDetail {}
            },
            MatterViewerKind::AdminUnassigned => rsx! {
                crate::admin_unassigned_project_detail::AdminUnassignedProjectDetail {}
            },
            // Nobody to this matter. The `404` status is committed by the
            // loader; a matter that does not exist and one the caller may not
            // see are deliberately the same response.
            MatterViewerKind::None => rsx! {
                main { id: "matter-not-found", class: "nav-theme",
                    document::Title { "{firm_name} | Not found" }
                    h1 { "Not found" }
                    p { "No project is available at this address." }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{serves, MatterTab, MatterViewerKind};

    #[test]
    fn each_rendering_serves_overview_and_only_its_own_sections() {
        use MatterViewerKind as K;
        let served = |kind| -> Vec<MatterTab> {
            std::iter::once(MatterTab::Overview)
                .chain(MatterTab::ROUTED)
                .filter(|tab| serves(kind, *tab))
                .collect()
        };
        let workbench: Vec<MatterTab> = std::iter::once(MatterTab::Overview)
            .chain(MatterTab::WORKBENCH)
            .collect();
        assert_eq!(served(K::Lawyer), workbench);
        assert_eq!(served(K::LawyerDri), workbench);
        assert_eq!(
            served(K::ClientDri),
            [
                MatterTab::Overview,
                MatterTab::Onboarding,
                MatterTab::Billing,
                MatterTab::Documents,
                MatterTab::Testimonial,
                MatterTab::Timeline,
                MatterTab::Fields
            ]
        );
        assert_eq!(
            served(K::Client),
            [
                MatterTab::Overview,
                MatterTab::Onboarding,
                MatterTab::Billing,
                MatterTab::Documents,
                MatterTab::Timeline,
                MatterTab::Fields
            ]
        );
        assert_eq!(
            served(K::Clerk),
            [MatterTab::Overview, MatterTab::Onboarding]
        );
        assert_eq!(
            served(K::AdminUnassigned),
            [
                MatterTab::Overview,
                MatterTab::Onboarding,
                MatterTab::Participants
            ]
        );
        assert!(served(K::None).is_empty());
    }
}

#[cfg(all(test, feature = "server"))]
mod server_tests {
    use super::{matter_list_kind, MatterListKind};
    use crate::people::ViewerRole;
    use crate::workspace_agenda::server_harness::serve;
    use store::application_store::ApplicationStore;

    #[tokio::test]
    async fn each_tier_reads_its_own_matter_list() {
        for (role, expected) in [
            (ViewerRole::Owner, MatterListKind::Firm),
            (ViewerRole::Admin, MatterListKind::Firm),
            (ViewerRole::Lawyer, MatterListKind::Firm),
            (ViewerRole::Clerk, MatterListKind::Clerk),
            (ViewerRole::Client, MatterListKind::Client),
        ] {
            let kind = serve(
                role,
                None,
                "",
                ApplicationStore::uninitialized(),
                matter_list_kind(),
            )
            .await
            .unwrap();
            assert!(kind == expected, "{role:?}");
        }
    }

    /// An address that names no matter, and one naming a matter that does not exist, answer alike; an unreadable
    /// matter table is an error, never "not found".
    #[tokio::test]
    async fn an_unknown_matter_is_nobodys_and_an_unreadable_one_is_an_error() {
        use super::{matter_viewer_kind, MatterViewerKind};
        use crate::workspace_agenda::server_harness::serve_at;
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, owner) =
                store::test_support::seed_firm_with_new_brand(&db, "matter-surface").await;
            let matter =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Surface matter").await;
            let kind = |query: String| {
                let db = db.clone();
                async move {
                    let uri = format!("/portal{query}");
                    serve_at(
                        &uri,
                        (),
                        ViewerRole::Owner,
                        Some(owner),
                        db,
                        matter_viewer_kind(),
                    )
                    .await
                }
            };
            for query in ["", "?as=client&of=no-such-matter"] {
                assert_eq!(kind(query.into()).await.unwrap(), MatterViewerKind::None);
            }
            let own = format!("?as=client&of={}", matter.code);
            for table in ["person_project_role", "project"] {
                store::test_support::hide_table(&pg, table).await;
                assert!(kind(own.clone()).await.is_err());
                store::test_support::restore_table(&pg, table).await;
            }
        })
        .await;
    }

    /// The matter page answers each reader by their own row on the matter, and a section their page lacks is missing.
    #[tokio::test]
    async fn each_reader_gets_the_rendering_their_row_on_the_matter_names() {
        use super::{matter_viewer_kind, MatterViewerKind};
        use crate::workspace_agenda::server_harness::serve_route;
        use store::persons::Role;
        use store::projects::DriSide;
        store::test_support::with_native_application_fixture(|db, _| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "matter-readers").await;
            let matter =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Readers matter").await;
            let mut people = Vec::<uuid::Uuid>::new();
            for (name, role) in [
                ("lead", Role::Lawyer),
                ("second", Role::Lawyer),
                ("clerk", Role::Clerk),
                ("client-lead", Role::Client),
                ("client-second", Role::Client),
                ("stranger", Role::Lawyer),
            ] {
                let person = store::persons::NewPerson::with_role(
                    format!("Synthetic {name}"),
                    format!("readers-{name}@example.com"),
                    role,
                );
                people.push(store::persons::create(&db, &person).await.unwrap().id);
            }
            let [lead, second, clerk, client_lead, client_second, stranger] =
                people.try_into().unwrap();
            for (person, side) in [(lead, DriSide::Lawyer), (client_lead, DriSide::Client)] {
                store::projects::designate_dri(&db, matter.id, person, side)
                    .await
                    .unwrap();
            }
            for (person, participation) in [
                (second, "lawyer"),
                (clerk, "clerk"),
                (client_second, "client"),
            ] {
                store::projects::add_participation(&db, matter.id, person, participation)
                    .await
                    .unwrap();
            }
            for (person, role, section, expected) in [
                (lead, ViewerRole::Lawyer, "", MatterViewerKind::LawyerDri),
                (second, ViewerRole::Lawyer, "", MatterViewerKind::Lawyer),
                (clerk, ViewerRole::Clerk, "", MatterViewerKind::Clerk),
                (
                    client_lead,
                    ViewerRole::Client,
                    "",
                    MatterViewerKind::ClientDri,
                ),
                (
                    client_second,
                    ViewerRole::Client,
                    "",
                    MatterViewerKind::Client,
                ),
                (
                    admin,
                    ViewerRole::Admin,
                    "",
                    MatterViewerKind::AdminUnassigned,
                ),
                (stranger, ViewerRole::Lawyer, "", MatterViewerKind::None),
                (
                    client_second,
                    ViewerRole::Client,
                    "/testimonial",
                    MatterViewerKind::None,
                ),
            ] {
                let uri = format!("/app/projects/{}{section}", matter.code);
                let route = format!("/app/projects/{{code}}{section}");
                let read = matter_viewer_kind();
                let kind = serve_route((&route, &uri), role, Some(person), db.clone(), read);
                assert_eq!(kind.await.unwrap(), expected, "{role:?} {section}");
            }
            // The portal landing previews a matter only on the matter's own Brand; this request is on another.
            let query = format!("as=client&of={}", matter.code);
            let own_page = format!("/app/projects/{}", matter.code);
            for (path, expected) in [
                ("/portal", MatterViewerKind::None),
                (own_page.as_str(), MatterViewerKind::Client),
            ] {
                let uri = format!("{path}?{query}");
                let route = path.replace(&matter.code, "{code}");
                let read = matter_viewer_kind();
                let kind = serve_route(
                    (&route, &uri),
                    ViewerRole::Lawyer,
                    Some(lead),
                    db.clone(),
                    read,
                );
                assert_eq!(kind.await.unwrap(), expected, "{path}");
            }
        })
        .await;
    }
}
