//! Read-only Person profile from the staff Contacts directory.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Profile {
    name: String,
    email: String,
    avatar: Option<String>,
    phones: Vec<crate::person_show::PersonPhoneView>,
    projects: Vec<(String, String)>,
    role: crate::people::ViewerRole,
}

#[server]
pub async fn load_profile() -> Result<Option<Profile>, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(profile_data())).await
}

#[cfg(feature = "server")]
async fn profile_data() -> Result<Option<Profile>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    let role = crate::admin_listing::require_lawyer().await?;
    let axum::extract::Path(id) =
        FullstackContext::extract::<axum::extract::Path<uuid::Uuid>, _>().await?;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let projects = store::project_references::shared_contact_projects(
        &db,
        crate::admin_listing::injected_person_id().await,
        crate::lawyer_dashboard::store_role(role),
        id,
    )
    .await
    .map_err(server_error)?;
    if projects.is_empty() {
        FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
        return Ok(None);
    }
    let Some(person) = store::persons::find_by_id(&db, id)
        .await
        .map_err(server_error)?
    else {
        FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
        return Ok(None);
    };
    let phones = store::person_phones::list_phones(&db, id)
        .await
        .map_err(server_error)?;
    Ok(Some(Profile {
        name: person.name,
        email: person.email,
        avatar: person
            .profile_image_url
            .map(|_| format!("/app/contacts/{id}/avatar")),
        phones: crate::person_show::phone_views(phones, person.phone.as_deref()),
        projects: projects.into_iter().map(|p| (p.code, p.name)).collect(),
        role,
    }))
}

#[component]
pub fn ContactProfile() -> Element {
    let result = use_server_future(load_profile)?;
    let result = result.read();
    let Some(Ok(Some(person))) = result.as_ref() else {
        return rsx! {
            main {
                h1 { "Contact unavailable" }
                a { href: "/app/contacts", "Back to Contacts" }
            }
        };
    };
    rsx! {
        document::Title { "{person.name} · Contacts" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        crate::components::AppNavbar {
            main_id: "workspace-main",
            destinations: crate::app_chrome::app_destinations(person.role),
        }
        main {
            id: "workspace-main",
            tabindex: "-1",
            class: "workspace-agenda nav-theme",
            a { href: "/app/contacts", "Back to Contacts" }
            header { class: "page-header",
                crate::components::Avatar {
                    name: person.name.clone(),
                    image_url: person.avatar.clone(),
                    size: 64,
                    class: "person-avatar__preview",
                }
                h1 { "{person.name}" }
            }
            if !person.email.is_empty() {
                a { href: "mailto:{person.email}", "{person.email}" }
            }
            h2 { "Phone numbers" }
            if person.phones.is_empty() {
                p { "No phone numbers on file." }
            } else {
                ul {
                    for phone in &person.phones {
                        li {
                            a { href: "tel:{phone.e164}", "{phone.e164}" }
                            if !phone.label.is_empty() {
                                " · {phone.label}"
                            }
                            if phone.is_primary {
                                " · Primary"
                            }
                        }
                    }
                }
            }
            h2 { "Shared Projects" }
            ul {
                for (code, name) in &person.projects {
                    li {
                        a { href: "/app/projects/{code}", "{name}" }
                    }
                }
            }
        }
    }
}
