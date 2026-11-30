//! Firm-side contacts and filed documents grouped by participating Project.
use dioxus::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

pub const CONTACTS: &str = "/app/contacts";
pub const DOCUMENTS: &str = "/app/documents";

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Contact {
    person_id: Option<Uuid>,
    name: String,
    role: String,
    email: Option<String>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Default)]
struct Folder {
    children: BTreeMap<String, Folder>,
    files: Vec<(String, String)>,
}
impl Folder {
    #[cfg(any(feature = "server", test))]
    fn insert(&mut self, path: &str, href: String) {
        let mut parts = path.split('/').filter(|p| !p.is_empty()).peekable();
        let mut folder = self;
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                folder.files.push((part.to_owned(), href));
                return;
            }
            folder = folder.children.entry(part.to_owned()).or_default();
        }
    }
}
fn folder_body(folder: &Folder, expanded: bool) -> Element {
    rsx! {
        for (name, child) in &folder.children {
            details { class: "workspace-folder", open: expanded, summary { "{name}" } {folder_body(child, expanded)} }
        }
        for (name, href) in &folder.files { a { class: "workspace-file", href: "{href}", "{name}" } }
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Matter {
    name: String,
    code: String,
    contacts: Vec<Contact>,
    folder: Folder,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Directory {
    counts: crate::workspace_agenda::Counts,
    role: crate::people::ViewerRole,
    logo: Option<crate::components::AppLogo>,
    firms: Vec<(Uuid, String)>,
    firm: Option<Uuid>,
    matters: Vec<Matter>,
    project: Option<String>,
    term: String,
}

#[cfg(feature = "server")]
async fn contacts(
    db: &store::application_store::ApplicationStore,
    project: Uuid,
) -> Result<Vec<Contact>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use store::relationships::Endpoint;
    let mut people = Vec::new();
    let mut entities = Vec::new();
    for p in store::projects::participations_for_project(db, project)
        .await
        .map_err(server_error)?
    {
        people.push((p.person_id, p.participation));
    }
    for r in store::project_references::for_project(db, project)
        .await
        .map_err(server_error)?
    {
        match r.party.kind {
            Endpoint::Person => people.push((r.party.id, r.reason)),
            Endpoint::Entity => entities.push((r.party.id, r.reason)),
        }
    }
    let person_ids: Vec<_> = people.iter().map(|(id, _)| *id).collect();
    let entity_ids: Vec<_> = entities.iter().map(|(id, _)| *id).collect();
    let names: BTreeMap<_, _> = store::persons::find_by_ids(db, &person_ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|p| (p.id, (p.name, p.email)))
        .collect();
    let organizations: BTreeMap<_, _> = store::entities::find_by_ids(db, &entity_ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|e| (e.id, e.name))
        .collect();
    let mut rows: Vec<_> = people
        .into_iter()
        .filter_map(|(id, role)| {
            let (name, email) = names.get(&id)?;
            Some(Contact {
                person_id: Some(id),
                name: name.clone(),
                email: Some(email.clone()),
                role,
            })
        })
        .collect();
    rows.extend(entities.into_iter().filter_map(|(id, role)| {
        Some(Contact {
            person_id: None,
            name: organizations.get(&id)?.clone(),
            email: None,
            role,
        })
    }));
    rows.sort_by(|a, b| (&a.name, &a.role).cmp(&(&b.name, &b.role)));
    Ok(rows)
}

#[server]
pub async fn load_directory(documents: bool) -> Result<Directory, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(load_directory_data(documents))).await
}

#[cfg(feature = "server")]
async fn load_directory_data(documents: bool) -> Result<Directory, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    #[derive(Deserialize)]
    struct Filter {
        project: Option<String>,
        term: Option<String>,
    }
    let db = consume_context::<store::application_store::ApplicationStore>();
    let scope = crate::workspace_agenda::project_scope(&db).await?;
    let counts = crate::workspace_agenda::workspace_counts(&scope.projects).await?;
    let axum::extract::Query(filter) =
        FullstackContext::extract::<axum::extract::Query<Filter>, _>().await?;
    let term = filter.term.unwrap_or_default().trim().to_lowercase();
    let mut matters = Vec::new();
    for project in scope
        .projects
        .into_iter()
        .filter(|p| filter.project.as_ref().is_none_or(|code| code == &p.code))
    {
        let mut folder = Folder::default();
        let mut roster = Vec::new();
        let matter_matches = project.code.to_lowercase().contains(&term)
            || project.name.to_lowercase().contains(&term);
        let mut found_file = false;
        if documents {
            use store::document_pointers::MatterFolder;
            for standard in [
                MatterFolder::ClientProduction,
                MatterFolder::CorrespondenceServed,
                MatterFolder::DocketFilings,
                MatterFolder::Engagement,
                MatterFolder::WorkProduct,
            ] {
                folder.children.entry(standard.as_str().into()).or_default();
            }
            for group in store::assets::grouped_for_project(&db, project.id)
                .await
                .map_err(server_error)?
            {
                let document = group.current;
                let path = document.documents_path();
                if !path.to_lowercase().contains(&term) && !matter_matches {
                    continue;
                }
                found_file = true;
                folder.insert(
                    &path,
                    format!("/app/projects/{}/documents/{}", project.code, document.id),
                );
            }
        } else {
            roster = contacts(&db, project.id).await?;
            roster.retain(|r| {
                r.name.to_lowercase().contains(&term)
                    || r.email
                        .as_ref()
                        .is_some_and(|s| s.to_lowercase().contains(&term))
                    || matter_matches
                    || r.role.to_lowercase().contains(&term)
            });
        }
        if !matter_matches && !found_file && roster.is_empty() {
            continue;
        }
        matters.push(Matter {
            name: project.name,
            code: project.code,
            contacts: roster,
            folder,
        });
    }
    matters.sort_by(|a, b| (&a.name, &a.code).cmp(&(&b.name, &b.code)));
    Ok(Directory {
        counts,
        role: scope.role,
        logo: crate::app_chrome::app_logo_from_context().await,
        firms: scope.firms,
        firm: scope.firm,
        matters,
        project: filter.project,
        term,
    })
}

#[component]
fn DirectoryPage(documents: bool) -> Element {
    let result = use_server_future(move || load_directory(documents))?;
    let result = result.read();
    let title = if documents { "Documents" } else { "Contacts" };
    let Some(Ok(view)) = result.as_ref() else {
        return rsx! { main { h1 { "{title}" } p { role: "alert", "The directory could not be loaded." } } };
    };
    rsx! {
        document::Title { "{title} · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        crate::components::AppNavbar { main_id: "workspace-main", destinations: view.counts.destinations(view.role, view.firm, true), logo:view.logo.clone() }
        main { id: "workspace-main", tabindex: "-1", class: "workspace-agenda nav-theme",
            h1 { "{title}" }
            form { aria_label: "{title} filters", method:"get",
                label { "Firm" select { class: "nav-input", name:"firm", option {value:"","All my Firms"}
                    for (id,name) in &view.firms {option {value:"{id}",selected:view.firm==Some(*id),"{name}"}}
                }}
                if let Some(code) = &view.project { input {r#type: "hidden",name:"project",value:"{code}"} }
                label { "Search" input {class: "nav-input",r#type: "search",name:"term",value:"{view.term}"} }
                button { class: "nav-btn nav-btn--secondary","Apply" }
            }
            if view.matters.is_empty() { p { if view.term.is_empty() { "No participating matters." } else { "No matching records." } } }
            for matter in &view.matters {
                details { class: "workspace-matter", open:view.project.is_some() || !view.term.is_empty(), summary { "{matter.name}" }
                    if documents { {folder_body(&matter.folder, !view.term.is_empty())} }
                    else { for contact in &matter.contacts { p { strong { if let Some(id) = contact.person_id { a { href: "/app/contacts/{id}", "{contact.name}" } } else { "{contact.name}" } } " · {contact.role}"
                        if let Some(email) = &contact.email { " · {email}" }
                    } } }
                }
            }
        }
    }
}
#[component]
pub fn Contacts() -> Element {
    rsx! { DirectoryPage { documents:false } }
}
#[component]
pub fn Documents() -> Element {
    rsx! { DirectoryPage { documents:true } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identical_basenames_remain_in_their_own_folders() {
        let mut root = Folder::default();
        root.insert("Work Product/Review/brief.pdf", "/first".into());
        root.insert("Docket Filings/brief.pdf", "/second".into());
        assert_eq!(root.children["Docket Filings"].files[0].1, "/second");
        assert_eq!(
            root.children["Work Product"].children["Review"].files[0].1,
            "/first"
        );
    }
}
