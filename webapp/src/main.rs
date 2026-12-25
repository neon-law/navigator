//! Client entry point for the wasm bundle.
//!
//! `dx` compiles this binary to `wasm32-unknown-unknown` with the `web`
//! feature. Dedicated pages select their server-rendered roots by route and DOM marker;
//! other routes retain [`webapp::App`]. The `portal` crate links `webapp` as a library, so with no
//! platform feature selected (the workspace default) `main` is intentionally
//! empty and `cargo build --workspace` stays green.

fn main() {
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    {
        // This public site uses ordinary links and forms, with a standalone
        // script for its interactive presentation.
        if web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id("guieb-shook-website"))
            .is_some()
        {
            return;
        }
        // Hydration must launch the same root used by the server's home router.
        let is_design = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id("design"))
            .is_some();
        let is_firm_move = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id("firm-move"))
            .is_some();
        let is_matter_page = web_sys::window().is_some_and(|window| {
            let path = window.location().pathname().unwrap_or_default();
            let has_root = window.document().is_some_and(|document| {
                document
                    .query_selector("[data-matter-page-root=\"true\"]")
                    .ok()
                    .flatten()
                    .is_some()
            });
            private_matter_page_root(&path, has_root)
        });
        let is_intake_review = web_sys::window().is_some_and(|window| {
            let path = window.location().pathname().unwrap_or_default();
            let has_root = window
                .document()
                .is_some_and(|document| document.get_element_by_id("intake-review").is_some());
            intake_review_root(&path, has_root)
        });
        let is_personal_chart = web_sys::window().is_some_and(|window| {
            let path = window.location().pathname().unwrap_or_default();
            let rendered = window
                .document()
                .is_some_and(|document| document.get_element_by_id("personal-chart").is_some());
            personal_chart_root(&path, rendered)
        });
        let inbox = web_sys::window()
            .and_then(|window| inbox_root(&window.location().pathname().unwrap_or_default()));
        // Every SSR route already supplies its head. Preserve it during
        // hydration: dynamic document scripts are rejected by the nonce CSP.
        let workspace = web_sys::window().and_then(|window| {
            let path = window.location().pathname().ok()?;
            let document = window.document()?;
            if (path == webapp::client_preview::PORTAL_PATH
                || path.starts_with("/app/projects/")
                || path.starts_with("/portal/projects/"))
                && document
                    .query_selector(":is(main, div):is(#lawyer-project, #portal-project, #clerk-project-detail, #admin-unassigned-project, #matter-not-found)")
                    .ok()
                    .flatten()
                    .is_some()
            {
                return Some(webapp::matter_surface::ProjectDetail as fn() -> dioxus::prelude::Element);
            }
            let rendered = matches!(path.as_str(), "/app/projects" | "/portal/projects") || document.get_element_by_id("workspace-main").is_some();
            workspace_root(&path, rendered)
        });
        let root = if let Some(root) = workspace {
            root
        } else if is_design {
            webapp::design::DesignGallery
        } else if is_firm_move {
            webapp::firm_move::MoveBrand
        } else if is_intake_review {
            webapp::intake_review::IntakeReview
        } else if is_personal_chart {
            webapp::personal_chart::PersonalChart
        } else if is_matter_page {
            webapp::sections::page::MatterPage
        } else if inbox == Some(InboxRoot::Firm) {
            webapp::inbox::OwnerInbox
        } else if inbox == Some(InboxRoot::FirmThread) {
            webapp::inbox::OwnerInboxThread
        } else if inbox == Some(InboxRoot::Project) {
            webapp::inbox::ProjectInbox
        } else if inbox == Some(InboxRoot::ProjectThread) {
            webapp::inbox::ProjectInboxThread
        } else if let Some(root) = browser_fallback_root() {
            root
        } else {
            return;
        };
        dioxus::LaunchBuilder::web()
            .with_context_provider(|| {
                Box::new(std::rc::Rc::new(
                    dioxus_fullstack_core::document::FullstackWebDocument::from(
                        dioxus::document::NoOpDocument,
                    ),
                )
                    as std::rc::Rc<dyn dioxus::document::Document>)
            })
            .launch(root);
    }
}

#[cfg(all(feature = "web", target_arch = "wasm32"))]
fn browser_fallback_root() -> Option<fn() -> dioxus::prelude::Element> {
    let window = web_sys::window()?;
    let path = window.location().pathname().ok()?;
    let interactive_home = window
        .document()
        .and_then(|document| document.get_element_by_id(webapp::home::COMPLIANCE_HOME_ID))
        .is_some();
    fallback_root(&path, interactive_home)
}

/// Authenticated routes without a client entry keep their server-rendered document.
#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
fn fallback_root(path: &str, interactive_home: bool) -> Option<fn() -> dioxus::prelude::Element> {
    if path == "/" && interactive_home {
        return Some(webapp::home::HomePageEntry);
    }
    (!matches!(path, "/app" | "/portal")
        && !path.starts_with("/app/")
        && !path.starts_with("/portal/"))
    .then_some(webapp::App)
}

/// Resume the same Dioxus component that rendered the authenticated workspace.
#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
fn workspace_root(path: &str, rendered: bool) -> Option<fn() -> dioxus::prelude::Element> {
    use webapp::{billing_dashboard, workspace_agenda, workspace_documents};
    if !rendered {
        return None;
    }
    Some(match path {
        "/app/projects" | "/portal/projects" => webapp::matter_surface::Projects,
        path if webapp::client_workspace::ClientPage::from_path(path).is_some() => {
            webapp::client_workspace::ClientWorkspacePage
        }
        "/app/home" => workspace_agenda::WorkspaceHome,
        "/app/calendar" => workspace_agenda::WorkspaceCalendar,
        "/app/deadlines" => workspace_agenda::WorkspaceDeadlines,
        "/app/tasks" => workspace_agenda::WorkspaceTasks,
        workspace_documents::DOCUMENTS => workspace_documents::Documents,
        webapp::workspace_contacts::CONTACTS => webapp::workspace_contacts::Contacts,
        path if path
            .strip_prefix("/app/contacts/")
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()) =>
        {
            webapp::contact_profile::ContactProfile
        }
        webapp::lawyer_dashboard::reports::PATH => webapp::lawyer_dashboard::reports::Reports,
        billing_dashboard::PATH => billing_dashboard::BillingDashboard,
        webapp::billing_pages::MATTERS_PATH => webapp::billing_pages::BillingMatters,
        webapp::billing_pages::INVOICES_PATH => webapp::billing_pages::BillingInvoices,
        webapp::billing_pages::REPORTS_PATH => webapp::billing_pages::BillingReports,
        webapp::billing_pages::SETTINGS_PATH => webapp::billing_pages::BillingSettings,
        webapp::billing_pages::RATES_PATH => webapp::billing_pages::BillingRates,
        _ => return None,
    })
}

/// Hydrate the signed-in chart page where its SSR root is present.
#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
fn personal_chart_root(path: &str, rendered: bool) -> bool {
    use webapp::personal_chart::{PERSONAL_CHART_PATH, VESTA_CHART_PATH};
    rendered && matches!(path, VESTA_CHART_PATH | PERSONAL_CHART_PATH)
}

/// Hydrate a notation review only where its server-rendered root is present.
#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
fn intake_review_root(path: &str, has_root: bool) -> bool {
    has_root
        && path
            .strip_prefix("/app/lawyer/notations/")
            .and_then(|tail| tail.strip_suffix("/review"))
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

/// Inbox lists and full conversations each hydrate the root rendered by SSR.
#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InboxRoot {
    Firm,
    FirmThread,
    Project,
    ProjectThread,
}

#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
fn inbox_root(path: &str) -> Option<InboxRoot> {
    for base in [webapp::inbox::INBOX_PATH, webapp::inbox::OWNER_INBOX_PATH] {
        if path == base {
            return Some(InboxRoot::Firm);
        }
        if path
            .strip_prefix(base)
            .and_then(|tail| tail.strip_prefix('/'))
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
        {
            return Some(InboxRoot::FirmThread);
        }
    }
    let (code, route) = path.strip_prefix("/app/projects/")?.split_once('/')?;
    if code.is_empty() {
        return None;
    }
    if route == "inbox" {
        return Some(InboxRoot::Project);
    }
    route
        .strip_prefix("inbox/")
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
        .map(|_| InboxRoot::ProjectThread)
}

// The SSR marker belongs to the dedicated root, not to a glossary term or nested section.
#[cfg(any(test, all(feature = "web", target_arch = "wasm32")))]
fn private_matter_page_root(path: &str, has_root: bool) -> bool {
    has_root
        && path
            .strip_prefix("/app/projects/")
            .or_else(|| path.strip_prefix("/portal/projects/"))
            .is_some_and(|tail| {
                tail.split_once('/').is_some_and(|(code, slug)| {
                    !code.is_empty() && !slug.is_empty() && !slug.contains('/')
                })
            })
}

#[cfg(test)]
mod tests {
    use super::{inbox_root, intake_review_root, private_matter_page_root, InboxRoot};

    /// A native build has nothing to launch.
    #[test]
    fn a_native_build_starts_nothing() {
        super::main();
    }

    #[test]
    fn a_contact_page_resumes_only_at_a_contacts_own_address() {
        let contact = format!("/app/contacts/{}", uuid::Uuid::nil());
        assert!(super::workspace_root(&contact, true).is_some());
        assert!(super::workspace_root("/app/contacts/someone", true).is_none());
    }

    #[test]
    fn authenticated_server_rendered_pages_do_not_mount_the_demo() {
        for path in [
            "/app",
            "/app/team",
            "/app/projects/synthetic/unknown",
            "/portal",
        ] {
            assert!(super::fallback_root(path, false).is_none());
        }
        for path in ["/dioxus-demo", "/world", "/notations/sample"] {
            assert!(super::fallback_root(path, false).is_some());
        }
    }

    #[test]
    fn only_an_interactive_home_hydrates_the_home_component() {
        let root = super::fallback_root("/", true).unwrap();
        assert!(std::ptr::fn_addr_eq(
            root,
            webapp::home::HomePageEntry as fn() -> dioxus::prelude::Element,
        ));
        assert!(std::ptr::fn_addr_eq(
            super::fallback_root("/", false).unwrap(),
            webapp::App as fn() -> dioxus::prelude::Element,
        ));
        assert!(super::fallback_root("/portal/profile", true).is_none());
    }

    #[test]
    fn both_personal_chart_urls_hydrate_their_signed_in_page() {
        for path in ["/me", "/app/chart"] {
            assert!(super::personal_chart_root(path, true));
            assert!(!super::personal_chart_root(path, false));
        }
        assert!(!super::personal_chart_root("/world", true));
    }

    #[test]
    fn projects_hydrate_the_role_dispatcher_that_rendered_the_list() {
        let root = super::workspace_root("/app/projects", true).unwrap();
        assert!(std::ptr::fn_addr_eq(
            root,
            webapp::matter_surface::Projects as fn() -> dioxus::prelude::Element,
        ));
    }

    #[test]
    fn workspace_hydration_requires_the_authenticated_page_root() {
        for page in [
            "home",
            "calendar",
            "deadlines",
            "tasks",
            "contacts",
            "documents",
        ] {
            let path = format!("/app/{page}");
            assert!(super::workspace_root(&path, true).is_some());
            assert!(super::workspace_root(&path, false).is_none());
        }
        assert!(super::workspace_root("/app/projects/sample-estate", true).is_none());
        for path in ["/portal/projects", "/portal/client/documents"] {
            assert!(super::workspace_root(path, true).is_some());
            assert!(super::workspace_root(path, false).is_none());
        }
    }

    #[test]
    fn inbox_lists_and_conversations_hydrate_as_their_server_roots() {
        assert_eq!(inbox_root("/app/inbox"), Some(InboxRoot::Firm));
        assert_eq!(inbox_root("/app/owner/inbox"), Some(InboxRoot::Firm));
        assert_eq!(
            inbox_root("/app/projects/synthetic/inbox"),
            Some(InboxRoot::Project)
        );
        let id = "01a1b198-c04d-732c-926f-972f8588d5db";
        for base in ["/app/inbox", "/app/owner/inbox"] {
            assert_eq!(
                inbox_root(&format!("{base}/{id}")),
                Some(InboxRoot::FirmThread)
            );
        }
        assert_eq!(
            inbox_root(&format!("/app/projects/synthetic/inbox/{id}")),
            Some(InboxRoot::ProjectThread)
        );
        for path in [
            "/app/inbox/triage",
            "/app/inbox/calls",
            "/app/projects//inbox",
            "/app/projects/synthetic/inbox/not-a-conversation",
            "/app/projects/synthetic/inbox/01a1b198-c04d-732c-926f-972f8588d5db/notes",
            "/app/projects/a/b/inbox",
            "/app/team",
        ] {
            assert_eq!(inbox_root(path), None, "{path}");
        }
    }

    #[test]
    fn review_hydration_requires_its_private_notation_route_and_ssr_root() {
        let notation = uuid::Uuid::from_u128(1);
        let review = format!("/app/lawyer/notations/{notation}/review");
        assert!(intake_review_root(&review, true));
        assert!(!intake_review_root(&review, false));
        for path in [
            format!("/app/lawyer/notations/{notation}/clauses"),
            format!("/app/lawyer/notations/{notation}/review/extra"),
            format!("/app/projects/{notation}/review"),
            format!("/app/notations/{notation}/review"),
            "/app/lawyer/notations/not-a-uuid/review".to_string(),
            "/glossary/intake-review".to_string(),
        ] {
            assert!(!intake_review_root(&path, true), "{path}");
        }
    }

    #[test]
    fn matter_hydration_requires_its_dedicated_root_and_private_page_path() {
        for path in [
            "/app/projects/synthetic/reflection",
            "/app/projects/synthetic/instruments",
            "/app/projects/synthetic/unknown",
        ] {
            assert!(private_matter_page_root(path, true));
            assert!(!private_matter_page_root(path, false));
        }
        for path in [
            "/glossary",
            "/glossary#matter-page",
            "/world",
            "/app/projects",
            "/app/projects/synthetic",
            "/app/projects//reflection",
            "/app/projects/synthetic/",
            "/app/projects/synthetic/review/id",
            "/app/projects/synthetic/intake/id",
            "/app/lawyer/projects/synthetic/reflection",
        ] {
            assert!(!private_matter_page_root(path, true), "{path}");
        }
        // Existing specific one-segment roots do not carry the MatterPage marker.
        assert!(!private_matter_page_root(
            "/app/projects/synthetic/conversation",
            false
        ));
    }
}
