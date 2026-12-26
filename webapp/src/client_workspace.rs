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
            Self::Home => "/portal/client/home",
            Self::Calendar => "/portal/client/calendar",
            Self::Deadlines => "/portal/client/deadlines",
            Self::Tasks => "/portal/client/tasks",
            Self::Matters => "/portal/client/matters",
            Self::Chat => "/portal/client/chat",
            Self::Inbox => "/portal/client/inbox",
            Self::Contacts => "/portal/client/contacts",
            Self::Documents => "/portal/client/documents",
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

    /// The firm-side address for previewing the client workspace.
    #[must_use]
    pub fn preview_path(self) -> String {
        self.path().replacen("/portal/", "/app/", 1)
    }

    /// The page an address names.
    #[must_use]
    pub fn from_path(path: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|page| page.path() == path || page.preview_path() == path)
            .or_else(|| thread_of(path).map(|_| Self::Inbox))
    }
}

/// The client's and the preview's thread addresses, as the router mounts them.
pub const THREAD_ROUTES: [&str; 2] = ["/portal/client/inbox/{id}", "/app/client/inbox/{id}"];

/// The conversation segment of a thread address: what follows the Inbox
/// page's address, unparsed.
#[must_use]
pub fn thread_of(path: &str) -> Option<&str> {
    [
        ClientPage::Inbox.path().to_string(),
        ClientPage::Inbox.preview_path(),
    ]
    .iter()
    .find_map(|inbox| path.strip_prefix(inbox.as_str())?.strip_prefix('/'))
    .filter(|id| !id.is_empty() && !id.contains('/'))
}

/// A conversation's thread address under the same lens.
#[must_use]
pub fn thread_href(id: &str, preview: Option<ClientPreview>, of: &str) -> String {
    let path = format!("{}/{id}", ClientPage::Inbox.path());
    preview.map_or_else(
        || path.clone(),
        |preview| preview.href_of(&path.replacen("/portal/", "/app/", 1), of),
    )
}

/// `page`'s address under `preview` of matter `of`, or its plain address for
/// the client themself.
#[must_use]
pub fn page_href(page: ClientPage, preview: Option<ClientPreview>, of: &str) -> String {
    preview.map_or_else(
        || page.path().to_string(),
        |preview| preview.href_of(&page.preview_path(), of),
    )
}

/// A matter's client page under the same lens.
#[must_use]
pub fn matter_href(code: &str, preview: Option<ClientPreview>) -> String {
    let path = format!("/app/projects/{code}");
    preview.map_or_else(
        || path.replacen("/app/", "/portal/", 1),
        |preview| preview.href_of(&path, code),
    )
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
                if preview.is_none() {
                    nav { class: "client-account", "aria-label": "Account",
                        a { href: "/portal/profile", "Profile" }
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
    /// `HH:MM` on the matter's clock, for ordering; empty for an all-day date.
    pub time: String,
    /// The time as shown, with its zone (`10 AM PT (1 PM ET)`); empty for an all-day date.
    #[serde(default)]
    pub when: String,
    pub state: String,
    pub overdue: bool,
}

/// One of the client's conversations with the firm.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationLine {
    pub id: String,
    pub subject: String,
    pub channel: String,
    pub matter: String,
    pub updated: String,
    pub unread: bool,
}

/// One message in a client's thread: what the client sent, or what the firm
/// sent them.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadMessage {
    /// `You` for the client's own message; the firm sender's name otherwise.
    pub from: String,
    pub mine: bool,
    /// `Email` or `Text`.
    pub channel: String,
    /// RFC 3339, for `datetime`.
    pub at: String,
    /// The time as shown.
    pub when: String,
    pub body: String,
}

/// The conversation a client opened from their Inbox.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadLine {
    pub id: String,
    pub subject: String,
    pub matter: String,
    pub messages: Vec<ThreadMessage>,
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
    #[serde(default)]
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
    /// The open conversation, on a thread address.
    #[serde(default)]
    pub thread: Option<ThreadLine>,
    pub contacts: Vec<ContactLine>,
    pub documents: Vec<DocumentLine>,
    pub(crate) chat: crate::assistant_chat::ChatPanelData,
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
    let not_found = || {
        FullstackContext::commit_http_status(axum::http::StatusCode::NOT_FOUND, None);
        Err(ServerFnError::new("not found"))
    };
    let path = FullstackContext::extract::<axum::http::Uri, _>()
        .await
        .map(|uri| uri.path().to_owned())
        .unwrap_or_default();
    let page = ClientPage::from_path(&path).unwrap_or_default();
    // A thread address names a conversation; a malformed one is as missing as
    // any other conversation the client may not read.
    let thread_id = match thread_of(&path).map(uuid::Uuid::parse_str) {
        Some(Ok(id)) => Some(id),
        Some(Err(_)) => return not_found(),
        None => None,
    };
    let Some(scope) = scope(&db).await? else {
        return not_found();
    };
    let (logo, firm_name) =
        crate::portal_project_detail::project_brand_chrome(&db, &scope.brand).await;
    let logo = if scope.preview.is_some() {
        logo
    } else {
        crate::app_chrome::app_logo_from_context().await.or(logo)
    };
    let mut view = ClientWorkspace {
        chat: if page == ClientPage::Chat {
            crate::assistant_chat::connector_settings().await
        } else {
            crate::assistant_chat::ChatPanelData::default()
        },
        page,
        preview: scope.preview,
        of: scope.of.clone(),
        logo,
        firm_name,
        ..ClientWorkspace::default()
    };
    let Some(person) = scope.person else {
        return if thread_id.is_some() {
            not_found()
        } else {
            Ok(view)
        };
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
    fill_dated_and_inbox(&mut view, &db, &pg, &projects, person).await?;
    fill_people_and_files(&mut view, &db, &projects).await?;
    if let Some(id) = thread_id {
        let Some(thread) = client_thread(&db, &projects, person, id, &view.firm_name).await? else {
            return not_found();
        };
        view.thread = Some(thread);
    }

    if page == ClientPage::Chat && view.preview.is_none() {
        let firm = store::firms::firm_id_for_brand_key(&db, &scope.brand)
            .await
            .map_err(server_error)?;
        let chats = store::assistant_chat::list_for(&pg, person, firm)
            .await
            .map_err(server_error)?;
        view.chat.load(&pg, person, firm, &chats).await?;
    }
    Ok(view)
}

/// Deadlines with a client lead, the client's own tasks, and the client's own
/// conversations, across `projects`.
#[cfg(feature = "server")]
async fn fill_dated_and_inbox(
    view: &mut ClientWorkspace,
    db: &store::application_store::ApplicationStore,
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
        let clocks = store::deadline_clocks::DeadlineClocks::for_matter(db, project, &rows)
            .await
            .map_err(server_error)?;
        for row in crate::project_deadlines::deadline_groups(&rows, now, true, Some(&clocks)).open {
            let when = crate::project_deadlines::when_label(&row);
            view.deadlines.push(DatedLine {
                matter: project.name.clone(),
                code: project.code.clone(),
                title: row.title,
                date: row.date,
                time: row.time,
                when,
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
                when: String::new(),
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
            id: c.id.to_string(),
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

/// `person`'s own conversation `id` on `projects`, as the client reads it:
/// their own messages as `You`, the firm's sent replies under their sender's
/// name (the firm's when none is recorded). `None` when it is not theirs.
#[cfg(feature = "server")]
async fn client_thread(
    db: &store::application_store::ApplicationStore,
    projects: &[store::projects::Project],
    person: uuid::Uuid,
    id: uuid::Uuid,
    firm_name: &str,
) -> Result<Option<ThreadLine>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let ids: Vec<uuid::Uuid> = projects.iter().map(|p| p.id).collect();
    let Some(found) = store::inbox::client_thread(person, &ids, id)
        .await
        .map_err(server_error)?
    else {
        return Ok(None);
    };
    let mut names = std::collections::HashMap::<uuid::Uuid, String>::new();
    let mut messages = Vec::with_capacity(found.messages.len());
    for message in found.messages {
        let mine = message.direction == store::inbox::direction::INBOUND;
        let from = match message.author_person_id {
            _ if mine => "You".to_owned(),
            Some(author) => {
                if let Some(name) = names.get(&author) {
                    name.clone()
                } else {
                    let name = store::persons::find_by_id(db, author)
                        .await
                        .map_err(server_error)?
                        .map(|p| p.name)
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| firm_name.to_owned());
                    names.insert(author, name.clone());
                    name
                }
            }
            None => firm_name.to_owned(),
        };
        let when = chrono::DateTime::parse_from_rfc3339(&message.occurred_at).map_or_else(
            |_| message.occurred_at.clone(),
            |at| {
                at.with_timezone(&chrono::Utc)
                    .format("%Y-%m-%d %H:%M UTC")
                    .to_string()
            },
        );
        messages.push(ThreadMessage {
            from,
            mine,
            channel: channel_label(&found.conversation.channel),
            at: message.occurred_at,
            when,
            body: message.body,
        });
    }
    Ok(Some(ThreadLine {
        id: id.to_string(),
        subject: found
            .conversation
            .subject
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "(no subject)".into()),
        matter: projects
            .iter()
            .find(|p| Some(p.id) == found.conversation.project_id)
            .map(|p| p.name.clone())
            .unwrap_or_default(),
        messages,
    }))
}

/// `email` → `Email`, `sms` → `Text`.
#[cfg(feature = "server")]
fn channel_label(channel: &str) -> String {
    match channel {
        store::inbox::channel::SMS => "Text".to_owned(),
        other => sentence(other),
    }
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
            ClientPage::Inbox => view
                .thread
                .as_ref()
                .map_or_else(|| inbox(view), |t| thread(view, t)),
            ClientPage::Contacts => contacts(view),
            ClientPage::Documents => documents(view),
        }
    };
    let here = match &view.thread {
        Some(thread) => format!("{}/{}", ClientPage::Inbox.path(), thread.id),
        None => view.page.path().to_string(),
    };
    let here = if view.preview.is_some() {
        here.replacen("/portal/", "/app/", 1)
    } else {
        here
    };
    rsx! {
        document::Title { "{view.page.label()} · {view.firm_name}" }
        ClientShell {
            preview: view.preview,
            of: view.of.clone(),
            here,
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
                        if !row.when.is_empty() { " {row.when}" }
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

/// Where the `ChatGPT` install guide is published.
pub const CHATGPT_GUIDE_HREF: &str =
    "https://github.com/neon-law/navigator/blob/main/docs/connect-navigator-to-chatgpt.md";

fn chat(view: &ClientWorkspace) -> Element {
    crate::assistant_chat::chat_panel(&view.chat, view.preview.is_some(), None)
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
                        a { href: "{thread_href(&c.id, view.preview, &view.of)}", b { "{c.subject}" } }
                        span { class: "meta", " {c.matter} · {c.channel} · {c.updated}" }
                    }
                }
            }
        }
    }
}

/// One conversation as a chat: the client's own messages and the firm's
/// replies, oldest first.
fn thread(view: &ClientWorkspace, thread: &ThreadLine) -> Element {
    rsx! {
        p { a { href: "{page_href(ClientPage::Inbox, view.preview, &view.of)}", "All messages" } }
        section { class: "card client-thread",
            h2 { "{thread.subject}" }
            if !thread.matter.is_empty() { p { class: "meta", "{thread.matter}" } }
            if thread.messages.is_empty() {
                p { class: "empty", "No messages in this conversation yet." }
            }
            ol { class: "client-messages",
                for message in &thread.messages {
                    li { class: if message.mine { "mine" } else { "firm" },
                        p { class: "meta",
                            b { "{message.from}" }
                            " · {message.channel} · "
                            time { datetime: "{message.at}", "{message.when}" }
                        }
                        p { class: "body", "{message.body}" }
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
                        a { href: "/portal/projects/{doc.code}/documents/{doc.id}", "{doc.path}" }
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
            chat: {
                let mut chat = crate::assistant_chat::ChatPanelData::default();
                chat.chats.push(crate::assistant_chat::ChatLabel {
                    href: "/portal/chat/c1".into(),
                    title: "My questions".into(),
                    expires_at: String::new(),
                    deletion_label: String::new(),
                });
                chat.mcp_url = "https://example.test/portal/mcp".into();
                chat
            },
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
            let found = crate::test_text::position(&html[at..], &link);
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
            html.contains(r#"<a class="active" href="/portal/client/home" aria-current="page">"#),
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
                html.contains(&format!(
                    r#"href="{}?as=client-dri&#38;of=m""#,
                    page.preview_path()
                )),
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
        assert!(!html.contains("Back to lawyer view"), "{html}");
        assert!(!html.contains("My questions"), "{html}");
        assert!(html.contains("https://example.test/portal/mcp"), "{html}");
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
            when: "9 AM PT (12 PM ET)".into(),
            state: "Open".into(),
            overdue: true,
            ..DatedLine::default()
        }];
        view.conversations = vec![ConversationLine {
            id: "c1".into(),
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
            (
                ClientPage::Inbox,
                r#"<li class="unread"><a href="/portal/client/inbox/c1"><b>Your lease</b></a>"#,
            ),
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
    fn a_thread_address_opens_the_inbox_on_one_conversation() {
        for path in ["/portal/client/inbox/c1", "/app/client/inbox/c1"] {
            assert_eq!(thread_of(path), Some("c1"));
            assert_eq!(ClientPage::from_path(path), Some(ClientPage::Inbox));
        }
        for path in [
            "/portal/client/inbox",
            "/portal/client/inbox/",
            "/portal/client/inbox/c1/more",
            "/portal/client/inboxc1",
        ] {
            assert_eq!(thread_of(path), None, "{path}");
        }
        assert_eq!(
            thread_href("c1", Some(ClientPreview::Client), "m"),
            "/app/client/inbox/c1?as=client&of=m"
        );
    }

    /// A thread reads as a chat: the client's own messages as `You`, the
    /// firm's replies under their sender, each with its channel and time.
    /// The client reads their own thread: their words as `You`, a sent reply under its author's name or the
    /// firm's, nothing unsent, and no one else's conversation.
    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One seeded thread, read by its client and by someone else.
    async fn a_client_thread_names_each_side_and_shows_only_sent_replies() {
        use store::persons::{NewPerson, Role};
        store::test_support::with_required_postgres(async {
            let db = store::test_support::uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let firm = store::test_support::seed_firm_with_new_brand(&db, "synthetic-thread")
                .await
                .0;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic thread")
                    .await;
            let person = |name: &'static str, email: &'static str, role| {
                let db = db.clone();
                async move {
                    store::persons::create(&db, &NewPerson::with_role(name, email, role))
                        .await
                        .unwrap()
                        .id
                }
            };
            let client = person(
                "Synthetic Client",
                "thread-client@example.com",
                Role::Client,
            )
            .await;
            let lawyer = person(
                "Synthetic Lawyer",
                "thread-lawyer@example.com",
                Role::Lawyer,
            )
            .await;
            let ingested = store::inbox::ingest_inbound(
                &db,
                &store::inbox::IngestInbound {
                    firm_id: firm,
                    project_id: Some(project.id),
                    brand_key: None,
                    channel: store::inbox::channel::EMAIL,
                    provider_account: "support@example.com",
                    provider_message_id: "client-thread-1",
                    provider_thread_ref: None,
                    provider_post_id: None,
                    interaction_type: None,
                    parent_provider_message_id: None,
                    visibility: None,
                    external_address: "thread-client@example.com",
                    external_name: None,
                    subject: Some("Synthetic question"),
                    body: "Is the hearing still on?",
                    source_page: None,
                    source_channel: None,
                    matter_consent: false,
                    promotional_opt_in: false,
                    email_conversation_id: None,
                    attachments: Vec::new(),
                    occurred_at: "2026-12-01T10:00:00Z",
                    raw_storage_key: None,
                },
            )
            .await
            .unwrap();
            let conversation = ingested.conversation_id;
            sqlx::query(
                "UPDATE inbox_conversation SET person_id = $2, project_id = $3 WHERE id = $1",
            )
            .bind(conversation)
            .bind(client)
            .bind(project.id)
            .execute(pg.pool())
            .await
            .unwrap();
            for (body, author, state, at) in [
                (
                    "It moved to Monday.",
                    Some(lawyer),
                    "delivered",
                    "2026-12-01T11:00:00Z",
                ),
                ("See you there.", None, "submitted", "2026-12-01T12:00:00Z"),
                (
                    "Unsent draft.",
                    Some(lawyer),
                    "queued",
                    "2026-12-01T13:00:00Z",
                ),
            ] {
                sqlx::query(
                    "INSERT INTO message (id, conversation_id, direction, body, author_person_id, \
                     delivery_state, occurred_at, inserted_at, updated_at) \
                     VALUES ($1, $2, 'outbound', $3, $4, $5, $6, now(), now())",
                )
                .bind(uuid::Uuid::now_v7())
                .bind(conversation)
                .bind(body)
                .bind(author)
                .bind(state)
                .bind(at)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            let projects = [project.clone()];
            let thread = client_thread(&db, &projects, client, conversation, "Synthetic Firm")
                .await
                .unwrap()
                .expect("the client's own thread");
            assert_eq!(thread.subject, "Synthetic question");
            assert_eq!(thread.matter, project.name);
            for (person, side) in [
                (client, store::projects::DriSide::Client),
                (lawyer, store::projects::DriSide::Lawyer),
            ] {
                store::projects::designate_dri(&db, project.id, person, side)
                    .await
                    .unwrap();
            }
            let previewed = crate::workspace_agenda::server_harness::serve_at(
                &format!(
                    "/app/client/inbox/{conversation}?as=client-dri&of={}",
                    project.code
                ),
                (),
                crate::people::ViewerRole::Lawyer,
                Some(lawyer),
                db.clone(),
                client_workspace_data(),
            )
            .await
            .unwrap();
            assert_eq!(previewed.thread.unwrap().subject, thread.subject);
            let lines: Vec<_> = thread
                .messages
                .iter()
                .map(|m| (m.from.as_str(), m.mine, m.channel.as_str(), m.body.as_str()))
                .collect();
            assert_eq!(
                lines,
                [
                    ("You", true, "Email", "Is the hearing still on?"),
                    ("Synthetic Lawyer", false, "Email", "It moved to Monday."),
                    ("Synthetic Firm", false, "Email", "See you there."),
                ]
            );
            assert_eq!(thread.messages[0].when, "2026-12-01 10:00 UTC");
            // A nameless author reads as the firm, and a time the provider sent in words is kept as sent.
            sqlx::query("UPDATE person SET name = ' ' WHERE id = $1")
                .bind(lawyer)
                .execute(pg.pool())
                .await
                .unwrap();
            for body in ["Bring the lease.", "And the receipt."] {
                sqlx::query(
                    "INSERT INTO message (id, conversation_id, direction, body, author_person_id, \
                     delivery_state, occurred_at, inserted_at, updated_at) \
                     VALUES ($1, $2, 'outbound', $3, $4, 'delivered', 'Tuesday morning', now(), now())",
                )
                .bind(uuid::Uuid::now_v7())
                .bind(conversation)
                .bind(body)
                .bind(lawyer)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            let thread = client_thread(&db, &projects, client, conversation, "Synthetic Firm")
                .await
                .unwrap()
                .unwrap();
            let undated: Vec<_> = thread
                .messages
                .iter()
                .filter(|m| m.when == "Tuesday morning")
                .collect();
            assert_eq!(undated.len(), 2);
            assert!(undated.iter().all(|m| m.from == "Synthetic Firm"));
            assert!(
                client_thread(&db, &projects, lawyer, conversation, "Synthetic Firm")
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(channel_label(store::inbox::channel::SMS), "Text");
            sqlx::query("UPDATE inbox_conversation SET subject = ' ' WHERE id = $1")
                .bind(conversation)
                .execute(pg.pool())
                .await
                .unwrap();
            let unnamed = client_thread(&db, &projects, client, conversation, "Synthetic Firm");
            let unnamed = unnamed.await.unwrap().unwrap();
            assert_eq!(unnamed.subject, "(no subject)");
        })
        .await;
    }

    #[test]
    fn a_thread_shows_both_sides_with_channel_and_time() {
        let mut view = sample(ClientPage::Inbox, None);
        view.thread = Some(ThreadLine {
            id: "c1".into(),
            subject: "Your lease".into(),
            matter: "Sample Matter".into(),
            messages: vec![
                ThreadMessage {
                    from: "You".into(),
                    mine: true,
                    channel: "Email".into(),
                    at: "2026-12-01T09:00:00Z".into(),
                    when: "2026-12-01 09:00 UTC".into(),
                    body: "Is the lease signed?".into(),
                },
                ThreadMessage {
                    from: "Sample Lawyer".into(),
                    mine: false,
                    channel: "Text".into(),
                    at: "2026-12-01T10:00:00Z".into(),
                    when: "2026-12-01 10:00 UTC".into(),
                    body: "Yes, filed today.".into(),
                },
            ],
        });
        let html = render(&view);
        for shown in [
            r#"<a class="active" href="/portal/client/inbox" aria-current="page">"#,
            r#"<a href="/portal/client/inbox">All messages</a>"#,
            "<h2>Your lease</h2>",
            r#"<li class="mine"><p class="meta"><b>You</b> · Email · <time datetime="2026-12-01T09:00:00Z">2026-12-01 09:00 UTC</time>"#,
            r#"<p class="body">Is the lease signed?</p>"#,
            r#"<li class="firm"><p class="meta"><b>Sample Lawyer</b> · Text · "#,
            r#"<p class="body">Yes, filed today.</p>"#,
        ] {
            assert!(html.contains(shown), "{shown}: {html}");
        }
        view.preview = Some(ClientPreview::Client);
        view.of = "m".into();
        let preview = render(&view);
        assert!(
            preview.contains(r#"href="/app/client/inbox/c1?as=client-dri&#38;of=m""#),
            "{preview}"
        );
        view.thread.as_mut().unwrap().messages.clear();
        assert!(render(&view).contains("No messages in this conversation yet."));
    }

    #[test]
    fn the_clients_own_chat_page_lists_their_chats_and_the_install_steps() {
        let html = render(&sample(ClientPage::Chat, None));
        assert!(html.contains(r#"href="/portal/chat/c1""#), "{html}");
        assert!(html.contains("Add custom MCP server"), "{html}");
        assert!(html.contains(CHATGPT_GUIDE_HREF), "{html}");
        assert!(html.contains("<code>navigator-chatgpt</code>"), "{html}");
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
        assert!(own.contains(r#"href="/portal/projects/m""#), "{own}");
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

    /// A lawyer previewing a matter sees the client's own dated work: only Deadlines with a client lead, soonest
    /// first. A matter with no client shows an empty page, and a missing matter or thread is not found.
    #[cfg(feature = "server")]
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One seeded matter, read through each address.
    async fn a_preview_shows_the_clients_dated_work_and_refuses_what_is_missing() {
        use crate::people::ViewerRole;
        use crate::workspace_agenda::server_harness::serve_at;
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };
        with_postgres(async {
            let db = uninitialized_store();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (firm, lawyer) = seed_firm_with_new_brand(&db, "client-preview").await;
            let matter = seed_project_on_firm(&db, Some(firm), "Preview matter").await;
            let alone = seed_project_on_firm(&db, Some(firm), "No client yet").await;
            let second = seed_project_on_firm(&db, Some(firm), "Second matter").await;
            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Sample Client",
                    "sample.client@example.com",
                    store::persons::Role::Client,
                ),
            )
            .await
            .unwrap()
            .id;
            for project in [matter.id, alone.id, second.id] {
                store::projects::designate_dri(
                    &db,
                    project,
                    lawyer,
                    store::projects::DriSide::Lawyer,
                )
                .await
                .unwrap();
            }
            for project in [matter.id, second.id] {
                store::projects::designate_dri(
                    &db,
                    project,
                    client,
                    store::projects::DriSide::Client,
                )
                .await
                .unwrap();
                sqlx::query("UPDATE project SET booking_url = $2 WHERE id = $1")
                    .bind(project)
                    .bind("https://calendar.example.com/book")
                    .execute(pg.pool())
                    .await
                    .unwrap();
            }
            for (title, due, lead) in [
                ("Later step", "2099-07-01T17:00:00Z", Some(7)),
                ("Sooner step", "2099-05-01T17:00:00Z", Some(7)),
                ("Internal step", "2099-04-01T17:00:00Z", None),
            ] {
                store::project_deadlines::create(
                    &db,
                    &store::project_deadlines::NewDeadline {
                        project_id: matter.id,
                        title: Some(title.into()),
                        description: None,
                        due_at: due.into(),
                        due_on: None,
                        hearing: None,
                        effort_minutes: None,
                        authority_kind: "court_order".into(),
                        authority: "Standing order".into(),
                        source: "lawyer".into(),
                        source_document_id: None,
                        owner_person_id: None,
                        calendar_role: "firm".into(),
                        category: Some("court".into()),
                        internal_lead_days: lead,
                        client_lead_days: lead,
                        replay_key: None,
                        filing: None,
                    },
                )
                .await
                .unwrap();
            }
            let load = |uri: String| {
                let db = db.clone();
                async move {
                    serve_at(
                        &uri,
                        (),
                        ViewerRole::Lawyer,
                        Some(lawyer),
                        db,
                        client_workspace_data(),
                    )
                    .await
                }
            };
            let lens = "as=client-dri&of";
            let view = load(format!("/app/client/deadlines?{lens}={}", matter.code))
                .await
                .unwrap();
            assert_eq!(view.person_name, "Sample Client");
            let titles: Vec<_> = view.deadlines.iter().map(|d| d.title.as_str()).collect();
            assert_eq!(titles, ["Sooner step", "Later step"]);
            assert_eq!(view.deadlines[0].matter, matter.name);
            assert_eq!(view.bookings.len(), 2);
            assert!(view
                .bookings
                .iter()
                .all(|booking| !booking.lawyer.is_empty()));

            // A role reads as the matter labels it, and a person deleted meanwhile is left out.
            sqlx::query(
                "UPDATE person_project_role SET role_label = 'Lead counsel' WHERE person_id = $1",
            )
            .bind(lawyer)
            .execute(pg.pool())
            .await
            .unwrap();
            let mut shown = ClientWorkspace::default();
            fill_people_and_files(&mut shown, &db, std::slice::from_ref(&matter))
                .await
                .unwrap();
            assert!(shown.contacts[0].role.starts_with("Lead counsel"));
            let leaving = store::persons::NewPerson::with_role(
                "Synthetic leaver",
                "leaving.lawyer@example.com",
                store::persons::Role::Lawyer,
            );
            let leaving = store::persons::create(&db, &leaving).await.unwrap().id;
            store::projects::add_participation(&db, alone.id, leaving, "lawyer")
                .await
                .unwrap();
            let mut shown = ClientWorkspace::default();
            fill_people_and_files(&mut shown, &db, std::slice::from_ref(&alone))
                .await
                .unwrap();
            let mut roles: Vec<_> = shown.contacts.iter().map(|c| c.role.as_str()).collect();
            roles.sort_unstable();
            assert_eq!(roles, ["Lawyer", "Lead counsel · responsible lawyer"]);
            let gone = format!(
                "SET session_replication_role = replica; DELETE FROM person WHERE id = '{leaving}'; \
                 SET session_replication_role = DEFAULT"
            );
            let refused = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "FROM person WHERE",
                &gone,
                &mut |db, _| {
                    let project = alone.clone();
                    Box::pin(async move {
                        let mut view = ClientWorkspace::default();
                        fill_people_and_files(&mut view, &db, &[project])
                            .await
                            .unwrap();
                        view.contacts.len() != 1
                    })
                },
            )
            .await;
            assert!(!refused, "only the remaining lawyer is listed");

            let shared = store::documents::visibility::CLIENT;
            for (slug, visibility) in [
                (None, shared),
                (Some("synthetic-letter"), shared),
                (Some("synthetic-letter"), store::documents::visibility::INTERNAL),
                (Some("synthetic-notes"), store::documents::visibility::INTERNAL),
            ] {
                sqlx::query(
                    "INSERT INTO asset (id, project_id, slug, filename, storage_key, content_type, byte_size, \
                     sha256_hex, visibility) VALUES ($1, $2, $3, 'letter.pdf', $4, 'application/pdf', 1, $5, $6)",
                )
                .bind(uuid::Uuid::now_v7())
                .bind(matter.id)
                .bind(slug)
                .bind(uuid::Uuid::now_v7().to_string())
                .bind("0".repeat(64))
                .bind(visibility)
                .execute(pg.pool())
                .await
                .unwrap();
            }
            let documents = load(format!("/app/client/documents?{lens}={}", matter.code))
                .await
                .unwrap();
            assert_eq!(documents.documents.len(), 2, "each document's shared revision, once");
            assert!(dioxus_ssr::render_element(workspace(&documents)).contains("letter.pdf"));

            let empty = load(format!("/app/client/home?{lens}={}", alone.code))
                .await
                .unwrap();
            assert!(empty.matters.is_empty() && empty.person_name.is_empty());
            let thread = uuid::Uuid::now_v7();
            for missing in [
                format!("/app/client/inbox/{thread}?{lens}={}", alone.code),
                format!("/app/client/inbox/{thread}?{lens}={}", matter.code),
                format!("/app/client/home?{lens}=no-such-matter"),
                format!("/app/client/inbox/not-an-id?{lens}={}", matter.code),
            ] {
                assert!(load(missing).await.is_err());
            }
            let outsider = store::persons::NewPerson::with_role(
                "Synthetic outsider",
                "outside.lawyer@example.com",
                store::persons::Role::Lawyer,
            );
            let outsider = store::persons::create(&db, &outsider).await.unwrap().id;
            let preview = format!("/app/client/home?{lens}={}", matter.code);
            for (role, person, uri) in [
                (ViewerRole::Lawyer, outsider, preview.as_str()),
                (ViewerRole::Lawyer, lawyer, "/portal/client/home"),
            ] {
                let read = client_workspace_data();
                assert!(serve_at(uri, (), role, Some(person), db.clone(), read)
                    .await
                    .is_err());
            }
            // The client's own page lists the matters of the Brand it is served on, and only their own chats.
            let own = seed_project_on_firm(&db, None, "House matter").await;
            store::projects::designate_dri(&db, own.id, client, store::projects::DriSide::Client)
                .await
                .unwrap();
            store::assistant_chat::create(&pg, client).await.unwrap();
            let read = client_workspace_data();
            let role = ViewerRole::Client;
            let neon = views::brand::BrandKey::Neon;
            let chat = serve_at("/portal/client/chat", neon, role, Some(client), db.clone(), read)
                .await
                .unwrap();
            assert!(chat.preview.is_none() && chat.page == ClientPage::Chat);
            let matters: Vec<_> = chat.matters.iter().map(|m| m.code.as_str()).collect();
            assert_eq!(matters, [own.code.as_str()]);
            assert_eq!(chat.chat.chats.len(), 1);
        })
        .await;
    }

    /// Finished work leaves the client's home and calendar.
    #[test]
    fn a_finished_task_is_on_neither_the_home_page_nor_the_calendar() {
        let task = |title: &str, state: &str| DatedLine {
            title: title.into(),
            date: "2026-12-10".into(),
            state: state.into(),
            ..DatedLine::default()
        };
        for page in [ClientPage::Home, ClientPage::Calendar] {
            let view = ClientWorkspace {
                page,
                person_name: "Sample Client".into(),
                tasks: vec![
                    task("Sign the form", "Open"),
                    task("Send the lease", "Done"),
                ],
                ..ClientWorkspace::default()
            };
            let html = dioxus_ssr::render_element(workspace(&view));
            assert!(html.contains("Sign the form"));
            assert!(!html.contains("Send the lease"));
        }
    }
}
