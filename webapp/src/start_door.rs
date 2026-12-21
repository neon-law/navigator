//! The service start door: disclosure first, then a small confirmation form.
//!
//! The portal resolves whether a service may start and injects the copy and
//! service name. This crate only renders that decision with the shared public
//! chrome.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::PublicShell;
use crate::public_chrome::{PublicChrome, PublicFooter, PublicHeader};

/// One authorized Project that already contains this formation questionnaire.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ExistingIntake {
    #[serde(default)]
    pub can_move: bool,
    pub notation_id: String,
    pub project_name: String,
    pub href: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct FormationProjectChoice {
    pub id: String,
    pub name: String,
}

/// The service-specific decision and copy resolved by the portal route.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct StartDoorContent {
    pub service_id: String,
    pub service_name: String,
    /// The door's own path, which the confirmation form posts back to.
    #[serde(default)]
    pub action: String,
    pub disclosure: String,
    pub refusal: String,
    pub start_label: String,
    pub can_start: bool,
    #[serde(default)]
    pub existing: Vec<ExistingIntake>,
    #[serde(default)]
    pub formation_projects: Vec<FormationProjectChoice>,
    #[serde(default)]
    pub resume_label: String,
    #[serde(default)]
    pub separate_label: String,
}

/// The portal pre-layer's content injection.
#[derive(Clone, Default)]
pub struct InjectedStartDoor(pub StartDoorContent);

/// The CSRF token the portal resolved from the ordinary session cookie.
#[derive(Clone, Default)]
pub struct StartDoorCsrf(pub String);

/// Everything the page renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct StartDoorView {
    pub chrome: PublicChrome,
    pub content: StartDoorContent,
    pub csrf_token: String,
}

/// Read the route's decision and the session CSRF token.
#[server]
pub async fn start_door_view() -> Result<StartDoorView, ServerFnError> {
    let content =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<InjectedStartDoor>, _>()
            .await
            .map(|axum::Extension(content)| content.0)
            .unwrap_or_default();
    let csrf_token =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<StartDoorCsrf>, _>()
            .await
            .map(|axum::Extension(token)| token.0)
            .unwrap_or_default();
    Ok(StartDoorView {
        chrome: crate::public_chrome::firm_public_chrome_from_context().await,
        content,
        csrf_token,
    })
}

/// The route entry used by the portal's Dioxus SSR router.
#[component]
pub fn StartDoorEntry() -> Element {
    let resource = use_server_future(start_door_view)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        _ => return rsx! {},
    };
    rsx! {
        StartDoorPage {
            chrome: view.chrome,
            content: view.content,
            csrf_token: view.csrf_token,
        }
    }
}

/// The pure service start page.
#[component]
pub fn StartDoorPage(
    chrome: PublicChrome,
    content: StartDoorContent,
    csrf_token: String,
) -> Element {
    let header = rsx! {
        PublicHeader { chrome: chrome.clone() }
    };
    let footer = rsx! { PublicFooter { chrome: chrome.clone() } };
    rsx! {
        document::Title { "{chrome.brand_name} | {content.service_name}" }
        PublicShell { header, footer,
            article { class: "start-door",
                h1 { "{content.service_name}" }
                p { class: "start-door__disclosure", "{content.disclosure}" }
                for intake in &content.existing {
                    p {
                        a { href: "{intake.href}", "{content.resume_label} · {intake.project_name}" }
                    }
                    if intake.can_move {
                        form { method: "post", action: "{content.action}",
                            input { r#type: "hidden", name: "_csrf", value: "{csrf_token}" }
                            button { class: "nav-btn", r#type: "submit", name: "move_formation", value: "{intake.notation_id}", "Move this formation to its own matter" }
                        }
                    }
                }
                if content.can_start {
                    form { method: "post", action: "{content.action}",
                        input { type: "hidden", name: "_csrf", value: "{csrf_token}" }
                        if let Some(latest) = content.existing.first() {
                            input { type: "hidden", name: "seen_notation", value: "{latest.notation_id}" }
                        }
                        button { class: "nav-btn nav-btn--primary", r#type: "submit",
                            if !content.existing.is_empty() {
                                "{content.separate_label}"
                            } else if !content.formation_projects.is_empty() {
                                "Start in my personal matter"
                            } else {
                                "{content.start_label}"
                            }
                        }
                    }
                } else if content.formation_projects.is_empty() {
                    p { class: "start-door__refusal", role: "alert", "{content.refusal}" }
                }
                if !content.formation_projects.is_empty() {
                    form { method: "post", action: "{content.action}",
                        input { r#type: "hidden", name: "_csrf", value: "{csrf_token}" }
                        label { r#for: "formation-project", "Client matter" }
                        select { class: "nav-select", id: "formation-project", name: "formation_project", required: true,
                            option { value: "", "Choose a matter" }
                            for project in &content.formation_projects {
                                option { value: "{project.id}", "{project.name}" }
                            }
                        }
                        button { class: "nav-btn nav-btn--primary", r#type: "submit", "Start Nevada LLC questionnaire" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "server")]
    #[tokio::test]
    async fn the_door_view_reads_its_decision_and_session_token() {
        let content = StartDoorContent {
            service_name: "Sample service".to_owned(),
            ..StartDoorContent::default()
        };
        let injected = content.clone();
        let view = crate::public_chrome::in_public_request(
            move |extensions| {
                extensions.insert(InjectedStartDoor(injected));
                extensions.insert(StartDoorCsrf("csrf-example".to_owned()));
            },
            start_door_view(),
        )
        .await
        .expect("the injected view resolves");
        assert_eq!(view.chrome.brand_name, "Example Firm");
        assert_eq!(view.csrf_token, "csrf-example");
        assert!(view.content == content);
        let bare = crate::public_chrome::in_public_request(|_| {}, start_door_view())
            .await
            .expect("a route without the extensions still resolves");
        assert!(bare.content == StartDoorContent::default());
        assert!(bare.csrf_token.is_empty());
    }

    fn chrome() -> PublicChrome {
        PublicChrome {
            brand_name: "Neon Law".into(),
            ..PublicChrome::default()
        }
    }

    fn render(content: StartDoorContent) -> String {
        let mut dom = VirtualDom::new_with_props(
            StartDoorPage,
            StartDoorPageProps {
                chrome: chrome(),
                content,
                csrf_token: "csrf".into(),
            },
        );
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    #[test]
    fn configured_service_shows_disclosure_and_start_form() {
        let html = render(StartDoorContent {
            service_id: "llc-file".into(),
            service_name: "Start a company".into(),
            action: "/start/llc-file".into(),
            disclosure: "Disclosure copy".into(),
            refusal: "Refusal copy".into(),
            start_label: "Start".into(),
            can_start: true,
            ..Default::default()
        });
        assert!(html.contains("Disclosure copy"), "{html}");
        assert!(html.contains("action=\"/start/llc-file\""), "{html}");
        assert!(html.contains("name=\"_csrf\""), "{html}");
        assert!(html.contains(">Start<"), "{html}");
        assert!(!html.contains("Refusal copy"), "{html}");
    }

    #[test]
    fn returning_client_can_resume_or_confirm_a_separate_formation() {
        let html = render(StartDoorContent {
            can_start: true,
            resume_label: "Resume".into(),
            separate_label: "Start another LLC".into(),
            existing: vec![ExistingIntake {
                can_move: true,
                notation_id: "one".into(),
                project_name: "First LLC".into(),
                href: "/app/projects/abc/intake/one".into(),
            }],
            formation_projects: vec![FormationProjectChoice {
                id: "project-id".into(),
                name: "Example Project".into(),
            }],
            ..Default::default()
        });
        assert!(html.contains("href=\"/app/projects/abc/intake/one\""));
        assert!(html.contains("First LLC"));
        assert!(html.contains("name=\"seen_notation\""));
        assert!(html.contains("Start another LLC"));
        assert!(!html.contains("Start in my personal matter"));
    }

    #[test]
    fn unavailable_service_shows_refusal_without_a_form() {
        let html = render(StartDoorContent {
            service_id: "llc-file".into(),
            service_name: "Start a company".into(),
            action: "/start/llc-file".into(),
            disclosure: "Disclosure copy".into(),
            refusal: "Refusal copy".into(),
            start_label: "Start".into(),
            can_start: false,
            ..Default::default()
        });
        assert!(html.contains("Refusal copy"), "{html}");
        assert!(!html.contains("<form"), "{html}");
    }

    #[test]
    fn formation_project_picker_posts_to_the_selected_template_door() {
        let html = render(StartDoorContent {
            action: "/notations/nevada-llc-formation/start".into(),
            can_start: true,
            formation_projects: vec![FormationProjectChoice {
                id: "project-id".into(),
                name: "Example Project".into(),
            }],
            ..Default::default()
        });
        assert!(html.contains("action=\"/notations/nevada-llc-formation/start\""));
        assert!(html.contains("name=\"formation_project\""));
        assert!(html.contains("value=\"project-id\">Example Project"));
        assert!(html.contains("Start in my personal matter"));
    }
}
