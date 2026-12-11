//! The client workspace: the nine pages a client's sidebar lists — Home,
//! Calendar, Deadlines, Tasks, Matters, Chat, Inbox, Contacts, and Documents —
//! each scoped to one client Person, in the client's own frame.
//!
//! One lens feeds every page. A signed-in client reads their own client-side
//! matters on this host's Brand. A firm-side participant previewing a matter
//! (`?as=client&of=<code>` or `?as=client-dri&of=<code>`) reads the matter's
//! client through the same rules, narrowed to matters of that matter's Firm
//! that the reader already sees as a lawyer, so a preview never reaches past
//! the reader's own access. Each page shows only what the client lens already
//! shows on a matter page: deadlines a lawyer gave a client lead, documents
//! shared with the client, the client's own correspondence and tasks.
//!
//! [`ClientShell`] is the frame, in Navigator's own colors and GORP Serif: the
//! Firm's name and logo, static; the nine destinations; no New menu, timer, or
//! firm switcher. A preview adds who it reads as, a way back, and the banner
//! saying the visit is logged.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::client_preview::ClientPreview;

/// One page of the client workspace.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientPage {
    #[default]
    Home,
    Calendar,
    Deadlines,
    Tasks,
    Matters,
    Chat,
    Inbox,
    Contacts,
    Documents,
}

impl ClientPage {
    /// The sidebar's order.
    pub const ALL: [Self; 9] = [
        Self::Home,
        Self::Calendar,
        Self::Deadlines,
        Self::Tasks,
        Self::Matters,
        Self::Chat,
        Self::Inbox,
        Self::Contacts,
        Self::Documents,
    ];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Calendar => "Calendar",
            Self::Deadlines => "Deadlines",
            Self::Tasks => "Tasks",
            Self::Matters => "Matters",
            Self::Chat => "Chat",
            Self::Inbox => "Inbox",
            Self::Contacts => "Contacts",
            Self::Documents => "Documents",
        }
    }

    /// The page's address.
    #[must_use]
    pub fn path(self) -> &'static str {
        match self {
            Self::Home => "/app/client/home",
            Self::Calendar => "/app/client/calendar",
            Self::Deadlines => "/app/client/deadlines",
            Self::Tasks => "/app/client/tasks",
            Self::Matters => "/app/client/matters",
            Self::Chat => "/app/client/chat",
            Self::Inbox => "/app/client/inbox",
            Self::Contacts => "/app/client/contacts",
            Self::Documents => "/app/client/documents",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Home => "home",
            Self::Calendar => "cal",
            Self::Deadlines => "flag",
            Self::Tasks => "tasks",
            Self::Matters => "brief",
            Self::Chat => "chat",
            Self::Inbox => "inbox",
            Self::Contacts => "users",
            Self::Documents => "folder",
        }
    }

    /// The page an address names.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|page| page.path() == path)
    }
}

/// `page`'s address under `preview` of matter `of`, or its plain address for
/// the client themself.
#[must_use]
pub fn page_href(page: ClientPage, preview: Option<ClientPreview>, of: &str) -> String {
    preview.map_or_else(
        || page.path().to_string(),
        |preview| preview.href_of(page.path(), of),
    )
}

/// A matter's client page under the same lens.
#[must_use]
pub fn matter_href(code: &str, preview: Option<ClientPreview>) -> String {
    let path = format!("/app/projects/{code}");
    preview.map_or_else(|| path.clone(), |preview| preview.href_of(&path, code))
}

/// The client's frame. `active` is the sidebar entry to mark; `here` is the
/// current page's address without the preview's query, for the switch between
/// the two previews; `of` is the previewed matter's code.
#[component]
pub fn ClientShell(
    preview: Option<ClientPreview>,
    of: String,
    here: String,
    active: ClientPage,
    logo: Option<crate::components::AppLogo>,
    firm_name: String,
    children: Element,
) -> Element {
    let name = logo
        .as_ref()
        .map(|logo| logo.brand_name.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or(firm_name);
    let src = logo.map(|logo| logo.src).filter(|src| !src.is_empty());
    rsx! {
        document::Stylesheet { href: crate::redesign::STYLESHEET_HREF }
        document::Stylesheet { href: crate::redesign::APP_STYLESHEET_HREF }
        // The client's own `/` palette and `?` help; a preview reader keeps their own.
        if preview.is_none() { crate::keyboard::ShortcutHost {} }
        a { class: "workspace-skip", href: "#workspace-main", "Skip to main content" }
        div { class: if preview.is_some() { "shell client-shell client-preview" } else { "shell client-shell" },
            id: "shell",
            "data-preview": preview.map(ClientPreview::slug),
            aside { class: "sidebar", "aria-label": "Client view",
                div { class: "logo firm-mark",
                    if let Some(src) = src { img { class: "ws-badge", src: "{src}", alt: "" } }
                    b { "{name}" }
                }
                if let Some(preview) = preview {
                    div { class: "preview-as",
                        span { class: "label", "Viewing as" }
                        b { "{preview.label()}" }
                        a { href: "{preview.other().href_of(&here, &of)}", "Switch to {preview.other().label()}" }
                    }
                }
                nav { class: "nav", "aria-label": "Client sidebar",
                    for page in ClientPage::ALL {
                        a { class: if page == active { "active" } else { "" },
                            href: "{page_href(page, preview, &of)}",
                            "aria-current": if page == active { "page" },
                            {crate::redesign::ic(page.icon())}
                            "{page.label()}"
                        }
                    }
                }
                if preview.is_some() {
                    a { class: "preview-exit", href: "/app/projects/{of}", "Back to lawyer view" }
                } else {
                    nav { class: "client-account", "aria-label": "Account",
                        a { href: crate::app_chrome::APP_PROFILE_HREF, "Profile" }
                        a { href: crate::app_chrome::APP_SIGN_OUT_HREF, "Sign out" }
                    }
                }
            }
            div { class: "main",
                if let Some(preview) = preview {
                    p { class: "preview-banner", role: "status",
                        "Viewing as the {preview.label()} — read-only. This visit is logged."
                    }
                }
                main { class: "content", id: "workspace-main", tabindex: "-1", {children} }
            }
        }
    }
}

/// A matter the client is on.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterLine {
    pub code: String,
    pub name: String,
    pub status: String,
}

/// A dated item: a deadline the firm shared with the client, or one of the
/// client's tasks.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatedLine {
    pub matter: String,
    pub code: String,
    pub title: String,
    /// `yyyy-mm-dd`, empty when unknown.
    pub date: String,
    pub time: String,
    pub state: String,
    pub overdue: bool,
}

/// One of the client's conversations with the firm.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationLine {
    pub subject: String,
    pub channel: String,
    pub matter: String,
    pub updated: String,
    pub unread: bool,
}

/// A person on the firm side of the client's matters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactLine {
    pub name: String,
    pub email: String,
    pub role: String,
    pub matters: Vec<String>,
}

/// A matter's booking page, named for its lawyer DRI when it has one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Booking {
    pub matter: String,
    /// The lawyer DRI's name; empty when the matter has none.
    pub lawyer: String,
    pub url: String,
}

impl Booking {
    fn label(&self) -> String {
        if self.lawyer.is_empty() {
            format!("Book time about {}", self.matter)
        } else {
            format!("Book time with {}", self.lawyer)
        }
    }
}

/// A document the firm shared with the client.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentLine {
    pub matter: String,
    pub code: String,
    pub id: String,
    pub path: String,
}

/// Everything one client page renders.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientWorkspace {
    pub page: ClientPage,
    pub preview: Option<ClientPreview>,
    /// The previewed matter's code; empty for the client themself.
    pub of: String,
    pub logo: Option<crate::components::AppLogo>,
    pub firm_name: String,
    /// The client's name; empty when the previewed matter has no client.
    pub person_name: String,
    pub matters: Vec<MatterLine>,
    pub deadlines: Vec<DatedLine>,
    pub tasks: Vec<DatedLine>,
    /// Each matter's booking page, its lawyer DRI's first.
    pub bookings: Vec<Booking>,
    pub conversations: Vec<ConversationLine>,
    pub contacts: Vec<ContactLine>,
    pub documents: Vec<DocumentLine>,
    /// The client's own Assistant Chats as `(id, title)`; never loaded for a
    /// preview, since a Person's chats are theirs alone.
    pub chats: Vec<(String, String)>,
    /// This installation's MCP endpoint, for the Claude install steps.
    pub mcp_url: String,
    /// The OAuth client Claude signs in through here; empty when unset.
    pub claude_client_id: String,
}

/// The `of` value of a raw query string: the previewed matter's code.
#[must_use]
pub fn matter_of(query: &str) -> Option<&str> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(key, value)| *key == "of" && !value.is_empty())
        .map(|(_, value)| value)
}

/// The previewed matter's client: its client DRI for a client-DRI preview;
/// otherwise its first other client-side participant, falling back to the DRI.
#[cfg(feature = "server")]
#[must_use]
pub fn previewed_client(
    preview: ClientPreview,
    rows: &[store::projects::PersonProjectRole],
) -> Option<uuid::Uuid> {
    let client_side = |row: &&store::projects::PersonProjectRole| {
        row.is_client_dri
            || store::projects::PARTICIPATION_CLIENT_SIDE.contains(&row.participation.as_str())
    };
    let dri = rows.iter().find(|row| row.is_client_dri);
    let chosen = match preview {
        ClientPreview::ClientDri => dri,
        ClientPreview::Client => rows
            .iter()
            .filter(client_side)
            .find(|row| !row.is_client_dri)
            .or(dri),
    };
    chosen.map(|row| row.person_id)
}

#[cfg(feature = "server")]
struct Scope {
    person: Option<uuid::Uuid>,
    projects: Vec<store::projects::Project>,
    preview: Option<ClientPreview>,
    of: String,
    brand: String,
}

/// Who this request reads as, and the matters it may show. `None` refuses the
/// page: a firm-side reader who is not previewing a matter they work on.
#[cfg(feature = "server")]
async fn scope(
    db: &store::application_store::ApplicationStore,
) -> Result<Option<Scope>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use crate::people::ViewerRole;
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let reader = crate::admin_listing::injected_person_id().await;
    let query = dioxus_fullstack_core::FullstackContext::extract::<axum::extract::RawQuery, _>()
        .await
        .ok()
        .and_then(|axum::extract::RawQuery(query)| query)
        .unwrap_or_default();
    let store_role = crate::lawyer_dashboard::store_role(role);
    if let (Some(requested), Some(of)) = (ClientPreview::parse(&query), matter_of(&query)) {
        let Some(matter) = store::projects::find_by_code(db, of)
            .await
            .map_err(server_error)?
        else {
            return Ok(None);
        };
        let viewer = store::access::matter_viewer(db, reader, store_role, matter.id)
            .await
            .map_err(server_error)?;
        let Some(preview) = crate::client_preview::preview_for(viewer, Some(requested)) else {
            return Ok(None);
        };
        let rows = store::projects::participations_for_project(db, matter.id)
            .await
            .map_err(server_error)?;
        let person = previewed_client(preview, &rows);
        let mut projects = match person {
            Some(person) => store::access::visible_projects_as_client(db, Some(person))
                .await
                .map_err(server_error)?,
            None => Vec::new(),
        };
        let readable: std::collections::BTreeSet<uuid::Uuid> =
            store::access::visible_projects_as_lawyer(db, reader, store_role)
                .await
                .map_err(server_error)?
                .into_iter()
                .map(|project| project.id)
                .collect();
        projects
            .retain(|project| project.firm_id == matter.firm_id && readable.contains(&project.id));
        return Ok(Some(Scope {
            person,
            projects,
            preview: Some(preview),
            of: matter.code,
            brand: matter.brand,
        }));
    }
    if role != ViewerRole::Client || reader.is_none() {
        return Ok(None);
    }
    let brand = crate::app_chrome::request_brand()
        .await
        .as_str()
        .to_string();
    let mut projects = store::access::visible_projects_as_client(db, reader)
        .await
        .map_err(server_error)?;
    projects.retain(|project| project.brand == brand);
    Ok(Some(Scope {
        person: reader,
        projects,
        preview: None,
        of: String::new(),
        brand,
    }))
}

#[server]
async fn load_client_workspace() -> Result<ClientWorkspace, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(client_workspace_data())).await
}

#[cfg(feature = "server")]
async fn client_workspace_data() -> Result<ClientWorkspace, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use dioxus_fullstack_core::FullstackContext;
    let db = consume_context::<store::application_store::ApplicationStore>();
    let page = FullstackContext::extract::<axum::http::Uri, _>()
        .await
        .ok()
        .and_then(|uri| ClientPage::from_path(uri.path()))
        .unwrap_or_default();
    let Some(scope) = scope(&db).await? else {
        FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
        return Err(ServerFnError::new("not found"));
    };
    let (logo, firm_name) =
        crate::portal_project_detail::project_brand_chrome(&db, &scope.brand).await;
    let logo = if scope.preview.is_some() {
        logo
    } else {
        crate::app_chrome::app_logo_from_context().await.or(logo)
    };
    let host = FullstackContext::extract::<axum::http::HeaderMap, _>()
        .await
        .ok()
        .and_then(|headers| {
            headers
                .get(axum::http::header::HOST)
                .and_then(|value| value.to_str().ok())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "www.neonlaw.com".into());
    let mut view = ClientWorkspace {
        mcp_url: format!("https://{host}/app/mcp"),
        claude_client_id: std::env::var("NAVIGATOR_MCP_CLAUDE_CLIENT_ID").unwrap_or_default(),
        page,
        preview: scope.preview,
        of: scope.of.clone(),
        logo,
        firm_name,
        ..ClientWorkspace::default()
    };
    let Some(person) = scope.person else {
        return Ok(view);
    };
    if let Some(found) = store::persons::find_by_id(&db, person)
        .await
        .map_err(server_error)?
    {
        view.person_name = found.name;
    }
    let projects = scope.projects;
    view.matters = projects
        .iter()
        .map(|p| MatterLine {
            code: p.code.clone(),
            name: p.name.clone(),
            status: p.status.clone(),
        })
        .collect();
    let pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    fill_dated_and_inbox(&mut view, &pg, &projects, person).await?;
    fill_people_and_files(&mut view, &db, &projects).await?;

    if view.preview.is_none() {
        let firm = store::firms::firm_id_for_brand_key(&db, &scope.brand)
            .await
            .map_err(server_error)?;
        view.chats = store::assistant_chat::list_for(&pg, person, firm)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|chat| {
                (
                    chat.id.to_string(),
                    chat.title.unwrap_or_else(|| "Untitled chat".into()),
                )
            })
            .collect();
    }
    Ok(view)
}

/// Deadlines with a client lead, the client's own tasks, and the client's own
/// conversations, across `projects`.
#[cfg(feature = "server")]
async fn fill_dated_and_inbox(
    view: &mut ClientWorkspace,
    pg: &store::postgres::PostgresDb,
    projects: &[store::projects::Project],
    person: uuid::Uuid,
) -> Result<(), ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let ids: Vec<uuid::Uuid> = projects.iter().map(|p| p.id).collect();
    let name_of = |id: uuid::Uuid| {
        projects
            .iter()
            .find(|p| p.id == id)
            .map(|p| (p.name.clone(), p.code.clone()))
            .unwrap_or_default()
    };

    // Deadlines: only those a lawyer gave a client lead, as on the matter page.
    let now = chrono::Utc::now();
    let deadlines = store::project_deadlines::list_for_projects(&ids)
        .await
        .map_err(server_error)?;
    for project in projects {
        let rows: Vec<_> = deadlines
            .iter()
            .filter(|d| d.project_id == project.id)
            .cloned()
            .collect();
        for row in crate::project_deadlines::deadline_groups(&rows, now, true).open {
            view.deadlines.push(DatedLine {
                matter: project.name.clone(),
                code: project.code.clone(),
                title: row.title,
                date: row.date,
                time: row.time,
                state: row.state,
                overdue: row.overdue,
            });
        }
    }
    view.deadlines.sort_by(|a, b| {
        (a.date.is_empty(), &a.date, &a.time).cmp(&(b.date.is_empty(), &b.date, &b.time))
    });

    let today = now.date_naive();
    view.tasks = store::tasks::list_for_projects(pg, &ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .filter(|task| task.assignee_id == Some(person))
        .map(|task| {
            let (matter, code) = name_of(task.project_id);
            let done = task.state.as_str() == "done";
            DatedLine {
                matter,
                code,
                title: task.title,
                date: task.due_on.map(|d| d.to_string()).unwrap_or_default(),
                time: String::new(),
                state: if done { "Done".into() } else { "Open".into() },
                overdue: !done && task.due_on.is_some_and(|d| d < today),
            }
        })
        .collect();

    view.conversations = store::inbox::for_person_on_projects(person, &ids)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|c| ConversationLine {
            subject: c
                .subject
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "(no subject)".into()),
            channel: c.channel,
            matter: c.project_id.map(|id| name_of(id).0).unwrap_or_default(),
            updated: c.updated_at.format("%Y-%m-%d").to_string(),
            unread: c.unread,
        })
        .collect();
    Ok(())
}

/// The firm side of each matter, each matter's booking page, and the
/// documents shared with the client.
#[cfg(feature = "server")]
async fn fill_people_and_files(
    view: &mut ClientWorkspace,
    db: &store::application_store::ApplicationStore,
    projects: &[store::projects::Project],
) -> Result<(), ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    use std::collections::btree_map::Entry;

    // Contacts: the firm side of each matter. Documents: what the firm shared.
    let shared = store::documents::visibility::CLIENT;
    let mut contacts = std::collections::BTreeMap::<uuid::Uuid, ContactLine>::new();
    for project in projects {
        for row in store::projects::participations_for_project(db, project.id)
            .await
            .map_err(server_error)?
        {
            if row.is_client_dri
                || store::projects::PARTICIPATION_CLIENT_SIDE.contains(&row.participation.as_str())
            {
                continue;
            }
            let contact = match contacts.entry(row.person_id) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let Some(found) = store::persons::find_by_id(db, row.person_id)
                        .await
                        .map_err(server_error)?
                    else {
                        continue;
                    };
                    let role = row
                        .role_label
                        .clone()
                        .filter(|label| !label.trim().is_empty())
                        .unwrap_or_else(|| sentence(&row.participation));
                    entry.insert(ContactLine {
                        name: found.name,
                        email: found.email,
                        role: if row.is_lawyer_dri {
                            format!("{role} · responsible lawyer")
                        } else {
                            role
                        },
                        matters: Vec::new(),
                    })
                }
            };
            contact.matters.push(project.name.clone());
        }
        // The matter's booking page, named for its lawyer DRI: the way a
        // client books time with the lawyer responsible for the matter.
        if let Some(url) = project
            .booking_url
            .as_deref()
            .and_then(|raw| url::Url::parse(raw).ok())
            .filter(|url| url.scheme() == "https")
        {
            let lawyer = store::projects::lawyer_dri_people(db, project.id)
                .await
                .map_err(server_error)?
                .into_iter()
                .next()
                .map(|person| person.name)
                .unwrap_or_default();
            view.bookings.push(Booking {
                matter: project.name.clone(),
                lawyer,
                url: url.to_string(),
            });
        }
        for group in store::assets::grouped_for_project(db, project.id)
            .await
            .map_err(server_error)?
        {
            let document = if group.revisions.is_empty() {
                Some(group.current).filter(|d| d.visibility == shared)
            } else {
                group.revisions.into_iter().find(|d| d.visibility == shared)
            };
            if let Some(document) = document {
                view.documents.push(DocumentLine {
                    matter: project.name.clone(),
                    code: project.code.clone(),
                    id: document.id.to_string(),
                    path: document.documents_path(),
                });
            }
        }
    }
    view.bookings
        .sort_by_key(|booking| booking.lawyer.is_empty());
    view.contacts = contacts.into_values().collect();
    view.contacts.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(())
}

#[cfg(feature = "server")]
/// `attorney` → `Attorney`.
fn sentence(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first
            .to_uppercase()
            .chain(chars)
            .collect::<String>()
            .replace('_', " ")
    })
}

/// Every client page; the address picks which one renders.
#[component]
pub fn ClientWorkspacePage() -> Element {
    let resource = use_server_future(load_client_workspace)?;
    let value = resource.read();
    let Some(Ok(view)) = value.as_ref() else {
        return rsx! { main { h1 { "Not found" } p { "No page is available at this address." } } };
    };
    workspace(view)
}

/// One client page, in the client's frame.
pub fn workspace(view: &ClientWorkspace) -> Element {
    let body = if view.person_name.is_empty() && view.preview.is_some() {
        rsx! { p { class: "empty", "This matter has no client recorded to view as." } }
    } else {
        match view.page {
            ClientPage::Home => home(view),
            ClientPage::Calendar => calendar(view),
            ClientPage::Deadlines => {
                dated_rows(view.deadlines.iter(), "No open deadlines shared with you.")
            }
            ClientPage::Tasks => dated_rows(view.tasks.iter(), "Nothing is assigned to you."),
            ClientPage::Matters => matters(view),
            ClientPage::Chat => chat(view),
            ClientPage::Inbox => inbox(view),
            ClientPage::Contacts => contacts(view),
            ClientPage::Documents => documents(view),
        }
    };
    rsx! {
        document::Title { "{view.page.label()} · {view.firm_name}" }
        ClientShell {
            preview: view.preview,
            of: view.of.clone(),
            here: view.page.path().to_string(),
            active: view.page,
            logo: view.logo.clone(),
            firm_name: view.firm_name.clone(),
            header { class: "page-header", h1 { "{view.page.label()}" } }
            {body}
        }
    }
}

fn first_name(name: &str) -> &str {
    name.split_whitespace().next().unwrap_or(name)
}

fn home(view: &ClientWorkspace) -> Element {
    let open_tasks: Vec<_> = view
        .tasks
        .iter()
        .filter(|t| t.state != "Done")
        .take(5)
        .collect();
    let unread = view.conversations.iter().filter(|c| c.unread).count();
    rsx! {
        p { class: "lede", "Welcome, {first_name(&view.person_name)}." }
        {booking_card(view)}
        div { class: "client-home",
            section { class: "card",
                h2 { a { href: "{page_href(ClientPage::Deadlines, view.preview, &view.of)}", "Upcoming deadlines" } }
                {dated_rows(view.deadlines.iter().take(5), "No open deadlines shared with you.")}
            }
            section { class: "card",
                h2 { a { href: "{page_href(ClientPage::Tasks, view.preview, &view.of)}", "Your tasks" } }
                {dated_rows(open_tasks.into_iter(), "Nothing is assigned to you.")}
            }
            section { class: "card",
                h2 { a { href: "{page_href(ClientPage::Matters, view.preview, &view.of)}", "Your matters" } }
                {matter_rows(view)}
            }
            section { class: "card",
                h2 { a { href: "{page_href(ClientPage::Inbox, view.preview, &view.of)}", "Messages" } }
                p { if unread == 1 { "1 unread conversation." } else { "{unread} unread conversations." } }
            }
        }
    }
}

/// The booking pages, up front: how a client books time with their lawyer.
fn booking_card(view: &ClientWorkspace) -> Element {
    if view.bookings.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "card client-booking", id: "book-a-meeting",
            h2 { "Book a meeting" }
            ul { class: "client-rows",
                for booking in &view.bookings {
                    li {
                        a { class: "btn primary", href: "{booking.url}", target: "_blank", rel: "noopener", "{booking.label()}" }
                        if !booking.lawyer.is_empty() { span { class: "meta", " {booking.matter}" } }
                    }
                }
            }
        }
    }
}

fn dated_rows<'a>(rows: impl Iterator<Item = &'a DatedLine>, empty: &'static str) -> Element {
    let rows: Vec<&DatedLine> = rows.collect();
    if rows.is_empty() {
        return rsx! { p { class: "empty", "{empty}" } };
    }
    rsx! {
        ul { class: "client-rows",
            for row in rows {
                li { class: if row.overdue { "overdue" } else { "" },
                    b { "{row.title}" }
                    span { class: "meta",
                        if row.date.is_empty() { "No date" } else { time { datetime: "{row.date}", "{row.date}" } }
                        if !row.time.is_empty() { " {row.time}" }
                        " · {row.matter} · {row.state}"
                    }
                }
            }
        }
    }
}

fn calendar(view: &ClientWorkspace) -> Element {
    let mut days = std::collections::BTreeMap::<&str, Vec<&DatedLine>>::new();
    for row in view
        .deadlines
        .iter()
        .chain(view.tasks.iter().filter(|t| t.state != "Done"))
    {
        if !row.date.is_empty() {
            days.entry(row.date.as_str()).or_default().push(row);
        }
    }
    rsx! {
        {booking_card(view)}
        if days.is_empty() {
            p { class: "empty", "Nothing on your calendar." }
        }
        for (day, rows) in days {
            section { class: "card",
                h2 { time { datetime: "{day}", "{day}" } }
                {dated_rows(rows.into_iter(), "")}
            }
        }
    }
}

fn matter_rows(view: &ClientWorkspace) -> Element {
    if view.matters.is_empty() {
        return rsx! { p { class: "empty", "You have no matters with this firm." } };
    }
    rsx! {
        ul { class: "client-rows",
            for matter in &view.matters {
                li {
                    a { href: "{matter_href(&matter.code, view.preview)}", b { "{matter.name}" } }
                    span { class: "meta", " {matter.status}" }
                }
            }
        }
    }
}

fn matters(view: &ClientWorkspace) -> Element {
    rsx! { section { class: "card", {matter_rows(view)} } }
}

/// Where the Claude and `ChatGPT` install guides are published.
pub const CLAUDE_GUIDE_HREF: &str =
    "https://github.com/neon-law/navigator/blob/main/docs/connect-navigator-to-claude.md";
pub const CHATGPT_GUIDE_HREF: &str =
    "https://github.com/neon-law/navigator/blob/main/docs/connect-navigator-to-chatgpt.md";

fn chat(view: &ClientWorkspace) -> Element {
    rsx! {
        section { class: "card",
            h2 { "Your chats" }
            if view.preview.is_some() {
                p { class: "empty", "A client's chats are private to them, so a preview does not show them." }
            } else {
                p { a { class: "btn", href: crate::assistant_chat::PATH, "Start a chat" } }
                if view.chats.is_empty() {
                    p { class: "empty", "You have no chats yet." }
                } else {
                    ul { class: "client-rows",
                        for (id, title) in &view.chats {
                            li { a { href: "{crate::assistant_chat::PATH}/{id}", "{title}" } }
                        }
                    }
                }
            }
        }
        section { class: "card", id: "connect-claude",
            h2 { "Use Navigator in Claude" }
            p { "Your firm turns on Navigator access for you first. Then:" }
            ol {
                li { "In Claude, open " b { "Settings" } ", then " b { "Connectors" } ", and click " b { "Add custom connector" } "." }
                li { "Name it " b { "Navigator" } " and enter " code { "{view.mcp_url}" } " as the remote MCP server URL." }
                li {
                    "Open " b { "Advanced settings" } " and enter "
                    if view.claude_client_id.is_empty() {
                        "the OAuth Client ID your lawyer sends you"
                    } else {
                        code { "{view.claude_client_id}" }
                    }
                    " as the " b { "OAuth Client ID" } ". Leave the secret blank and click " b { "Add" } "."
                }
                li { "Click " b { "Connect" } ", sign in to Navigator, and review the access before you allow it." }
                li { "In a new chat, open the tools menu, turn on " b { "Navigator" } ", and ask “Use Navigator to list public templates.”" }
            }
            p {
                a { href: CLAUDE_GUIDE_HREF, target: "_blank", rel: "noopener", "Full Claude guide, with screenshots" }
                " · "
                a { href: CHATGPT_GUIDE_HREF, target: "_blank", rel: "noopener", "Use Navigator in ChatGPT" }
            }
        }
    }
}

fn inbox(view: &ClientWorkspace) -> Element {
    if view.conversations.is_empty() {
        return rsx! { p { class: "empty", "No messages with the firm yet." } };
    }
    rsx! {
        section { class: "card",
            ul { class: "client-rows",
                for c in &view.conversations {
                    li { class: if c.unread { "unread" } else { "" },
                        b { "{c.subject}" }
                        span { class: "meta", " {c.matter} · {c.channel} · {c.updated}" }
                    }
                }
            }
        }
    }
}

fn contacts(view: &ClientWorkspace) -> Element {
    if view.contacts.is_empty() {
        return rsx! {
            {booking_card(view)}
            p { class: "empty", "No one at the firm is on your matters yet." }
        };
    }
    rsx! {
        {booking_card(view)}
        section { class: "card",
            ul { class: "client-rows",
                for contact in &view.contacts {
                    li {
                        b { "{contact.name}" }
                        span { class: "meta", " {contact.role} · {contact.matters.join(\", \")}" }
                        if !contact.email.is_empty() {
                            " " a { href: "mailto:{contact.email}", "{contact.email}" }
                        }
                    }
                }
            }
        }
    }
}

fn documents(view: &ClientWorkspace) -> Element {
    if view.documents.is_empty() {
        return rsx! { p { class: "empty", "The firm has not shared any documents with you yet." } };
    }
    rsx! {
        section { class: "card",
            ul { class: "client-rows",
                for doc in &view.documents {
                    li {
                        a { href: "/app/projects/{doc.code}/documents/{doc.id}/download", "{doc.path}" }
                        span { class: "meta", " {doc.matter}" }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(page: ClientPage, preview: Option<ClientPreview>) -> ClientWorkspace {
        ClientWorkspace {
            page,
            preview,
            of: if preview.is_some() {
                "m".into()
            } else {
                String::new()
            },
            firm_name: "Example Firm".into(),
            logo: Some(crate::components::AppLogo {
                src: "/assets/logo.svg".into(),
                href: "/".into(),
                brand_name: "Example Firm".into(),
            }),
            person_name: "Sample Client".into(),
            matters: vec![MatterLine {
                code: "m".into(),
                name: "Sample Matter".into(),
                status: "open".into(),
            }],
            deadlines: vec![DatedLine {
                matter: "Sample Matter".into(),
                code: "m".into(),
                title: "Sign the declaration".into(),
                date: "2026-12-10".into(),
                state: "Due soon".into(),
                ..DatedLine::default()
            }],
            chats: vec![("c1".into(), "My questions".into())],
            mcp_url: "https://example.test/app/mcp".into(),
            claude_client_id: "navigator-claude".into(),
            bookings: vec![Booking {
                matter: "Sample Matter".into(),
                lawyer: "Sample Lawyer".into(),
                url: "https://calendar.app.google/example".into(),
            }],
            ..ClientWorkspace::default()
        }
    }

    fn render(view: &ClientWorkspace) -> String {
        dioxus_ssr::render_element(workspace(view))
    }

    #[test]
    fn every_page_has_its_own_address() {
        for page in ClientPage::ALL {
            assert_eq!(ClientPage::from_path(page.path()), Some(page));
        }
        assert_eq!(ClientPage::from_path("/app/home"), None);
        assert_eq!(
            matter_of("as=client&of=sample-estate"),
            Some("sample-estate")
        );
        assert_eq!(matter_of("as=client&of="), None);
    }

    /// The sidebar lists the nine destinations in order, under the Firm's own
    /// mark, with nothing that starts lawyer work.
    #[test]
    fn the_client_sidebar_lists_nine_destinations_and_no_lawyer_actions() {
        let html = render(&sample(ClientPage::Home, None));
        let mut at = 0;
        for page in ClientPage::ALL {
            let link = format!(r#"href="{}""#, page.path());
            let found = html[at..]
                .find(&link)
                .unwrap_or_else(|| panic!("{link}: {html}"));
            at += found;
        }
        assert!(
            html.contains(r#"<img class="ws-badge" src="/assets/logo.svg""#),
            "{html}"
        );
        assert!(html.contains("<b>Example Firm</b>"), "{html}");
        for absent in [
            "new-menu",
            "New matter",
            "timer",
            "ws-menu",
            "Assistant Chat",
            "Billing",
        ] {
            assert!(!html.contains(absent), "{absent}: {html}");
        }
        assert!(html.contains("Sign out"), "{html}");
        assert!(html.contains("Welcome, Sample."), "{html}");
        assert!(html.contains(r#"id="shell""#), "{html}");
        assert!(
            html.contains(r#"<a class="active" href="/app/client/home" aria-current="page">"#),
            "{html}"
        );
    }

    /// A preview keeps its lens on every link, says it is logged, and hides
    /// the client's private chats.
    #[test]
    fn a_preview_keeps_its_lens_and_hides_the_clients_chats() {
        let html = render(&sample(ClientPage::Chat, Some(ClientPreview::ClientDri)));
        for page in ClientPage::ALL {
            assert!(
                html.contains(&format!(r#"href="{}?as=client-dri&#38;of=m""#, page.path())),
                "{page:?}: {html}"
            );
        }
        assert!(
            html.contains("Viewing as the Client DRI — read-only. This visit is logged."),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/app/client/chat?as=client&#38;of=m""#),
            "{html}"
        );
        assert!(
            html.contains(r#"class="preview-exit" href="/app/projects/m""#),
            "{html}"
        );
        assert!(!html.contains("My questions"), "{html}");
        assert!(html.contains("https://example.test/app/mcp"), "{html}");
        assert!(!html.contains("Sign out"), "{html}");
    }

    /// Each list page shows its rows, and says so plainly when it has none.
    #[test]
    fn each_list_page_shows_its_rows_or_says_it_has_none() {
        let mut view = sample(ClientPage::Deadlines, None);
        view.tasks = vec![DatedLine {
            matter: "Sample Matter".into(),
            title: "Upload the lease".into(),
            time: "09:00".into(),
            state: "Open".into(),
            overdue: true,
            ..DatedLine::default()
        }];
        view.conversations = vec![ConversationLine {
            subject: "Your lease".into(),
            channel: "email".into(),
            matter: "Sample Matter".into(),
            updated: "2026-12-01".into(),
            unread: true,
        }];
        view.contacts = vec![ContactLine {
            name: "Sample Lawyer".into(),
            email: "lawyer@example.com".into(),
            role: "Lawyer".into(),
            matters: vec!["Sample Matter".into()],
        }];
        for (page, shown) in [
            (ClientPage::Deadlines, r#"<time datetime="2026-12-10">"#),
            (
                ClientPage::Tasks,
                r#"<li class="overdue"><b>Upload the lease</b>"#,
            ),
            (ClientPage::Tasks, "No date"),
            (ClientPage::Inbox, r#"<li class="unread"><b>Your lease</b>"#),
            (ClientPage::Contacts, r#"href="mailto:lawyer@example.com""#),
        ] {
            view.page = page;
            let html = render(&view);
            assert!(html.contains(shown), "{page:?} {shown}: {html}");
        }
        let empty = ClientWorkspace {
            page: ClientPage::Home,
            ..ClientWorkspace::default()
        };
        for (page, said) in [
            (ClientPage::Deadlines, "No open deadlines shared with you."),
            (ClientPage::Tasks, "Nothing is assigned to you."),
            (ClientPage::Inbox, "No messages with the firm yet."),
            (ClientPage::Matters, "You have no matters with this firm."),
            (ClientPage::Calendar, "Nothing on your calendar."),
            (
                ClientPage::Contacts,
                "No one at the firm is on your matters yet.",
            ),
        ] {
            let html = render(&ClientWorkspace {
                page,
                ..empty.clone()
            });
            assert!(html.contains(said), "{page:?}: {html}");
            assert!(!html.contains("book-a-meeting"), "{page:?}: {html}");
        }
    }

    #[test]
    fn the_clients_own_chat_page_lists_their_chats_and_the_install_steps() {
        let html = render(&sample(ClientPage::Chat, None));
        assert!(html.contains(r#"href="/app/chat/c1""#), "{html}");
        assert!(html.contains("Add custom connector"), "{html}");
        assert!(html.contains(CLAUDE_GUIDE_HREF), "{html}");
        assert!(html.contains("<code>navigator-claude</code>"), "{html}");
        let mut unset = sample(ClientPage::Chat, None);
        unset.claude_client_id.clear();
        assert!(render(&unset).contains("the OAuth Client ID your lawyer sends you"));
    }

    /// The lawyer DRI's booking page is one click away on Home, Calendar,
    /// and Contacts.
    #[test]
    fn the_lawyer_dris_booking_page_is_up_front() {
        for page in [ClientPage::Home, ClientPage::Calendar, ClientPage::Contacts] {
            let html = render(&sample(page, None));
            assert!(
                html.contains(r#"href="https://calendar.app.google/example" target="_blank" rel="noopener">Book time with Sample Lawyer</a>"#),
                "{page:?}: {html}"
            );
        }
        let unnamed = Booking {
            matter: "M".into(),
            lawyer: String::new(),
            url: String::new(),
        };
        assert_eq!(unnamed.label(), "Book time about M");
    }

    #[test]
    fn matters_open_under_the_same_lens() {
        let html = render(&sample(ClientPage::Matters, Some(ClientPreview::Client)));
        assert!(
            html.contains(r#"href="/app/projects/m?as=client&#38;of=m""#),
            "{html}"
        );
        let own = render(&sample(ClientPage::Matters, None));
        assert!(own.contains(r#"href="/app/projects/m""#), "{own}");
    }

    #[test]
    fn a_preview_of_a_matter_without_a_client_says_so() {
        let mut view = sample(ClientPage::Home, Some(ClientPreview::Client));
        view.person_name.clear();
        assert!(render(&view).contains("This matter has no client recorded to view as."));
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_preview_reads_as_the_matters_client() {
        use store::projects::PersonProjectRole;
        let row = |participation: &str, dri: bool| PersonProjectRole {
            id: uuid::Uuid::new_v4(),
            person_id: uuid::Uuid::new_v4(),
            project_id: uuid::Uuid::nil(),
            participation: participation.into(),
            is_lawyer_dri: false,
            is_client_dri: dri,
            role_label: None,
            inserted_at: String::new(),
            updated_at: String::new(),
        };
        let rows = vec![
            row("attorney", false),
            row("client", true),
            row("client", false),
        ];
        assert_eq!(
            previewed_client(ClientPreview::ClientDri, &rows),
            Some(rows[1].person_id)
        );
        assert_eq!(
            previewed_client(ClientPreview::Client, &rows),
            Some(rows[2].person_id)
        );
        assert_eq!(
            previewed_client(ClientPreview::Client, &rows[..2]),
            Some(rows[1].person_id)
        );
        assert_eq!(previewed_client(ClientPreview::Client, &rows[..1]), None);
    }
}
