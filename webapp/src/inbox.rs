//! Firm inbox and Project inbox.
//!
//! Firm participants triage conversations after intake, then communicate
//! through the shared message transcript with project-scoped authorization.

use std::fmt::Write as _;
use std::rc::Rc;

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{Choice, Field, FormCard, Heading, Icon, IconName, SocialMarkGlyph};
use crate::people::ViewerRole;

/// Owner firm-wide list.
pub const OWNER_INBOX_PATH: &str = "/app/owner/inbox";
/// One Owner triage conversation.
pub const OWNER_INBOX_THREAD_PATH: &str = "/app/owner/inbox/{conversation_id}";
/// Firm inbox for firm-side participants.
pub const INBOX_PATH: &str = "/app/inbox";
/// One Firm inbox conversation.
pub const INBOX_THREAD_PATH: &str = "/app/inbox/{conversation_id}";
/// Conversations assigned to one Project.
pub const PROJECT_INBOX_PATH: &str = "/app/projects/{project_code}/inbox";
/// The firm reading pane's server-function endpoint, mounted only on the
/// [`INBOX_PATH`] router, under `/app/inbox`'s firm-role admission.
/// The composer's Draft with AI request; the portal answers it with proposed reply text and stores nothing.
pub const ASSISTANT_REPLY_PATH: &str = "/app/inbox/{conversation_id}/assistant-reply";
/// The Project reading pane's server-function endpoint, mounted only on the
/// [`PROJECT_INBOX_PATH`] router; the store re-checks participation.
pub const PROJECT_INBOX_PANE_ENDPOINT: &str = "/app/projects/inbox-pane";
/// One assigned conversation.
pub const PROJECT_INBOX_THREAD_PATH: &str = "/app/projects/{project_code}/inbox/{conversation_id}";

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxWorkView {
    pub owner_name: Option<String>,
    pub receipt_tags: Vec<String>,
    pub needs_review: bool,
    pub review_revision: i64,
    #[serde(default)]
    pub done: bool,
    /// When a snoozed Conversation returns, as the list prints dates (UTC).
    #[serde(default)]
    pub snoozed_until: Option<String>,
}

/// How many open Conversations wait in the views a teammate works from, within the selected mailbox.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxCounts {
    pub inbox: u64,
    pub mine: u64,
    pub review: u64,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxOption {
    pub id: String,
    pub label: String,
    pub personal: bool,
    pub manage: bool,
    grants: Vec<MailboxGrantView>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct MailboxGrantView {
    person_id: String,
    person_name: String,
    conversation: Option<String>,
}

#[cfg(feature = "server")]
async fn mailbox_option(
    actor: uuid::Uuid,
    mailbox: store::inbox::mailboxes::Mailbox,
) -> MailboxOption {
    let label = match mailbox.owner_person_id {
        Some(owner) if owner == actor => format!("My Inbox · {}", mailbox.address),
        Some(_) => format!("Shared with me · {}", mailbox.address),
        None => format!("Shared Inbox · {}", mailbox.address),
    };
    let access = store::inbox::mailboxes::mailbox_grants(actor, mailbox.id).await;
    MailboxOption {
        id: mailbox.id.to_string(),
        label,
        personal: mailbox.owner_person_id.is_some(),
        manage: access.is_ok(),
        grants: access
            .unwrap_or_default()
            .into_iter()
            .map(|grant| MailboxGrantView {
                person_id: grant.person_id.to_string(),
                person_name: grant.person_name,
                conversation: grant.conversation_id.map(|id| id.to_string()),
            })
            .collect(),
    }
}

#[cfg(feature = "server")]
fn work_view(work: &store::inbox::work::InboxWork) -> InboxWorkView {
    InboxWorkView {
        owner_name: work.owner_name.clone(),
        receipt_tags: work.receipt_tags.clone(),
        needs_review: work.needs_review,
        review_revision: work.review_revision,
        done: work.done,
        snoozed_until: {
            let now = chrono::Utc::now();
            work.snoozed_until
                .filter(|_| work.snoozed_at(now))
                .map(|until| format!("{} UTC", until.format("%b %-d, %-I:%M %p")))
        },
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxRowView {
    #[serde(default)]
    pub work: InboxWorkView,
    #[serde(default)]
    pub mailbox_address: Option<String>,
    pub id: String,
    pub href: String,
    pub channel: String,
    #[serde(default)]
    pub brand_key: Option<String>,
    pub assignee: String,
    pub unread: bool,
    pub delivery: String,
    pub next_action: String,
    pub subject: String,
    /// Who the conversation is with: the sender's name, else their address.
    #[serde(default)]
    pub sender: String,
    /// Last activity, short and human ("Oct 11, 04:06 UTC").
    #[serde(default)]
    pub updated: String,
    /// Last activity as a mail client's list shows it ([`mail_date`]); the
    /// full `updated` rides along as the element's title.
    #[serde(default)]
    pub updated_short: String,
    /// Last activity as RFC 3339, for the `<time>` element.
    #[serde(default)]
    pub updated_iso: String,
    /// The direction of the conversation's most recent message — what the
    /// `?direction=` filter matches rows on (LAW-238 D3).
    #[serde(default)]
    pub direction: String,
    /// Whether any message on the conversation carries a filed attachment —
    /// what the `?attachments=true` filter matches rows on.
    #[serde(default)]
    pub has_attachments: bool,
    /// Whether a firm-side Person sent a message on the conversation — what
    /// the Sent folder lists.
    #[serde(default)]
    pub sent: bool,
    /// Opening snippet of the conversation's most recent message, whitespace
    /// collapsed and ellipsized — None when it has no messages.
    #[serde(default)]
    pub preview: Option<String>,
    /// The Person the inbound sender resolved to at ingest, when one was
    /// persisted.
    #[serde(default)]
    pub person: Option<InboxPersonView>,
}

/// The persisted Person an inbound conversation's sender resolved to at
/// ingest — display only.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxPersonView {
    pub name: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxMessageView {
    #[serde(default)]
    pub filing_status: Option<String>,
    pub id: String,
    pub direction: String,
    pub body: String,
    pub delivery: String,
    pub internal: bool,
    #[serde(default)]
    pub occurred_at: String,
    /// `occurred_at` short and human ("Nov 6, 2026, 22:29 UTC"), else the
    /// raw value when it does not parse.
    #[serde(default)]
    pub occurred_label: String,
    /// An outbound message no Person wrote — an automatic acknowledgement.
    #[serde(default)]
    pub automated: bool,
    #[serde(default)]
    pub provider_message_id: Option<String>,
    #[serde(default)]
    pub filing: Option<String>,
    #[serde(default)]
    pub visibility: Option<String>,
    /// Attachments in provider order, with primary and filed document slots
    /// filling older records' gaps. Empty outside a Project-scoped thread.
    #[serde(default)]
    pub attachments: Vec<InboxAttachmentView>,
}

/// One transcript attachment: its provider filename, optional document kind,
/// and authorized document or Message download link.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxAttachmentView {
    #[serde(default)]
    pub filename: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    /// The stored MIME type; an `image/*` attachment renders inline.
    #[serde(default)]
    pub content_type: Option<String>,
    pub href: String,
}

/// One Brand the inbox can narrow to: its registry key (the `?brand=` value)
/// and its display name.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrandOption {
    pub key: String,
    pub name: String,
}

/// One fact read out of the conversation's inbound messages for the thread
/// view: `kind` is `deadline`, `date`, `case`, or `attachments`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InboxFactView {
    pub kind: String,
    pub label: String,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectOption {
    pub id: String,
    pub label: String,
}

fn default_page_size() -> u32 {
    50
}

/// Conversations on one inbox page. The read runs in a server function.
#[cfg(feature = "server")]
const PAGE_SIZE: u16 = 50;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Independent URL filters, one per rail group.
pub struct InboxPage {
    /// Open Conversations per view, from the list's own scoped query. Only the Firm Inbox counts.
    #[serde(default)]
    pub counts: InboxCounts,
    #[serde(default)]
    pub mailbox_filter: Option<String>,
    #[serde(default)]
    pub work_queue: Option<String>,
    #[serde(default)]
    pub search: Option<String>,
    #[serde(default)]
    pub mailboxes: Vec<MailboxOption>,
    pub role: ViewerRole,
    pub title: String,
    pub rows: Vec<InboxRowView>,
    pub base_href: String,
    /// Rows skipped (`page[offset]`).
    #[serde(default)]
    pub offset: u64,
    /// Conversations matching the filters, including other pages.
    #[serde(default)]
    pub total_rows: u64,
    /// Rows on one page. The offset links step by this.
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    pub channel_filter: Option<String>,
    #[serde(default)]
    pub unread_only: bool,
    #[serde(default)]
    pub brand_filter: Option<String>,
    #[serde(default)]
    pub direction_filter: Option<String>,
    /// Whether the `?attachments=true` filter is on — rows with a filed
    /// attachment only (LAW-238 D3).
    #[serde(default)]
    pub attachments_only: bool,
    /// Whether the Sent folder (`?sent=true`) is selected.
    #[serde(default)]
    pub sent_only: bool,
    /// Whether the Trash folder (`?trash=true`) is selected. Every other
    /// view leaves trashed conversations out.
    #[serde(default)]
    pub trash_only: bool,
    #[serde(default)]
    pub brands: Vec<BrandOption>,
    #[serde(default)]
    pub channels: Vec<String>,
    /// The Project code when this workspace lists one Project's inbox — the
    /// reading pane fetches through the Project-scoped server function.
    #[serde(default)]
    pub project_code: Option<String>,
    #[serde(default)]
    pub project_client: Option<String>,
    #[serde(default)]
    pub project_tabs: Vec<crate::sections::page::PageTab>,
    #[serde(default)]
    pub logged_communications_href: Option<String>,
    pub error: Option<String>,
    /// Where the compose dialog posts a new text; absent unless this viewer
    /// may text a new number and the deployment's number is registered.
    #[serde(default)]
    pub compose_action: Option<String>,
    #[serde(default)]
    pub csrf_token: String,
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    #[serde(default)]
    pub tokens_href: String,
    #[serde(default)]
    pub firm_name: String,
    /// The redesigned shell's person menu, firm switcher and sidebar counts.
    #[serde(default)]
    pub(crate) shell: InboxShell,
}

/// What the redesigned shell around the inbox needs: the signed-in person, their Firms and the sidebar counts.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InboxShell {
    pub person: Option<crate::redesign::ShellPerson>,
    pub firms: Vec<(uuid::Uuid, String)>,
    pub counts: crate::workspace_agenda::Counts,
}

/// The shell's data for this request. A failed count or name lookup leaves that part empty rather than failing the
/// inbox.
#[cfg(feature = "server")]
pub(crate) async fn inbox_shell(role: ViewerRole) -> InboxShell {
    // A render with no application store (the hudson Project preview) has no shell to load.
    let Some(db) = try_consume_context::<store::application_store::ApplicationStore>() else {
        return InboxShell::default();
    };
    let person = crate::workspace_agenda::shell_person(&db, person_id().await, role)
        .await
        .ok()
        .flatten();
    // The counts and firm switcher are a lawyer's; `project_scope` refuses anyone else with a 403, which would stamp
    // that status on a client's or clerk's page.
    if !role.is_lawyer_tier() {
        return InboxShell {
            person,
            ..InboxShell::default()
        };
    }
    let Ok(scope) = crate::workspace_agenda::project_scope(&db).await else {
        return InboxShell {
            person,
            ..InboxShell::default()
        };
    };
    let counts = crate::workspace_agenda::workspace_counts(&scope.projects)
        .await
        .unwrap_or_default();
    InboxShell {
        person,
        firms: scope.firms,
        counts,
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GmailArchiveView {
    action: String,
    ready: bool,
    configured: bool,
    all_archived: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GmailDraftView {
    action: String,
    submission: String,
    message: String,
    configured: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Independent conversation facts the thread renders.
pub struct InboxThreadPage {
    #[serde(default)]
    pub gmail_archive: Option<GmailArchiveView>,
    #[serde(default)]
    pub gmail_draft: Option<GmailDraftView>,
    #[serde(default)]
    pub filing: Option<crate::inbox_thread_filing::ThreadFilingView>,
    #[serde(default)]
    pub workspace_conversation: Option<String>,
    #[serde(default)]
    pub work: InboxWorkView,
    #[serde(default)]
    pub mailbox: Option<MailboxOption>,
    /// The redesigned shell around the full conversation page; empty for the reading pane, which sits in the list's.
    #[serde(default)]
    pub(crate) shell: InboxShell,
    pub role: ViewerRole,
    pub title: String,
    #[serde(default)]
    pub project_code: Option<String>,
    #[serde(default)]
    pub brand_key: Option<String>,
    #[serde(default)]
    pub provider_account: String,
    #[serde(default)]
    pub source_page: Option<String>,
    #[serde(default)]
    pub sender: String,
    #[serde(default)]
    pub contact_href: Option<String>,
    #[serde(default)]
    pub interaction_type: String,
    #[serde(default)]
    pub provider_post_id: Option<String>,
    #[serde(default)]
    pub provider_thread_ref: Option<String>,
    pub channel: String,
    pub assignee: String,
    /// The assigned Project's page; absent while the conversation is
    /// unassigned.
    #[serde(default)]
    pub project_href: Option<String>,
    pub unread: bool,
    pub delivery: String,
    pub next_action: String,
    pub bodies_visible: bool,
    pub messages: Vec<InboxMessageView>,
    /// Dates, case numbers, and an attachments count read from the inbound
    /// messages; empty when bodies are hidden.
    #[serde(default)]
    pub facts: Vec<InboxFactView>,
    pub projects: Vec<ProjectOption>,
    pub assign_action: Option<String>,
    pub can_attribute: bool,
    pub note_action: Option<String>,
    pub reply_action: Option<String>,
    /// The composer's Draft with AI endpoint: set for a Lawyer, Admin, or Owner who may reply here.
    #[serde(default)]
    pub assistant_reply_action: Option<String>,
    /// Where an Owner or Admin posts the email of the Person who owns this
    /// text's number; absent once a Person is linked or for other channels.
    #[serde(default)]
    pub link_phone_action: Option<String>,
    /// Where an Owner, Lawyer, or Clerk posts to move the conversation to
    /// the trash or restore it.
    #[serde(default)]
    pub trash_action: Option<String>,
    /// Whether the conversation is in the trash.
    #[serde(default)]
    pub trashed: bool,
    pub csrf_token: String,
    pub error: Option<String>,
    /// The project just assigned from this page — the `?assigned=` flash the
    /// assign form's success redirect returns with, shown as a confirmation
    /// while the form stays up.
    #[serde(default)]
    pub assigned: Option<String>,
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    #[serde(default)]
    pub tokens_href: String,
    #[serde(default)]
    pub firm_name: String,
}

#[cfg(feature = "server")]
pub(crate) async fn chrome() -> (Option<crate::components::AppLogo>, String, String) {
    (
        crate::app_chrome::app_logo_from_context().await,
        crate::app_chrome::app_tokens_href_from_context().await,
        crate::app_chrome::firm_name_from_context().await,
    )
}

#[cfg(feature = "server")]
pub(crate) async fn person_id() -> Option<uuid::Uuid> {
    dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::portal_project_list::PersonId>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::Extension(pid)| pid.0)
    .and_then(|raw| raw.parse().ok())
}

#[cfg(feature = "server")]
/// The Surreal handle: a request extension on the reading pane's directly
/// mounted endpoints, which run outside the page's Dioxus runtime, else the
/// render's context provider.
#[cfg(feature = "server")]
async fn application_store() -> store::application_store::ApplicationStore {
    match dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<store::application_store::ApplicationStore>,
        _,
    >()
    .await
    {
        Ok(axum::Extension(application_store)) => application_store,
        Err(_) => consume_context::<store::application_store::ApplicationStore>(),
    }
}

#[cfg(feature = "server")]
pub(crate) async fn csrf_token() -> String {
    dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<crate::csrf::CsrfToken>, _>()
        .await
        .map(|axum::Extension(token)| token.0)
        .unwrap_or_default()
}

#[cfg(feature = "server")]
pub(crate) async fn query_error() -> Option<String> {
    #[derive(serde::Deserialize, Default)]
    struct Flash {
        error: Option<String>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Flash>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(flash)| flash.error)
}

/// The project a successful assign just landed on — the `?assigned=` flash the
/// assign form's redirect returns with.
#[cfg(feature = "server")]
async fn query_assigned() -> Option<String> {
    #[derive(serde::Deserialize, Default)]
    struct Flash {
        assigned: Option<String>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Flash>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(flash)| flash.assigned)
        .filter(|code| !code.is_empty())
}

#[cfg(feature = "server")]
async fn selected_channel() -> Option<String> {
    #[derive(serde::Deserialize, Default)]
    struct InboxFilter {
        channel: Option<String>,
    }
    let filter =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<InboxFilter>, _>()
            .await
            .ok()
            .map(|axum::extract::Query(filter)| filter)?;
    filter
        .channel
        .filter(|channel| inbox_channels().contains(channel))
}

#[cfg(feature = "server")]
async fn selected_brand() -> Option<String> {
    #[derive(serde::Deserialize, Default)]
    struct InboxFilter {
        brand: Option<String>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<InboxFilter>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(filter)| filter.brand)
        .filter(|brand| !brand.trim().is_empty())
}

#[cfg(feature = "server")]
async fn unread_only() -> bool {
    #[derive(serde::Deserialize, Default)]
    struct Filter {
        unread: Option<bool>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Filter>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(filter)| filter.unread)
        .unwrap_or(false)
}

#[cfg(feature = "server")]
async fn selected_direction() -> Option<String> {
    #[derive(serde::Deserialize, Default)]
    struct Filter {
        direction: Option<String>,
    }
    let filter =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Filter>, _>()
            .await
            .ok()
            .map(|axum::extract::Query(filter)| filter)?;
    filter.direction.filter(|direction| {
        matches!(
            direction.as_str(),
            store::inbox::direction::INBOUND
                | store::inbox::direction::OUTBOUND
                | store::inbox::direction::INTERNAL
        )
    })
}

#[cfg(feature = "server")]
async fn attachments_only() -> bool {
    #[derive(serde::Deserialize, Default)]
    struct Filter {
        attachments: Option<bool>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Filter>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(filter)| filter.attachments)
        .unwrap_or(false)
}

#[cfg(feature = "server")]
async fn sent_only() -> bool {
    #[derive(serde::Deserialize, Default)]
    struct Filter {
        sent: Option<bool>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Filter>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(filter)| filter.sent)
        .unwrap_or(false)
}

#[cfg(feature = "server")]
async fn trash_only() -> bool {
    #[derive(serde::Deserialize, Default)]
    struct Filter {
        trash: Option<bool>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<Filter>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(filter)| filter.trash)
        .unwrap_or(false)
}

/// Where the trash control posts, for the roles that may use it.
#[cfg(feature = "server")]
fn trash_action(role: ViewerRole, conversation_id: uuid::Uuid) -> Option<String> {
    matches!(
        role,
        ViewerRole::Owner | ViewerRole::Lawyer | ViewerRole::Clerk
    )
    .then(|| format!("/app/inbox/{conversation_id}/trash"))
}

/// The filters in effect on one inbox list — what every rail link carries
/// forward except the one it changes.
#[derive(Clone, Copy, Default)]
#[allow(clippy::struct_excessive_bools)] // Mirrors InboxPage's independent URL filters.
struct Filters<'a> {
    mailbox: Option<&'a str>,
    work_queue: Option<&'a str>,
    search: Option<&'a str>,
    channel: Option<&'a str>,
    brand: Option<&'a str>,
    unread: bool,
    direction: Option<&'a str>,
    attachments: bool,
    sent: bool,
    trash: bool,
}

impl<'a> Filters<'a> {
    fn of(page: &'a InboxPage) -> Self {
        Self {
            mailbox: page.mailbox_filter.as_deref(),
            work_queue: page.work_queue.as_deref(),
            search: page.search.as_deref(),
            channel: page.channel_filter.as_deref(),
            brand: page.brand_filter.as_deref(),
            unread: page.unread_only,
            direction: page.direction_filter.as_deref(),
            attachments: page.attachments_only,
            sent: page.sent_only,
            trash: page.trash_only,
        }
    }

    fn href(self, base: &str) -> String {
        let href = filter_href(
            base,
            self.channel,
            self.brand,
            self.unread,
            self.direction,
            self.attachments,
            self.sent,
        );
        let mut href = href;
        for (key, value) in [
            ("mailbox", self.mailbox),
            ("work", self.work_queue),
            ("q", self.search),
            ("trash", self.trash.then_some("true")),
        ] {
            if let Some(value) = value {
                let join = if href.contains('?') { '&' } else { '?' };
                let encoded = percent_encoding::utf8_percent_encode(
                    value,
                    percent_encoding::NON_ALPHANUMERIC,
                );
                let _ = write!(href, "{join}{key}={encoded}");
            }
        }
        href
    }

    fn mailbox_href(self, base: &str, mailbox: Option<&'a str>) -> String {
        Self { mailbox, ..self }.href(base)
    }
}

fn filter_href(
    base: &str,
    channel: Option<&str>,
    brand: Option<&str>,
    unread: bool,
    direction: Option<&str>,
    attachments: bool,
    sent: bool,
) -> String {
    let mut parameters = Vec::new();
    for (key, value) in [
        ("channel", channel),
        ("brand", brand),
        ("direction", direction),
    ] {
        if let Some(value) = value {
            let encoded =
                percent_encoding::utf8_percent_encode(value, percent_encoding::NON_ALPHANUMERIC);
            parameters.push(format!("{key}={encoded}"));
        }
    }
    if unread {
        parameters.push("unread=true".into());
    }
    if attachments {
        parameters.push("attachments=true".into());
    }
    if sent {
        parameters.push("sent=true".into());
    }
    if parameters.is_empty() {
        base.to_string()
    } else {
        format!("{base}?{}", parameters.join("&"))
    }
}

/// One `(label, href, active, channel)` rail link for [`inbox_rail_group`];
/// a channel link carries its channel so the rail draws that channel's icon.
type RailOption = (String, String, bool, Option<String>);

fn rail_option(label: &str, href: String, active: bool) -> RailOption {
    (label.to_string(), href, active, None)
}

/// A rail link to one channel, drawn with that channel's icon.
fn channel_option(channel: &str, href: String, active: bool) -> RailOption {
    (channel.to_string(), href, active, Some(channel.to_string()))
}

/// A channel's display name: the provider's own spelling, else the stored
/// lowercase value.
fn channel_name(channel: &str) -> &str {
    match channel {
        "email" => "Email",
        "sms" => "Text",
        "voice" => "Voice",
        "facebook" => "Facebook",
        "instagram" => "Instagram",
        "threads" => "Threads",
        "youtube" => "YouTube",
        "tiktok" => "TikTok",
        "x" => "X",
        other => other,
    }
}

/// A channel's icon, decorative — the surrounding text or a visually hidden
/// label names the channel. Social channels draw the provider's own mark;
/// email, text, and voice draw the shared envelope, bubble, and handset.
fn channel_icon(channel: &str) -> Element {
    let icon = match channel {
        "email" => Some(IconName::EnvelopeFill),
        "sms" => Some(IconName::ChatDotsFill),
        "voice" => Some(IconName::TelephoneFill),
        "youtube" => Some(IconName::YouTube),
        "x" => Some(IconName::X),
        _ => None,
    };
    rsx! {
        span { class: "inbox-channel-icon", "data-channel": "{channel}", "aria-hidden": "true",
            if let Some(name) = icon {
                Icon { name }
            } else {
                SocialMarkGlyph { label: channel_name(channel).to_string() }
            }
        }
    }
}

/// One folder-rail group: a titled nav of stacked filter links, each carrying
/// `aria-current` when it is the filter in effect. The URL-query hrefs are
/// unchanged from the inline filter rows this rail replaced, so links stay
/// shareable and the browser e2e selectors keep working.
fn inbox_rail_group(aria_label: &str, title: &str, options: &[RailOption]) -> Element {
    rsx! {
        nav { class: "inbox-rail__group", "aria-label": "{aria_label}",
            h2 { class: "inbox-rail__title", "{title}" }
            ul {
                for (label, href, active, channel) in options.iter() {
                    li {
                        a {
                            class: if *active { "inbox-rail__link inbox-rail__link--active" } else { "inbox-rail__link" },
                            href: "{href}",
                            "aria-current": active.then_some("true"),
                            if let Some(channel) = channel.as_deref() {
                                {channel_icon(channel)}
                                "{channel_name(channel)}"
                            } else {
                                "{label}"
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(any(feature = "server", test))]
fn channel_matches(row_channel: &str, selected: Option<&str>) -> bool {
    selected.is_none_or(|channel| channel == row_channel)
}

#[cfg(any(feature = "server", test))]
fn brand_matches(row_brand: Option<&str>, selected: Option<&str>) -> bool {
    selected.is_none_or(|brand| row_brand == Some(brand))
}

#[cfg(any(feature = "server", test))]
fn direction_matches(row_direction: &str, selected: Option<&str>) -> bool {
    selected.is_none_or(|direction| direction == row_direction)
}

#[cfg(feature = "server")]
fn row_matches(
    row: &store::inbox::IntakeRow,
    channel_filter: Option<&str>,
    brand_filter: Option<&str>,
    unread_only: bool,
    direction_filter: Option<&str>,
    attachments_only: bool,
    sent_only: bool,
) -> bool {
    channel_matches(&row.channel, channel_filter)
        && brand_matches(row.brand_key.as_deref(), brand_filter)
        && (!unread_only || row.unread)
        && direction_matches(&row.direction, direction_filter)
        && (!attachments_only || row.has_attachments)
        && (!sent_only || row.sent)
}

#[cfg(feature = "server")]
fn inbox_brands(rows: &[store::inbox::IntakeRow]) -> Vec<String> {
    let mut brands = rows
        .iter()
        .filter_map(|row| row.brand_key.clone())
        .collect::<Vec<_>>();
    brands.sort();
    brands.dedup();
    brands
}

/// Each Brand key as a switcher option, named from its Brand row and falling
/// back to the key itself when the row cannot be read.
#[cfg(feature = "server")]
async fn brand_options(
    application_store: &store::application_store::ApplicationStore,
    keys: Vec<String>,
) -> Vec<BrandOption> {
    let mut options = Vec::with_capacity(keys.len());
    for key in keys {
        let name = store::brands::find_by_key(application_store, &key)
            .await
            .ok()
            .flatten()
            .map_or_else(|| key.clone(), |brand| brand.name);
        options.push(BrandOption { key, name });
    }
    options
}

/// The facts the thread view surfaces from a conversation's inbound
/// messages: deadlines first, then other dates, case numbers, and a count of
/// attachments. Outbound and internal messages are the firm's own words and
/// are not read.
#[cfg(any(feature = "server", test))]
fn correspondence_facts(messages: &[InboxMessageView]) -> Vec<InboxFactView> {
    let mut read = store::correspondence::CorrespondenceFacts::default();
    let inbound = messages
        .iter()
        .filter(|message| message.direction == "inbound");
    let mut attachments = 0;
    for message in inbound {
        read.merge(store::correspondence::read(&message.body));
        attachments += message.attachments.len();
    }
    let fact = |kind: &str, label: String| InboxFactView {
        kind: kind.into(),
        label,
    };
    let mut dates = read.dates;
    dates.sort_by_key(|detected| (!detected.deadline, detected.date));
    let mut facts = dates
        .into_iter()
        .map(|detected| {
            let day = detected.date.format("%b %-d, %Y").to_string();
            if detected.deadline {
                fact("deadline", format!("Deadline? {day}"))
            } else {
                fact("date", day)
            }
        })
        .collect::<Vec<_>>();
    facts.extend(
        read.case_numbers
            .into_iter()
            .map(|number| fact("case", format!("Case {number}"))),
    );
    if attachments > 0 {
        let noun = if attachments == 1 {
            "attachment"
        } else {
            "attachments"
        };
        facts.push(fact("attachments", format!("{attachments} {noun}")));
    }
    facts
}

#[cfg(feature = "server")]
fn inbox_channels() -> Vec<String> {
    vec![
        store::inbox::channel::EMAIL.into(),
        store::inbox::channel::SMS.into(),
        store::inbox::channel::VOICE.into(),
        store::inbox::channel::FACEBOOK.into(),
        store::inbox::channel::INSTAGRAM.into(),
        store::inbox::channel::THREADS.into(),
        store::inbox::channel::YOUTUBE.into(),
        store::inbox::channel::TIKTOK.into(),
        store::inbox::channel::X.into(),
    ]
}

/// A message's date as a mail client's list prints it: the time on the day it
/// arrived ("3:42 PM"), the month and day within the year ("Oct 11"), and the
/// numeric date before that ("9/10/25"). Times are UTC, as the full title says.
#[must_use]
pub fn mail_date(at: chrono::DateTime<chrono::Utc>, now: chrono::DateTime<chrono::Utc>) -> String {
    use chrono::Datelike as _;
    if at.date_naive() == now.date_naive() {
        at.format("%-I:%M %p").to_string()
    } else if at.year() == now.year() {
        at.format("%b %-d").to_string()
    } else {
        at.format("%-m/%-d/%y").to_string()
    }
}

#[cfg(feature = "server")]
fn row_view(row: &store::inbox::IntakeRow, href: String) -> InboxRowView {
    let date = row.email_sent_at.unwrap_or(row.updated_at);
    InboxRowView {
        work: work_view(&row.work),
        mailbox_address: row.mailbox_address.clone(),
        id: row.id.to_string(),
        href,
        channel: row.channel.clone(),
        brand_key: row.brand_key.clone(),
        assignee: row.assignee.clone(),
        unread: row.unread,
        delivery: row.delivery.clone(),
        next_action: row.next_action.clone(),
        subject: row
            .subject
            .clone()
            .filter(|subject| !subject.trim().is_empty())
            .unwrap_or_else(|| "(no subject)".into()),
        sender: row.contact.as_ref().map_or_else(
            || {
                row.external_name
                    .clone()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or_else(|| row.external_address.clone())
            },
            contact_label,
        ),
        updated: date.format("%b %-d, %H:%M UTC").to_string(),
        updated_short: mail_date(date, chrono::Utc::now()),
        updated_iso: date.to_rfc3339(),
        direction: row.direction.clone(),
        has_attachments: row.has_attachments,
        sent: row.sent,
        preview: row.preview.clone(),
        person: row.person.as_ref().map(|person| InboxPersonView {
            name: person.name.clone(),
        }),
    }
}

/// A client-tier account can be created for any external sender.
#[cfg(feature = "server")]
fn contact_label(contact: &store::inbox::ContactLink) -> String {
    if contact.role == "client" {
        contact.name.clone()
    } else {
        format!("{} ({})", contact.name, contact.role)
    }
}

#[cfg(feature = "server")]
fn message_view(message: &store::inbox::Message) -> InboxMessageView {
    InboxMessageView {
        filing_status: None,
        id: message.id.to_string(),
        direction: message.direction.clone(),
        body: message.body.clone(),
        delivery: message.delivery_state.clone(),
        internal: message.direction == store::inbox::direction::INTERNAL,
        visibility: message.visibility.clone(),
        occurred_label: crate::components::utc_label(&message.occurred_at),
        automated: message.direction == store::inbox::direction::OUTBOUND
            && message.author_person_id.is_none(),
        occurred_at: message.occurred_at.clone(),
        provider_message_id: message
            .provider_message_id
            .clone()
            .or_else(|| message.provider_ref.clone()),
        filing: None,
        attachments: Vec::new(),
    }
}

/// The attachments one transcript Message renders, as the thread page
/// receives them: provider links retain their names and order; older primary
/// and provenance slots fill any gaps. Document assets link to their revision;
/// bare Inbox assets use the Project/Conversation/Message-authorized download.
#[cfg(feature = "server")]
#[must_use]
fn thread_attachment_views(
    code: &str,
    project_id: uuid::Uuid,
    conversation_id: uuid::Uuid,
    message_id: uuid::Uuid,
    assets: &[store::assets::AttachmentMetadata],
    linked: Vec<store::inbox::MessageAttachment>,
) -> Vec<InboxAttachmentView> {
    attachment_views(assets, linked, |id, asset| {
        if asset.is_some_and(|asset| asset.project_id == Some(project_id)) {
            format!("/app/projects/{code}/documents/{id}")
        } else {
            format!("/app/api/projects/{project_id}/inbox/{conversation_id}/messages/{message_id}/attachments/{id}")
        }
    })
}

/// Linked attachments first, in provider order, then any primary or filed
/// slot not already listed — each href built by `href`.
#[cfg(feature = "server")]
fn attachment_views(
    assets: &[store::assets::AttachmentMetadata],
    linked: Vec<store::inbox::MessageAttachment>,
    href: impl Fn(uuid::Uuid, Option<&store::assets::AttachmentMetadata>) -> String,
) -> Vec<InboxAttachmentView> {
    let mut attachments = Vec::new();
    let mut seen = Vec::new();
    for link in linked {
        if seen.contains(&link.asset_id) {
            continue;
        }
        seen.push(link.asset_id);
        let asset = assets.iter().find(|asset| asset.id == link.asset_id);
        attachments.push(InboxAttachmentView {
            filename: Some(link.filename),
            kind: asset.and_then(|asset| asset.kind.clone()),
            content_type: asset.map(|asset| asset.content_type.clone()),
            href: href(link.asset_id, asset),
        });
    }
    for asset in assets {
        if seen.contains(&asset.id) {
            continue;
        }
        seen.push(asset.id);
        attachments.push(InboxAttachmentView {
            filename: asset.filename.clone(),
            kind: asset.kind.clone(),
            content_type: Some(asset.content_type.clone()),
            href: href(asset.id, Some(asset)),
        });
    }
    attachments
}

/// A firm-inbox thread's attachments, through the firm-authorized download
/// (`/app/inbox/{conversation}/messages/{message}/attachments/{asset}`). A
/// failed lookup keeps the readable transcript.
#[cfg(feature = "server")]
async fn firm_messages_with_attachments(
    application_store: &store::application_store::ApplicationStore,
    firm_id: uuid::Uuid,
    conversation_id: uuid::Uuid,
    messages: &[store::inbox::Message],
) -> Vec<InboxMessageView> {
    let mut views = Vec::with_capacity(messages.len());
    for message in messages {
        let mut view = message_view(message);
        let primary = match message.attachment_asset_id {
            Some(asset_id) => store::assets::find_by_id(application_store, asset_id)
                .await
                .unwrap_or_default(),
            None => None,
        };
        let linked = store::inbox::message_assets(application_store, firm_id, message.id)
            .await
            .unwrap_or_default();
        let message_id = message.id;
        view.attachments = attachment_views(primary.map(Into::into).as_slice(), linked, |id, _| {
            format!("/app/inbox/{conversation_id}/messages/{message_id}/attachments/{id}")
        });
        views.push(view);
    }
    views
}

/// Resolve a Project thread's ordered Message attachments and older primary
/// or provenance slots. A failed lookup keeps the readable transcript and
/// whatever attachment sources remain available.
#[cfg(feature = "server")]
async fn thread_messages_with_attachments(
    application_store: &store::application_store::ApplicationStore,
    code: &str,
    project_id: uuid::Uuid,
    firm_id: uuid::Uuid,
    conversation_id: uuid::Uuid,
    messages: &[store::inbox::Message],
) -> Vec<InboxMessageView> {
    let mut views = Vec::with_capacity(messages.len());
    for message in messages {
        let mut view = message_view(message);
        let linked = store::inbox::message_assets(application_store, firm_id, message.id)
            .await
            .unwrap_or_default();
        let assets = store::assets::project_inbox_attachments(
            application_store,
            project_id,
            message.id,
            message.attachment_asset_id,
            &linked,
        )
        .await
        .unwrap_or_default();
        view.attachments = thread_attachment_views(
            code,
            project_id,
            conversation_id,
            message.id,
            &assets,
            linked,
        );
        views.push(view);
    }
    views
}

/// The link text for one inline attachment: its filename, falling back to
/// "Untitled attachment", with the kind in parentheses when the asset
/// carries one.
#[must_use]
fn attachment_label(attachment: &InboxAttachmentView) -> String {
    let name = attachment
        .filename
        .as_deref()
        .unwrap_or("Untitled attachment");
    match attachment.kind.as_deref() {
        Some(kind) if !kind.is_empty() => format!("{name} ({kind})"),
        _ => name.to_string(),
    }
}

/// Whether an attachment renders inline as an image: an `image/*` MIME type,
/// else a common browser image extension on its filename. HEIC and TIFF stay
/// links — most browsers cannot draw them.
#[must_use]
fn is_inline_image(attachment: &InboxAttachmentView) -> bool {
    const RENDERABLE: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "avif"];
    if let Some(content_type) = attachment.content_type.as_deref() {
        let content_type = content_type.to_ascii_lowercase();
        return content_type.starts_with("image/")
            && RENDERABLE.iter().any(|kind| content_type.ends_with(kind));
    }
    attachment
        .filename
        .as_deref()
        .and_then(|name| name.rsplit_once('.'))
        .is_some_and(|(_, extension)| RENDERABLE.contains(&extension.to_ascii_lowercase().as_str()))
}

/// Starting a text needs a viewer whose role may send one and a deployment
/// whose SMS number is in the Brand phone-number registry — the same three
/// facts `POST /app/inbox/texts` checks, so the dialog is offered only when a
/// send could succeed. The server re-checks authority on submit.
#[cfg(feature = "server")]
async fn compose_action(role: ViewerRole) -> Option<String> {
    if !matches!(role, ViewerRole::Owner | ViewerRole::Admin) {
        return None;
    }
    let number = std::env::var("NAVIGATOR_SMS_NUMBER")
        .ok()
        .map(|number| number.trim().to_string())
        .filter(|number| !number.is_empty())?;
    let registry = store::postgres::PostgresDb::from_env().await.ok()?;
    store::brand_phone_numbers::find_by_number(&registry, &number)
        .await
        .ok()
        .flatten()
        .map(|_| format!("{INBOX_PATH}/texts"))
}

#[cfg(feature = "server")]
async fn page_offset() -> u64 {
    #[derive(serde::Deserialize, Default)]
    struct PageQuery {
        #[serde(
            default,
            rename = "page[offset]",
            deserialize_with = "crate::components::pagination::deserialize_lenient_u64"
        )]
        offset: Option<u64>,
    }
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<PageQuery>, _>()
        .await
        .ok()
        .and_then(|axum::extract::Query(query)| query.offset)
        .unwrap_or(0)
}

#[cfg(feature = "server")]
#[derive(serde::Deserialize, Default)]
struct WorkQuery {
    mailbox: Option<String>,
    work: Option<String>,
    q: Option<String>,
}

#[cfg(feature = "server")]
async fn selected_inbox_work() -> WorkQuery {
    let query =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<WorkQuery>, _>()
            .await
            .map(|axum::extract::Query(query)| query)
            .unwrap_or_default();
    let search = query
        .q
        .map(|value| value.trim().chars().take(120).collect::<String>())
        .filter(|value| !value.is_empty());
    let mailbox_filter = query
        .mailbox
        .filter(|value| value == "firm" || value.parse::<uuid::Uuid>().is_ok());
    let work_queue = query.work.filter(|value| {
        matches!(
            value.as_str(),
            "mine" | "unassigned" | "review" | "snoozed" | "done"
        )
    });
    WorkQuery {
        mailbox: mailbox_filter,
        work: work_queue,
        q: search,
    }
}

#[cfg(feature = "server")]
async fn inbox_mailbox_options(actor: uuid::Uuid) -> Result<Vec<MailboxOption>, ServerFnError> {
    let mut mailboxes = Vec::new();
    for mailbox in store::inbox::mailboxes::visible_mailboxes(actor)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?
    {
        mailboxes.push(mailbox_option(actor, mailbox).await);
    }
    Ok(mailboxes)
}

/// The open totals for Inbox, Assigned to me and Needs review in the selected mailbox. Each runs the list's
/// own query, so a count never includes a Conversation this viewer could not open.
#[cfg(feature = "server")]
async fn inbox_counts(
    db: &store::application_store::ApplicationStore,
    actor: uuid::Uuid,
    filters: store::inbox::IntakeFilters<'_>,
) -> Result<InboxCounts, ServerFnError> {
    let scope = store::inbox::IntakeFilters {
        mailbox: filters.mailbox,
        firm_inbox_only: filters.firm_inbox_only,
        ..Default::default()
    };
    let mut totals = [0; 3];
    for (total, queue) in totals.iter_mut().zip([None, Some("mine"), Some("review")]) {
        *total = store::inbox::intake_page(
            db,
            actor,
            store::inbox::IntakeFilters {
                work_queue: queue,
                ..scope
            },
            0,
            1,
        )
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?
        .total;
    }
    let [inbox, mine, review] = totals;
    Ok(InboxCounts {
        inbox,
        mine,
        review,
    })
}

/// Owner list.
#[server]
pub async fn owner_inbox_page() -> Result<InboxPage, ServerFnError> {
    let role = crate::admin_listing::require_firm_person().await?;
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let actor = person_id()
        .await
        .ok_or_else(|| ServerFnError::new("owner access required"))?;
    let channel_filter = selected_channel().await;
    let unread_only = unread_only().await;
    let brand_filter = selected_brand().await;
    let direction_filter = selected_direction().await;
    let attachments_only = attachments_only().await;
    let sent_only = sent_only().await;
    let trash_only = trash_only().await;
    let brands = store::inbox::intake_brands(&application_store, actor)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let brand_filter = brand_filter.filter(|brand| brands.contains(brand));
    let brands = brand_options(&application_store, brands).await;
    let WorkQuery {
        mailbox: mailbox_filter,
        work: work_queue,
        q: search,
    } = selected_inbox_work().await;
    let mailboxes = inbox_mailbox_options(actor).await?;
    let filters = store::inbox::IntakeFilters {
        mailbox: mailbox_filter.as_ref().and_then(|value| value.parse().ok()),
        firm_inbox_only: mailbox_filter.as_deref() == Some("firm"),
        work_queue: work_queue.as_deref(),
        search: search.as_deref(),
        brand: brand_filter.as_deref(),
        channel: channel_filter.as_deref(),
        direction: direction_filter.as_deref(),
        unread_only,
        attachments_only,
        sent_only,
        trash_only,
    };
    let requested = page_offset().await;
    let aligned = requested / u64::from(PAGE_SIZE) * u64::from(PAGE_SIZE);
    let page = store::inbox::intake_page(&application_store, actor, filters, aligned, PAGE_SIZE)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let (offset, _, _) =
        crate::components::pagination::position(aligned, u64::from(PAGE_SIZE), page.total);
    let page = if offset == aligned {
        page
    } else {
        store::inbox::intake_page(&application_store, actor, filters, offset, PAGE_SIZE)
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?
    };
    let counts = inbox_counts(&application_store, actor, filters).await?;
    let (logo, tokens_href, firm_name) = chrome().await;
    Ok(InboxPage {
        counts,
        mailbox_filter,
        work_queue,
        search,
        mailboxes,
        role,
        title: "Inbox".into(),
        base_href: INBOX_PATH.into(),
        offset,
        total_rows: page.total,
        page_size: u32::from(PAGE_SIZE),
        channel_filter,
        unread_only,
        brand_filter,
        direction_filter,
        attachments_only,
        sent_only,
        trash_only,
        brands,
        channels: inbox_channels(),
        project_code: None,
        project_client: None,
        project_tabs: Vec::new(),
        logged_communications_href: None,
        rows: page
            .rows
            .iter()
            .map(|row| row_view(row, format!("/app/inbox/{}", row.id)))
            .collect(),
        error: query_error().await,
        compose_action: compose_action(role).await,
        csrf_token: csrf_token().await,
        logo,
        tokens_href,
        firm_name,
        shell: inbox_shell(role).await,
    })
}

/// Owner conversation, with an assign control.
#[server]
pub async fn owner_inbox_thread() -> Result<InboxThreadPage, ServerFnError> {
    let axum::extract::Path(conversation_id) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Path<uuid::Uuid>, _>()
            .await
            .map_err(|_| ServerFnError::new("missing conversation"))?;
    let mut page = firm_thread_page(conversation_id).await?;
    page.shell = inbox_shell(page.role).await;
    Ok(page)
}

#[cfg(feature = "server")]
fn contact_href(role: ViewerRole, contact: Option<&store::inbox::ContactLink>) -> Option<String> {
    contact
        .filter(|_| role.is_admin_tier())
        .map(|contact| format!("{}/{}", crate::person_show::DETAIL_PATH, contact.person_id))
}

#[cfg(feature = "server")]
/// The thread's sender line: the contact's display label when the address is
/// linked, else the conversation's own name, else its raw address.
fn sender_line(detail: &store::inbox::IntakeDetail) -> String {
    detail.contact.as_ref().map_or_else(
        || {
            detail
                .conversation
                .external_name
                .clone()
                .unwrap_or_else(|| detail.conversation.external_address.clone())
        },
        contact_label,
    )
}

/// The assigned confirmation names the Project when the redirect carried one
/// of the picker's codes; a stale or foreign code stays verbatim.
#[cfg(feature = "server")]
fn assigned_confirmation(projects: &[store::inbox::ProjectChoice], code: String) -> String {
    projects
        .iter()
        .find(|project| project.code == code)
        .map_or_else(|| code, |project| project.name.clone())
}

/// The picker is open-only. The current assignment can name a closed or archived Project.
#[cfg(feature = "server")]
async fn firm_assigned_project(
    application_store: &store::application_store::ApplicationStore,
    actor: uuid::Uuid,
    role: store::persons::Role,
    conversation: &store::inbox::Conversation,
) -> Option<store::projects::Project> {
    match conversation.project_id {
        Some(project_id)
            if conversation.mailbox_id.is_none()
                || store::access::can_see_project(
                    application_store,
                    Some(actor),
                    role,
                    project_id,
                )
                .await
                .unwrap_or(false) =>
        {
            store::projects::find_by_id(application_store, project_id)
                .await
                .ok()
                .flatten()
        }
        _ => None,
    }
}

#[cfg(feature = "server")]
async fn thread_mailbox(actor: uuid::Uuid, id: Option<uuid::Uuid>) -> Option<MailboxOption> {
    let id = id?;
    let mailbox = store::inbox::mailboxes::visible_mailboxes(actor)
        .await
        .ok()?
        .into_iter()
        .find(|candidate| candidate.id == id)?;
    Some(mailbox_option(actor, mailbox).await)
}

#[cfg(feature = "server")]
async fn mailbox_filing_progress(
    application_store: &store::application_store::ApplicationStore,
    actor: uuid::Uuid,
    role: store::persons::Role,
    detail: &store::inbox::IntakeDetail,
    mailbox: Option<&MailboxOption>,
    messages: &mut [InboxMessageView],
) -> Result<Option<GmailArchiveView>, ServerFnError> {
    if detail.conversation.mailbox_id.is_none() {
        return Ok(None);
    }
    let mut ready = !messages.is_empty();
    let mut all_archived = ready;
    for view in messages {
        if let Some(message) = detail
            .messages
            .iter()
            .find(|message| message.id.to_string() == view.id)
        {
            let filing = store::inbox::filing::message_filing(
                application_store,
                actor,
                role,
                &detail.conversation,
                message,
            )
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?;
            ready &= filing.evidence.is_some();
            all_archived &= filing.status == store::inbox::filing::FilingStatus::Archived;
            view.filing_status = Some(filing.status.label().into());
        }
    }
    let owns_gmail = mailbox.is_some_and(|mailbox| mailbox.personal && mailbox.manage)
        && detail
            .conversation
            .provider_thread_ref
            .as_deref()
            .is_some_and(|id| id.starts_with("gmail:"));

    Ok(owns_gmail.then(|| GmailArchiveView {
        action: format!("{INBOX_PATH}/{}/gmail/archive", detail.conversation.id),
        ready,
        configured: [
            "NAVIGATOR_GMAIL_ARCHIVE_CLIENT_ID",
            "NAVIGATOR_GMAIL_ARCHIVE_CLIENT_SECRET",
            "NAVIGATOR_GMAIL_ARCHIVE_REDIRECT_URI",
        ]
        .into_iter()
        .all(|key| std::env::var(key).is_ok_and(|value| !value.trim().is_empty())),
        all_archived,
    }))
}

#[cfg(feature = "server")]
fn gmail_draft_view(
    detail: &store::inbox::IntakeDetail,
    actor_role: store::persons::Role,
    owns_gmail_thread: bool,
) -> Option<GmailDraftView> {
    if !owns_gmail_thread
        || !actor_role.is_lawyer_tier()
        || detail.conversation.channel != store::inbox::channel::EMAIL
    {
        return None;
    }
    let message = detail.messages.iter().rev().find(|message| {
        message.direction == store::inbox::direction::INBOUND
            && message
                .provider_message_id
                .as_deref()
                .is_some_and(|id| id.contains('@'))
    })?;
    Some(GmailDraftView {
        action: format!("{INBOX_PATH}/{}/gmail/drafts", detail.conversation.id),
        submission: uuid::Uuid::now_v7().to_string(),
        message: message.id.to_string(),
        configured: [
            "NAVIGATOR_GMAIL_DRAFT_CLIENT_ID",
            "NAVIGATOR_GMAIL_DRAFT_CLIENT_SECRET",
            "NAVIGATOR_GMAIL_DRAFT_REDIRECT_URI",
        ]
        .into_iter()
        .all(|key| std::env::var(key).is_ok_and(|value| !value.trim().is_empty())),
    })
}

#[cfg(feature = "server")]
fn firm_thread_delivery(messages: &[store::inbox::Message]) -> String {
    messages
        .iter()
        .rev()
        .find(|message| message.direction == store::inbox::direction::OUTBOUND)
        .map_or_else(
            || store::inbox::delivery::RECEIVED.into(),
            |message| message.delivery_state.clone(),
        )
}

#[cfg(feature = "server")]
fn firm_thread_project_options(
    projects: &[store::projects::Project],
    firm: uuid::Uuid,
) -> Vec<ProjectOption> {
    let mut options: Vec<_> = projects
        .iter()
        .filter(|project| project.firm_id == Some(firm))
        .map(|project| ProjectOption {
            id: project.id.to_string(),
            label: format!("{} ({})", project.name, project.code),
        })
        .collect();
    options.sort_by(|a, b| a.label.cmp(&b.label));
    options
}

#[cfg(feature = "server")]
#[allow(clippy::too_many_lines)] // One literal names every field of the thread page.
async fn firm_thread_page(conversation_id: uuid::Uuid) -> Result<InboxThreadPage, ServerFnError> {
    let role = crate::admin_listing::require_firm_person().await?;
    let application_store = application_store().await;
    let actor = person_id()
        .await
        .ok_or_else(|| ServerFnError::new("owner access required"))?;
    let detail = store::inbox::intake_detail(&application_store, actor, conversation_id)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let (reply_action, assistant_reply_action, link_phone_action) =
        reply_doors(&detail, role, conversation_id);
    let (logo, tokens_href, firm_name) = chrome().await;
    let mut messages = firm_messages_with_attachments(
        &application_store,
        detail.conversation.firm_id,
        conversation_id,
        &detail.messages,
    )
    .await;
    let role_row = store::persons::find_by_id(&application_store, actor)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?
        .ok_or_else(|| ServerFnError::new("Inbox access required"))?;
    let project_choices = store::access::active_participating_projects(
        &application_store,
        Some(actor),
        role_row.role,
    )
    .await
    .map_err(ServerFnError::new)?;
    let assigned_project = firm_assigned_project(
        &application_store,
        actor,
        role_row.role,
        &detail.conversation,
    )
    .await;
    let mailbox = thread_mailbox(actor, detail.conversation.mailbox_id).await;
    let gmail_archive = mailbox_filing_progress(
        &application_store,
        actor,
        role_row.role,
        &detail,
        mailbox.as_ref(),
        &mut messages,
    )
    .await?;
    let mut open_projects =
        store::access::visible_projects(&application_store, Some(actor), role_row.role)
            .await
            .map_err(ServerFnError::new)?;
    open_projects.retain(|project| project.status == "open");
    let filing = crate::inbox_thread_filing::load(
        &application_store,
        actor,
        &detail,
        firm_thread_project_options(&open_projects, detail.conversation.firm_id),
    )
    .await?;
    Ok(InboxThreadPage {
        filing,
        gmail_draft: gmail_draft_view(&detail, role_row.role, gmail_archive.is_some()),
        gmail_archive,
        workspace_conversation: Some(conversation_id.to_string()),
        work: work_view(&detail.conversation.work),
        mailbox,
        shell: InboxShell::default(),
        role,
        project_code: None,
        title: detail
            .conversation
            .subject
            .clone()
            .unwrap_or_else(|| detail.conversation.external_address.clone()),
        brand_key: detail.conversation.brand_key.clone(),
        provider_account: detail.conversation.provider_account.clone(),
        source_page: detail.conversation.source_page.clone(),
        sender: sender_line(&detail),
        contact_href: contact_href(role, detail.contact.as_ref()),
        interaction_type: detail.conversation.interaction_type.clone(),
        provider_post_id: detail.conversation.provider_post_id.clone(),
        provider_thread_ref: detail.conversation.provider_thread_ref.clone(),
        channel: detail.conversation.channel.clone(),
        assignee: match detail.conversation.project_id {
            Some(_) => assigned_project
                .as_ref()
                .map_or_else(|| "Assigned".into(), |project| project.name.clone()),
            None => "Unassigned".into(),
        },
        project_href: assigned_project
            .as_ref()
            .map(|project| format!("/app/projects/{}", project.code)),
        unread: detail.conversation.unread,
        delivery: firm_thread_delivery(&detail.messages),
        next_action: detail.next_action,
        bodies_visible: detail.bodies_visible,
        facts: if detail.bodies_visible {
            correspondence_facts(&messages)
        } else {
            Vec::new()
        },
        messages,
        projects: firm_thread_project_options(&project_choices, detail.conversation.firm_id),
        assign_action: Some(format!("/app/inbox/{conversation_id}/assign")),
        can_attribute: matches!(role, ViewerRole::Lawyer | ViewerRole::Clerk),
        note_action: None,
        reply_action,
        assistant_reply_action,
        link_phone_action,
        trash_action: trash_action(role, conversation_id),
        trashed: detail.conversation.trashed_at.is_some(),
        csrf_token: csrf_token().await,
        error: query_error().await,
        assigned: query_assigned()
            .await
            .map(|code| assigned_confirmation(&detail.projects, code)),
        logo,
        tokens_href,
        firm_name,
    })
}

/// The thread's reply, AI draft, and phone-link actions, each present only where the viewer may use it.
#[cfg(feature = "server")]
fn reply_doors(
    detail: &store::inbox::IntakeDetail,
    role: ViewerRole,
    id: uuid::Uuid,
) -> (Option<String>, Option<String>, Option<String>) {
    let can_reply = detail.can_social_reply || detail.can_sms_reply || detail.can_matter_reply;
    (
        can_reply.then(|| format!("/app/inbox/{id}/replies")),
        (can_reply && role.is_lawyer_tier())
            .then(|| ASSISTANT_REPLY_PATH.replace("{conversation_id}", &id.to_string())),
        (detail.can_sms_reply && detail.contact.is_none())
            .then(|| format!("/app/inbox/{id}/contact")),
    )
}

#[cfg(feature = "server")]
async fn project_for_code(code: &str) -> Result<store::projects::Project, ServerFnError> {
    let application_store = application_store().await;
    store::projects::find_by_code(&application_store, code)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?
        .ok_or_else(|| ServerFnError::new("project was not found"))
}

#[cfg(feature = "server")]
async fn project_inbox_metadata(
    application_store: &store::application_store::ApplicationStore,
    actor: uuid::Uuid,
    role: ViewerRole,
    project: &store::projects::Project,
    project_code: &str,
) -> (
    Option<String>,
    Vec<crate::sections::page::PageTab>,
    Option<String>,
) {
    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };
    let viewer =
        store::access::matter_viewer(application_store, Some(actor), store_role, project.id)
            .await
            .ok()
            .flatten()
            .filter(|viewer| {
                viewer.is_firm_side() || *viewer == store::access::MatterViewer::Clerk
            });
    if let Some(viewer) = viewer {
        let client = store::entities::find_by_id(application_store, project.entity_id)
            .await
            .ok()
            .flatten()
            .map(|entity| entity.name);
        let entries = store::matter_pages::inbox_entries(application_store, project.id)
            .await
            .unwrap_or_default();
        let tabs = crate::sections::page::matter_tabs(project_code, &entries, viewer);
        let logged = viewer
            .is_firm_side()
            .then(|| crate::sections::page::MatterTab::Communications.href(project_code));
        (client, tabs, logged)
    } else {
        (None, Vec::new(), None)
    }
}

/// Project inbox list for a participant who is not a Client.
#[allow(clippy::too_many_lines)] // One page assembly; the rail, rows, and chrome each take their own lines.
#[server]
pub async fn project_inbox_page() -> Result<InboxPage, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let actor = person_id()
        .await
        .ok_or_else(|| ServerFnError::new("not allowed"))?;
    let axum::extract::Path(project_code) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Path<String>, _>()
            .await
            .map_err(|_| ServerFnError::new("missing project"))?;
    let project = project_for_code(&project_code).await?;
    let channel_filter = selected_channel().await;
    let unread_only = unread_only().await;
    let brand_filter = selected_brand().await;
    let direction_filter = selected_direction().await;
    let attachments_only = attachments_only().await;
    let sent_only = sent_only().await;
    let trash_only = trash_only().await;
    let all_rows = store::inbox::list_project(&application_store, actor, project.id)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    let (project_client, project_tabs, logged_communications_href) =
        project_inbox_metadata(&application_store, actor, role, &project, &project_code).await;
    let brands = inbox_brands(&all_rows);
    let brand_filter = brand_filter.filter(|brand| brands.contains(brand));
    let brands = brand_options(&application_store, brands).await;
    let mut rows = all_rows
        .into_iter()
        .filter(|row| {
            row.trashed == trash_only
                && row_matches(
                    row,
                    channel_filter.as_deref(),
                    brand_filter.as_deref(),
                    unread_only,
                    direction_filter.as_deref(),
                    attachments_only,
                    sent_only,
                )
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| std::cmp::Reverse(row.email_sent_at.unwrap_or(row.updated_at)));
    let total_rows = u64::try_from(rows.len()).unwrap_or(0);
    let (offset, _, _) = crate::components::pagination::position(
        page_offset().await,
        u64::from(PAGE_SIZE),
        total_rows,
    );
    let start = usize::try_from(offset).unwrap_or(0);
    let rows = rows
        .into_iter()
        .skip(start)
        .take(usize::from(PAGE_SIZE))
        .collect::<Vec<_>>();
    let (logo, tokens_href, firm_name) = chrome().await;
    Ok(InboxPage {
        counts: InboxCounts::default(),
        mailbox_filter: None,
        work_queue: None,
        search: None,
        mailboxes: Vec::new(),
        role,
        title: format!("{} inbox", project.name),
        base_href: format!("/app/projects/{project_code}/inbox"),
        offset,
        total_rows,
        page_size: u32::from(PAGE_SIZE),
        channel_filter,
        unread_only,
        brand_filter,
        direction_filter,
        attachments_only,
        sent_only,
        trash_only,
        brands,
        channels: inbox_channels(),
        project_code: Some(project_code.clone()),
        project_client,
        project_tabs,
        logged_communications_href,
        rows: rows
            .iter()
            .map(|row| {
                row_view(
                    row,
                    format!("/app/projects/{project_code}/inbox/{}", row.id),
                )
            })
            .collect(),
        error: query_error().await,
        compose_action: None,
        csrf_token: String::new(),
        logo,
        tokens_href,
        firm_name,
        shell: inbox_shell(role).await,
    })
}

/// One Project conversation.
#[server]
pub async fn project_inbox_thread() -> Result<InboxThreadPage, ServerFnError> {
    let axum::extract::Path((project_code, conversation_id)) =
        dioxus_fullstack_core::FullstackContext::extract::<
            axum::extract::Path<(String, uuid::Uuid)>,
            _,
        >()
        .await
        .map_err(|_| ServerFnError::new("missing conversation"))?;
    let mut page = project_thread_page(project_code, conversation_id).await?;
    page.shell = inbox_shell(page.role).await;
    Ok(page)
}

/// The Project reading pane's fetch: one conversation by id under its
/// Project code, the same participant authorization and shape as the
/// Project thread route.
#[server(prefix = "", endpoint = "app/projects/inbox-pane")]
pub async fn project_inbox_conversation(
    project_code: String,
    conversation_id: String,
) -> Result<InboxThreadPage, ServerFnError> {
    project_thread_page(
        project_code,
        conversation_id
            .parse()
            .map_err(|_| ServerFnError::new("missing conversation"))?,
    )
    .await
}

#[cfg(feature = "server")]
async fn project_thread_page(
    project_code: String,
    conversation_id: uuid::Uuid,
) -> Result<InboxThreadPage, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    let application_store = application_store().await;
    let actor = person_id()
        .await
        .ok_or_else(|| ServerFnError::new("not allowed"))?;
    let project = project_for_code(&project_code).await?;
    let thread =
        store::inbox::project_thread(&application_store, actor, project.id, conversation_id)
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?;
    let (logo, tokens_href, firm_name) = chrome().await;
    let trashed = thread.conversation.trashed_at.is_some();
    let mut messages = thread_messages_with_attachments(
        &application_store,
        &project_code,
        project.id,
        thread.conversation.firm_id,
        thread.conversation.id,
        &thread.messages,
    )
    .await;
    let communications = store::communications::for_project(&application_store, project.id)
        .await
        .map_err(|error| ServerFnError::new(error.to_string()))?;
    for (message, view) in thread.messages.iter().zip(&mut messages) {
        use store::communications::filing;
        let linked = filing::matches(
            message,
            &thread.conversation.provider_account,
            &communications,
        );
        view.filing = Some(filing::state(linked.len()).label().into());
    }
    Ok(InboxThreadPage {
        gmail_archive: None,
        gmail_draft: None,
        filing: None,
        workspace_conversation: None,
        work: InboxWorkView::default(),
        mailbox: None,
        shell: InboxShell::default(),
        role,
        project_code: Some(project_code.clone()),
        title: thread
            .conversation
            .subject
            .clone()
            .unwrap_or_else(|| thread.conversation.external_address.clone()),
        brand_key: thread.conversation.brand_key.clone(),
        provider_account: thread.conversation.provider_account.clone(),
        source_page: thread.conversation.source_page.clone(),
        sender: thread
            .conversation
            .external_name
            .clone()
            .unwrap_or_else(|| thread.conversation.external_address.clone()),
        contact_href: None,
        interaction_type: thread.conversation.interaction_type.clone(),
        provider_post_id: thread.conversation.provider_post_id.clone(),
        provider_thread_ref: thread.conversation.provider_thread_ref.clone(),
        channel: thread.conversation.channel,
        assignee: thread.assignee,
        project_href: Some(format!("/app/projects/{project_code}")),
        unread: thread.conversation.unread,
        delivery: thread.delivery,
        next_action: thread.next_action,
        bodies_visible: true,
        facts: correspondence_facts(&messages),
        messages,
        projects: Vec::new(),
        assign_action: thread
            .can_attribute
            .then(|| format!("/app/inbox/{conversation_id}/assign")),
        can_attribute: thread.can_attribute,
        note_action: thread
            .can_note
            .then(|| format!("/app/projects/{project_code}/inbox/{conversation_id}/notes")),
        reply_action: thread
            .can_send
            .then(|| format!("/app/projects/{project_code}/inbox/{conversation_id}/replies")),
        assistant_reply_action: None,
        link_phone_action: None,
        trash_action: trash_action(role, conversation_id),
        trashed,
        csrf_token: csrf_token().await,
        error: query_error().await,
        assigned: None,
        logo,
        tokens_href,
        firm_name,
    })
}

#[component]
pub fn OwnerInbox() -> Element {
    let resource = use_server_future(owner_inbox_page)?;
    let page = match &*resource.read() {
        Some(Ok(page)) => page.clone(),
        Some(Err(_)) => return rsx! { main { id: "inbox", p { "Failed to load the inbox." } } },
        None => return rsx! { main { id: "inbox", p { "Loading…" } } },
    };
    rsx! { InboxChat { page, thread: None } }
}

/// `/app/inbox/{id}`: the same workspace as `/app/inbox`, with this conversation open beside the list.
#[component]
pub fn OwnerInboxThread() -> Element {
    let list = use_server_future(owner_inbox_page)?;
    let resource = use_server_future(owner_inbox_thread)?;
    let (Some(list), Some(thread)) = (&*list.read(), &*resource.read()) else {
        return rsx! { main { id: "inbox-thread", p { "Loading…" } } };
    };
    let (Ok(page), Ok(thread)) = (list, thread) else {
        return rsx! { main { id: "inbox-thread", p { "Failed to load the conversation." } } };
    };
    rsx! { InboxChat { page: page.clone(), thread: Some(thread.clone()) } }
}

#[component]
pub fn ProjectInbox() -> Element {
    let resource = use_server_future(project_inbox_page)?;
    let page = match &*resource.read() {
        Some(Ok(page)) => page.clone(),
        Some(Err(_)) => {
            return rsx! { main { id: "inbox", p { "Failed to load the project inbox." } } };
        }
        None => return rsx! { main { id: "inbox", p { "Loading…" } } },
    };
    rsx! { InboxWorkspace { page } }
}

#[component]
pub fn ProjectInboxThread() -> Element {
    let resource = use_server_future(project_inbox_thread)?;
    let page = match &*resource.read() {
        Some(Ok(page)) => page.clone(),
        Some(Err(_)) => {
            return rsx! { main { id: "inbox-thread", p { "Failed to load the conversation." } } };
        }
        None => return rsx! { main { id: "inbox-thread", p { "Loading…" } } },
    };
    inbox_thread_body(&page)
}

/// One Project's inbox workspace, laid out like a mail client: the folder rail
/// on the left, and to its right the conversation list. Selecting a row opens the
/// conversation in a modal dialog. Selection is a client signal — the
/// deep-link thread route stays for clients without hydration.
#[component]
fn InboxWorkspace(page: InboxPage) -> Element {
    let selected = use_signal(|| None::<String>);
    // Filter links navigate to a new workspace, so these handles track the
    // filtered rows in their rendered order for the lifetime of this page.
    let rows = use_signal(|| vec![None::<Rc<MountedData>>; page.rows.len()]);
    let opener = use_signal(|| None::<usize>);
    rsx! {
        document::Title { "{page.title} · Navigator" }
        document::Meta { name: "description", content: "Firm and project conversations." }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(page.role, None, false),
            active: "Projects",
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: None, path: page.base_href.clone() },
            alerts: page.shell.counts.overdue(),
            div { id: "inbox", class: "inbox-redesign",
                crate::keyboard::PageShortcuts { shortcuts: crate::keyboard::inbox_shortcuts(true, true) }
                { inbox_head(&page) }
                { mailbox_navigation(&page) }
                { inbox_rail(&page) }
                { inbox_list(&page, selected, rows, opener) }
                InboxPane {
                    selected,
                    project_code: page.project_code.clone(),
                    on_close: move |()| {
                        if let Some(index) = opener() {
                            focus_element(rows.peek().get(index).cloned().flatten());
                        }
                    },
                }
                { compose_dialog(&page) }
            }
        }
    }
}

/// The Firm Inbox as one conversation workspace, laid out like a chat client: views and conversations down the left,
/// the open conversation and its composer in the main column. `/app/inbox` opens with nothing selected; each
/// conversation has its own address, `/app/inbox/{id}`, which keeps the list's filters.
#[component]
fn InboxChat(page: InboxPage, thread: Option<InboxThreadPage>) -> Element {
    let current = thread
        .as_ref()
        .and_then(|thread| thread.workspace_conversation.clone());
    let title = thread
        .as_ref()
        .map_or_else(|| page.title.clone(), |thread| thread.title.clone());
    let reply = thread
        .as_ref()
        .is_some_and(|thread| thread.reply_action.is_some());
    // The thread reads the same `?error=` flash, so the open conversation shows it once.
    let mut list = page.clone();
    if thread.is_some() {
        list.error = None;
    }
    rsx! {
        document::Title { "{title} · Navigator" }
        document::Meta { name: "description", content: "Conversations with clients and everyone else who writes to the firm." }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(page.role, None, false),
            active: "Inbox",
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: None, path: page.base_href.clone() },
            alerts: page.shell.counts.overdue(),
            div { id: "inbox", class: "inbox-redesign inbox-chat",
                crate::keyboard::PageShortcuts { shortcuts: crate::keyboard::inbox_shortcuts(false, reply) }
                aside { class: "inbox-chat__side", aria_label: "Inbox",
                    { inbox_head(&list) }
                    { mailbox_navigation(&list) }
                    { inbox_rail(&list) }
                    ConversationList { page: list.clone(), current }
                }
                if let Some(thread) = thread.as_ref() {
                    section { id: "inbox-thread", class: "inbox-chat__main", aria_label: "Conversation",
                        { chat_thread(thread) }
                    }
                } else {
                    section { class: "inbox-chat__main inbox-chat__main--empty", aria_label: "Conversation",
                        h2 { "Choose a conversation" }
                        p { class: "muted",
                            "Clients and everyone else who writes to the firm — by email, text, or social post — arrive in this list. Open one to read it and reply."
                        }
                    }
                }
                { compose_dialog(&page) }
            }
        }
    }
}

/// The left column's conversations: one link each, newest first, the open one marked as the current page. Arrow keys
/// move between them; Enter opens one.
#[component]
fn ConversationList(page: InboxPage, current: Option<String>) -> Element {
    let rows = use_signal(|| vec![None::<Rc<MountedData>>; page.rows.len()]);
    let total = page.rows.len();
    let filters = Filters::of(&page);
    let items = page.rows.iter().enumerate().map(|(index, row)| {
        let open = current.as_deref() == Some(row.id.as_str());
        let class = match (open, row.unread) {
            (true, _) => "inbox-chat__row inbox-chat__row--open",
            (false, true) => "inbox-chat__row inbox-chat__row--unread",
            (false, false) => "inbox-chat__row",
        };
        let href = filters.href(&row.href);
        let mut rows = rows;
        rsx! {
            li { key: "{row.id}",
                a {
                    id: "inbox-row-{row.id}",
                    class: "{class}",
                    href: "{href}",
                    aria_current: open.then_some("page"),
                    onmounted: move |event| rows.write()[index] = Some(event.data()),
                    onkeydown: move |event| {
                        if !event.modifiers().is_empty() {
                            return;
                        }
                        if let Some(target) = conversation_target(&event.key(), index, total) {
                            event.prevent_default();
                            focus_element(rows.peek()[target].clone());
                        }
                    },
                    span { class: "inbox-chat__who",
                        {channel_icon(&row.channel)}
                        span { class: "nav-visually-hidden", "{channel_name(&row.channel)}: " }
                        b { "{row.sender}" }
                        if row.unread {
                            span { class: "nav-visually-hidden", ", unread" }
                        }
                        time { datetime: "{row.updated_iso}", title: "{row.updated}", "{row.updated_short}" }
                    }
                    span { class: "inbox-chat__subject", "{row.subject}" }
                    if let Some(preview) = row.preview.as_ref() {
                        span { class: "inbox-chat__preview", "{preview}" }
                    }
                    span { class: "inbox-chat__tags",
                        span { class: "tag grey inbox-table__tag", "{row.assignee}" }
                        if triage_tone(&row.next_action) != "grey" {
                            span { class: "tag {triage_tone(&row.next_action)} inbox-table__tag", "{row.next_action}" }
                        }
                    }
                }
            }
        }
    });
    rsx! {
        if let Some(error) = page.error.clone() {
            div { class: "callout warn", role: "alert", "{error}" }
        }
        nav { class: "inbox-chat__list", aria_label: "Conversations",
            if page.rows.is_empty() {
                p { class: "empty", "No conversations yet." }
            } else {
                p { id: "inbox-keyboard-help", class: "nav-visually-hidden",
                    "Use the arrow keys to move between conversations and Enter to open one."
                }
                ul { "aria-describedby": "inbox-keyboard-help", {items} }
            }
        }
        if page.total_rows > 0 {
            {inbox_pagination(&page)}
        }
    }
}

/// The open conversation in the main column: who it is with, its actions and details, the messages as a chat
/// transcript, then the composer.
fn chat_thread(page: &InboxThreadPage) -> Element {
    let messages = page
        .messages
        .iter()
        .map(|message| inbox_message_article(message, page));
    let brand = page.brand_key.as_deref().unwrap_or("unbranded");
    rsx! {
        header { class: "inbox-chat__head",
            div {
                h1 { "{page.title}" }
                p { class: "muted",
                    if let Some(href) = page.contact_href.as_ref() {
                        a { class: "nav-link", href: "{href}", "{page.sender}" }
                    } else {
                        b { "{page.sender}" }
                    }
                    " · {channel_name(&page.channel)} · "
                    if let Some(href) = page.project_href.as_ref() {
                        a { class: "nav-link", href: "{href}", "{page.assignee}" }
                    } else {
                        "{page.assignee}"
                    }
                }
            }
            span { class: "tag {triage_tone(&page.next_action)}", "{page.next_action}" }
        }
        if let Some(error) = page.error.clone() {
            div { class: "callout warn", role: "alert", "{error}" }
        }
        { action_bar(page) }
        { crate::inbox_thread_filing::review_card(page.filing.as_ref(), &page.csrf_token) }
        details { class: "inbox-chat__details",
            summary { "Details, filing, and assignment" }
            div { class: "stack",
                ul { class: "inbox-chips", "aria-label": "Conversation facts",
                    li { class: "inbox-chip", {channel_icon(&page.channel)} "{channel_name(&page.channel)}" }
                    li { class: "inbox-chip", "{brand}" }
                    li { class: "inbox-chip", "{page.delivery}" }
                    { contact_chip(page) }
                }
                { facts_list(page) }
                { work_controls(page) }
                { assign_control(page, true) }
                { trash_control(page) }
                { link_phone_control(page) }
            }
        }
        if page.bodies_visible {
            div { id: "inbox-messages", class: "inbox-chat__transcript", role: "log", aria_label: "Messages", {messages} }
        } else {
            p { id: "inbox-bodies-hidden", class: "muted",
                "Message bodies stay on the project. Assign or reassign from Details."
            }
        }
        if let Some(target) = reply_target(page) {
            crate::inbox_composer::Composer { target }
        } else if page.gmail_draft.is_none() {
            p { class: "small muted inbox-chat__no-reply",
                "Replies require an assigned matter and active Lawyer or Clerk participation. Owner and the firm administrator may reply to texts and supported social interactions."
            }
        }
    }
}

/// Where and to whom the composer's Reply Review sends, when this person may reply here.
fn reply_target(page: &InboxThreadPage) -> Option<crate::inbox_composer::ReplyTarget> {
    let action = page.reply_action.clone()?;
    let social = matches!(
        page.channel.as_str(),
        "facebook" | "instagram" | "threads" | "youtube" | "tiktok"
    );
    let private = page.interaction_type == "direct_message"
        || page.messages.iter().any(|message| {
            message.direction == "inbound" && message.visibility.as_deref() == Some("private")
        });
    let mut audiences = Vec::new();
    if social && !private {
        audiences.push(("public".to_string(), "Public reply".to_string()));
    }
    if social && matches!(page.channel.as_str(), "facebook" | "instagram") {
        audiences.push(("private".to_string(), "Private reply".to_string()));
    }
    if social && audiences.is_empty() {
        return None;
    }
    Some(crate::inbox_composer::ReplyTarget {
        action,
        csrf: page.csrf_token.clone(),
        recipient: page.sender.clone(),
        channel: match page.channel.as_str() {
            "sms" => "text message".to_string(),
            "email" => "email".to_string(),
            other => channel_name(other).to_string(),
        },
        audiences,
        assistant: page.assistant_reply_action.clone(),
    })
}

/// The prototype's page head (`inboxView`): the title and what the page is, Calls and texts, the triage review
/// queue, and New text when this viewer may text a new number.
fn inbox_head(page: &InboxPage) -> Element {
    let folder = if page.trash_only {
        Some("Trash")
    } else if page.sent_only {
        Some("Sent")
    } else {
        None
    };
    let title = match (page.project_code.is_some(), folder) {
        (true, Some(folder)) => format!("{} · {folder}", page.title),
        (false, Some(folder)) => folder.to_string(),
        (_, None) => page.title.clone(),
    };
    let subtitle = if page.trash_only {
        "Conversations moved out of the inbox. Nothing here is deleted; new mail restores a conversation."
    } else if page.sent_only {
        "Conversations someone at the firm wrote in, newest first."
    } else if page.project_code.is_some() {
        "Conversations assigned to this matter, newest first."
    } else {
        "Email, texts, calls and social messages, each filed to its matter. Open one to read it, assign it or reply."
    };
    let firm_side = page.role.is_lawyer_tier();
    rsx! {
        div { class: "page-head",
            div {
                h1 { "{title}" }
                p { "{subtitle}" }
                if let Some(client) = page.project_client.as_ref() {
                    p { class: "small muted", "Client: {client}" }
                }
            }
            div { class: "actions",
                if let Some(href) = page.logged_communications_href.as_ref() {
                    a { class: "btn", href: "{href}", "Logged communications" }
                }
                if firm_side && page.project_code.is_none() {
                    a { class: "btn", href: crate::communication_dashboard::PARKED_CALLS_PATH, {crate::redesign::ic("clock")} "Calls and texts" }
                    a { class: "btn", href: crate::inbox_triage::TRIAGE_QUEUE_PATH, {crate::redesign::ic("check")} "Triage review" }
                }
                if page.compose_action.is_some() {
                    button {
                        class: "btn primary",
                        r#type: "button",
                        "aria-haspopup": "dialog",
                        "aria-controls": COMPOSE_DIALOG_ID,
                        onclick: move |_| {
                            document::eval(&format!(
                                "document.getElementById('{COMPOSE_DIALOG_ID}')?.showModal();"
                            ));
                        },
                        {crate::redesign::ic("plus")}
                        "New text"
                    }
                }
            }
        }
        if page.project_code.is_some() {
            crate::sections::page::CaseNav {
                tabs: page.project_tabs.clone(),
                current: page.base_href.clone(),
            }
        }
    }
}

/// The compose dialog's element id; the rail's New text button opens it.
const COMPOSE_DIALOG_ID: &str = "inbox-compose";

/// The new-text form as a modal `<dialog>`, rendered only when the server
/// offers a compose action. Opening it is `showModal()`, so the browser
/// traps focus and closes it on Escape.
fn compose_dialog(page: &InboxPage) -> Element {
    let Some(action) = page.compose_action.clone() else {
        return rsx! {};
    };
    rsx! {
        dialog {
            id: COMPOSE_DIALOG_ID,
            class: "inbox-compose nav-card",
            "aria-labelledby": "{COMPOSE_DIALOG_ID}-title",
            div { class: "inbox-compose__header",
                h2 { id: "{COMPOSE_DIALOG_ID}-title", class: "inbox-compose__title", "New text" }
                button {
                    class: "nav-btn nav-btn--secondary inbox-compose__close",
                    r#type: "button",
                    "aria-label": "Close",
                    onclick: move |_| {
                        document::eval(&format!(
                            "document.getElementById('{COMPOSE_DIALOG_ID}')?.close();"
                        ));
                    },
                    span { "aria-hidden": "true", "×" }
                }
            }
            FormCard {
                title: "New text".to_string(),
                action,
                submit_label: "Send text".to_string(),
                heading: Heading::Hidden,
                csrf_token: Some(page.csrf_token.clone()),
                fields: vec![
                    Field::text("To (E.164, e.g. +15555550123)", "to", "").required(),
                    Field::textarea("Message", "body", "", 6).required(),
                    Field::checkbox(
                        "This person agreed to receive texts from the firm",
                        "consent",
                        "yes",
                        false,
                    )
                    .required(),
                ],
            }
        }
    }
}

fn conversation_target(key: &Key, index: usize, total: usize) -> Option<usize> {
    let last = total.checked_sub(1)?;
    match key {
        Key::ArrowDown => Some((index + 1).min(last)),
        Key::ArrowUp => Some(index.saturating_sub(1)),
        Key::Home => Some(0),
        Key::End => Some(last),
        _ => None,
    }
}

fn focus_element(element: Option<Rc<MountedData>>) {
    if let Some(element) = element {
        spawn(async move { drop(element.set_focus(true).await) });
    }
}

#[allow(clippy::too_many_lines)]
fn inbox_list(
    page: &InboxPage,
    selected: Signal<Option<String>>,
    rows: Signal<Vec<Option<Rc<MountedData>>>>,
    opener: Signal<Option<usize>>,
) -> Element {
    let total = page.rows.len();
    // The Brand chip earns its width only while rows of several Brands share
    // the list; once the switcher narrows to one, every row would repeat it.
    let show_brand = page.brand_filter.is_none() && page.brands.len() > 1;
    // A matter's own inbox lists only that matter, so its rows carry no chip.
    let show_matter = page.project_code.is_none();
    let items = page.rows.iter().enumerate().map(|(index, row)| {
        let unread = if row.unread { "Unread" } else { "Read" };
        let brand = row.brand_key.as_deref().map(|key| {
            page.brands
                .iter()
                .find(|option| option.key == key)
                .map_or(key, |option| option.name.as_str())
        });
        let matter = (row.assignee != "Unassigned").then_some(row.assignee.as_str());
        let selected_now = selected.read().as_ref() == Some(&row.id);
        let row_class = if selected_now {
            "inbox-table__row inbox-table__row--selected"
        } else if row.unread {
            "inbox-table__row inbox-table__row--unread"
        } else {
            "inbox-table__row"
        };
        let mut selected = selected;
        let mut rows = rows;
        let mut opener = opener;
        let row_id = row.id.clone();
        rsx! {
            tr {
                key: "{row.id}",
                id: "inbox-row-{row.id}",
                class: "{row_class}",
                aria_current: selected_now.then_some("true"),
                td { class: "inbox-table__state",
                    span { class: "inbox-table__dot", aria_hidden: "true" }
                    span { class: "nav-visually-hidden", "{unread}" }
                }
                td { class: "inbox-table__sender", title: row.person.as_ref().map(|person| person.name.clone()),
                    {channel_icon(&row.channel)}
                    span { class: "nav-visually-hidden", "{channel_name(&row.channel)}: " }
                    b { "{row.sender}" }
                }
                td { class: "inbox-table__subject",
                    if let Some(source) = row.mailbox_address.as_ref() {
                        span { class: "tag grey inbox-table__tag", "{source}" }
                    }
                    if let Some(owner) = row.work.owner_name.as_ref() {
                        span { class: "tag grey inbox-table__tag", "Work: {owner}" }
                    }
                    for tag in &row.work.receipt_tags {
                        span { class: "tag grey inbox-table__tag", "{tag}" }
                    }
                    if show_matter {
                        if let Some(matter) = matter {
                            span { class: "tag grey inbox-table__tag", "{matter}" }
                        } else {
                            span { class: "tag grey inbox-table__tag", "Unassigned" }
                        }
                    }
                    if show_brand {
                        if let Some(brand) = brand {
                            span { class: "tag grey inbox-table__tag", "{brand}" }
                        }
                    }
                    if triage_tone(&row.next_action) != "grey" {
                        span { class: "tag {triage_tone(&row.next_action)} inbox-table__tag", "{row.next_action}" }
                    }
                    a {
                        href: "{row.href}",
                        onmounted: move |event| rows.write()[index] = Some(event.data()),
                        onkeydown: move |event| {
                            if !event.modifiers().is_empty() {
                                return;
                            }
                            if let Some(target) = conversation_target(&event.key(), index, total) {
                                event.prevent_default();
                                focus_element(rows.peek()[target].clone());
                            }
                        },
                        onclick: move |event: MouseEvent| {
                            if !event.modifiers().is_empty() {
                                return;
                            }
                            event.prevent_default();
                            selected.set(Some(row_id.clone()));
                            opener.set(Some(index));
                            set_reading_dialog_open(true);
                        },
                        "{row.subject}"
                    }
                    if let Some(preview) = row.preview.as_ref() {
                        span { class: "inbox-table__preview muted", " — {preview}" }
                    }
                }
                td { class: "inbox-table__date muted",
                    time { datetime: "{row.updated_iso}", title: "{row.updated}", "{row.updated_short}" }
                }
            }
        }
    });
    rsx! {
        if let Some(error) = page.error.clone() {
            div { class: "callout warn", role: "alert", style: "margin-bottom:12px", "{error}" }
        }
        div { class: "card table-wrap inbox-list",
            if page.rows.is_empty() {
                div { class: "empty", "No conversations yet." }
            } else {
                p { id: "inbox-keyboard-help", class: "nav-visually-hidden",
                    "Use the arrow keys to move, Enter to open, and Esc to return to the list."
                }
                table { class: "table inbox-table", "aria-label": "Conversations",
                    "aria-describedby": "inbox-keyboard-help",
                    thead {
                        tr {
                            th { scope: "col", class: "inbox-table__state",
                                span { class: "nav-visually-hidden", "Unread" }
                            }
                            th { scope: "col", "From" }
                            th { scope: "col", "Subject" }
                            th { scope: "col", class: "inbox-table__date", "Received" }
                        }
                    }
                    tbody { {items} }
                }
            }
        }
        if page.total_rows > 0 {
            {inbox_pagination(page)}
        }
    }
}

/// The triage column's colour, as the prototype's: work waiting on the firm in amber, a reply due in the meeting
/// colour, anything else grey.
fn triage_tone(next_action: &str) -> &'static str {
    match next_action {
        "Assign to a project" | "Reconcile delivery" => "amber",
        "Send a reply" => "meeting",
        _ => "grey",
    }
}

/// Page X of Y with `page[offset]` links that keep the active filters.
fn inbox_pagination(page: &InboxPage) -> Element {
    let mut extra = Vec::new();
    if let Some(mailbox) = &page.mailbox_filter {
        extra.push(("mailbox".into(), mailbox.clone()));
    }
    if let Some(query) = &page.search {
        extra.push(("q".into(), query.clone()));
    }
    if let Some(work) = &page.work_queue {
        extra.push(("work".into(), work.clone()));
    }
    if let Some(channel) = page.channel_filter.clone() {
        extra.push(("channel".to_string(), channel));
    }
    if let Some(brand) = page.brand_filter.clone() {
        extra.push(("brand".to_string(), brand));
    }
    if let Some(direction) = page.direction_filter.clone() {
        extra.push(("direction".to_string(), direction));
    }
    if page.unread_only {
        extra.push(("unread".to_string(), "true".to_string()));
    }
    if page.attachments_only {
        extra.push(("attachments".to_string(), "true".to_string()));
    }
    if page.sent_only {
        extra.push(("sent".to_string(), "true".to_string()));
    }
    if page.trash_only {
        extra.push(("trash".to_string(), "true".to_string()));
    }
    let (_, current, total_pages) = crate::components::pagination::position(
        page.offset,
        u64::from(page.page_size.max(1)),
        page.total_rows,
    );
    rsx! {
        crate::components::Pagination {
            current: u32::try_from(current).unwrap_or(u32::MAX),
            total: u32::try_from(total_pages).unwrap_or(u32::MAX),
            page_size: page.page_size.max(1),
            base_path: page.base_href.clone(),
            extra_query: extra,
        }
    }
}

/// Folder-rail link sets: the Inbox and Sent mailboxes, then one option per
/// value of each filter, with the filter in effect marked active. Hrefs keep
/// the URL-query semantics, so every view is a shareable link.
#[allow(clippy::too_many_lines)]
fn inbox_rail(page: &InboxPage) -> Element {
    let base = page.base_href.as_str();
    let current = Filters::of(page);
    let mailbox_options = vec![
        rail_option(
            "Inbox",
            Filters {
                sent: false,
                trash: false,
                ..current
            }
            .href(base),
            !page.sent_only && !page.trash_only,
        ),
        rail_option(
            "Sent",
            Filters {
                sent: true,
                trash: false,
                ..current
            }
            .href(base),
            page.sent_only && !page.trash_only,
        ),
        rail_option(
            "Trash",
            Filters {
                sent: false,
                trash: true,
                ..current
            }
            .href(base),
            page.trash_only,
        ),
    ];
    let mut channel_options = vec![rail_option(
        "All channels",
        Filters {
            channel: None,
            ..current
        }
        .href(base),
        page.channel_filter.is_none(),
    )];
    for channel in &page.channels {
        channel_options.push(channel_option(
            channel,
            Filters {
                channel: Some(channel.as_str()),
                ..current
            }
            .href(base),
            page.channel_filter.as_deref() == Some(channel.as_str()),
        ));
    }
    let unread_options = vec![
        rail_option(
            "All messages",
            Filters {
                unread: false,
                ..current
            }
            .href(base),
            !page.unread_only,
        ),
        rail_option(
            "Unread only",
            Filters {
                unread: true,
                ..current
            }
            .href(base),
            page.unread_only,
        ),
    ];
    let mut direction_options = vec![rail_option(
        "Any direction",
        Filters {
            direction: None,
            ..current
        }
        .href(base),
        page.direction_filter.is_none(),
    )];
    for direction in ["inbound", "outbound", "internal"] {
        direction_options.push(rail_option(
            direction,
            Filters {
                direction: Some(direction),
                ..current
            }
            .href(base),
            page.direction_filter.as_deref() == Some(direction),
        ));
    }
    let attachment_options = vec![
        rail_option(
            "Any attachment state",
            Filters {
                attachments: false,
                ..current
            }
            .href(base),
            !page.attachments_only,
        ),
        rail_option(
            "With attachments",
            Filters {
                attachments: true,
                ..current
            }
            .href(base),
            page.attachments_only,
        ),
    ];
    let mut brand_options = vec![rail_option(
        "All Brands",
        Filters {
            brand: None,
            ..current
        }
        .href(base),
        page.brand_filter.is_none(),
    )];
    for option in &page.brands {
        brand_options.push(rail_option(
            &option.name,
            Filters {
                brand: Some(option.key.as_str()),
                ..current
            }
            .href(base),
            page.brand_filter.as_deref() == Some(option.key.as_str()),
        ));
    }
    // Every filter beyond the mailbox and unread switches, named on the Filters chip while it is on.
    let narrowed: Vec<String> = [
        page.channel_filter
            .as_deref()
            .map(|c| channel_name(c).to_string()),
        page.brand_filter.as_ref().map(|key| {
            page.brands
                .iter()
                .find(|b| &b.key == key)
                .map_or_else(|| key.clone(), |b| b.name.clone())
        }),
        page.direction_filter.clone(),
        page.attachments_only
            .then(|| "With attachments".to_string()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let seg = |options: &[RailOption], label: &str| {
        rsx! {
            nav { class: "seg", "aria-label": "{label}",
                for (text, href, active, _) in options.iter() {
                    a { class: if *active { "on" } else { "" }, href: "{href}", "aria-current": active.then_some("true"), "{text}" }
                }
            }
        }
    };
    rsx! {
        div { class: "filters inbox-filters",
            if page.project_code.is_some() {
                {seg(&mailbox_options, "Mailboxes")}
            }
            {seg(&unread_options, "Inbox unread filter")}
            span { class: "grow" }
            details { class: "inbox-more",
                summary { class: if narrowed.is_empty() { "chip" } else { "chip on" },
                    {crate::redesign::ic("filter")}
                    if narrowed.is_empty() { "Filters" } else { "Filters: {narrowed.join(\", \")}" }
                }
                div { class: "inbox-more__panel card",
                    { inbox_rail_group("Filter inbox by channel", "Channel", &channel_options) }
                    if page.brands.len() > 1 || page.brand_filter.is_some() {
                        { inbox_rail_group("Filter inbox by Brand", "Brand", &brand_options) }
                    }
                    { inbox_rail_group("Inbox direction filter", "Direction", &direction_options) }
                    { inbox_rail_group("Inbox attachments filter", "Attachments", &attachment_options) }
                }
            }
        }
    }
}

/// The reading dialog's element id.
const PANE_DIALOG_ID: &str = "inbox-pane";

fn set_reading_dialog_open(open: bool) {
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    {
        use wasm_bindgen::JsCast;
        let dialog = web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.get_element_by_id(PANE_DIALOG_ID))
            .and_then(|element| element.dyn_into::<web_sys::HtmlDialogElement>().ok());
        if let Some(dialog) = dialog {
            if open && !dialog.open() {
                let _ = dialog.show_modal();
            } else if !open && dialog.open() {
                dialog.close();
            }
        }
    }
    #[cfg(not(all(feature = "web", target_arch = "wasm32")))]
    let _ = open;
}

/// The reading dialog: a modal `<dialog>` that opens when a row is selected
/// and fetches that conversation. Escape, the close button, and a click on
/// the backdrop close it and hand focus back through `on_close`.
#[component]
fn InboxPane(
    mut selected: Signal<Option<String>>,
    project_code: Option<String>,
    on_close: EventHandler<()>,
) -> Element {
    let mut close = move || {
        if selected.peek().is_none() {
            return;
        }
        selected.set(None);
        set_reading_dialog_open(false);
        on_close.call(());
    };
    rsx! {
        dialog { id: PANE_DIALOG_ID, class: "inbox-pane",
            "aria-labelledby": "{PANE_DIALOG_ID}-title",
            // A backdrop click lands on the dialog itself; the body below
            // stops its own clicks from reaching here.
            onclick: move |_| close(),
            onkeydown: move |event| {
                if event.key() == Key::Escape {
                    close();
                }
            },
            div { class: "inbox-pane__body",
                onclick: move |event| event.stop_propagation(),
                div { class: "inbox-pane__header",
                    h2 { id: "{PANE_DIALOG_ID}-title", class: "inbox-pane__title", "Conversation" }
                    button {
                        class: "nav-btn nav-btn--secondary inbox-compose__close",
                        r#type: "button",
                        "aria-label": "Close",
                        onclick: move |_| close(),
                        span { "aria-hidden": "true", "×" }
                    }
                }
                if let Some(conversation_id) = selected().clone() {
                    InboxPaneThread {
                        key: "{conversation_id}",
                        conversation_id,
                        project_code,
                    }
                }
            }
        }
    }
}

/// One conversation's transcript in the reading dialog — the same fetch the
/// thread route answers, remounted per selection through the `key`.
#[component]
fn InboxPaneThread(conversation_id: String, project_code: Option<String>) -> Element {
    let fetch_conversation_id = conversation_id.clone();
    let fetch_project_code = project_code.clone();
    // This fetch starts after selection in the browser. Keep the dialog
    // mounted while it loads so the browser retains its modal state.
    let resource = use_resource(move || {
        let conversation_id = fetch_conversation_id.clone();
        let project_code = fetch_project_code.clone();
        async move { pane_conversation(project_code, conversation_id).await }
    });
    let view = match &*resource.read() {
        Some(Ok(page)) => {
            let href = project_code.as_ref().map_or_else(
                || format!("/app/inbox/{conversation_id}"),
                |code| format!("/app/projects/{code}/inbox/{conversation_id}"),
            );
            inbox_pane_body(page, &href)
        }
        Some(Err(_)) => {
            rsx! { p { class: "inbox-pane__empty", "Could not load the conversation." } }
        }
        None => rsx! { p { class: "inbox-pane__empty", "Loading…" } },
    };
    view
}

/// The reading pane's fetch through the Project-scoped server function.
async fn pane_conversation(
    project_code: Option<String>,
    conversation_id: String,
) -> Result<InboxThreadPage, ServerFnError> {
    project_inbox_conversation(project_code.unwrap_or_default(), conversation_id).await
}

/// The reading pane's transcript: the subject, the conversation's facts as
/// chips, Project assignment, contact linking, and the messages.
pub fn inbox_pane_body(page: &InboxThreadPage, href: &str) -> Element {
    let brand = page.brand_key.as_deref().unwrap_or("unbranded");
    let messages = page
        .messages
        .iter()
        .map(|message| inbox_message_article(message, page));
    rsx! {
        div { class: "inbox-pane__thread",
            div { class: "inbox-pane__heading",
                h3 { "{page.title}" }
                a { class: "nav-link", href: "{href}", "Open full thread" }
            }
            ul { class: "inbox-chips", "aria-label": "Conversation facts",
                li { class: "inbox-chip",
                    {channel_icon(&page.channel)}
                    "{channel_name(&page.channel)}"
                }
                li { class: "inbox-chip", "{brand}" }
                { contact_chip(page) }
                li { class: "inbox-chip",
                    if let Some(project_href) = page.project_href.as_ref() {
                        // One inline box, so the chip's flex layout keeps the space.
                        span {
                            "Project: "
                            a { class: "nav-link", href: "{project_href}", "{page.assignee}" }
                        }
                    } else {
                        "Project: {page.assignee}"
                    }
                }
            }
            { action_bar(page) }
            { facts_list(page) }
            { work_controls(page) }
            { assign_control(page, true) }
            { trash_control(page) }
            { link_phone_control(page) }
            if page.bodies_visible {
                { messages }
            } else {
                p { class: "inbox-pane__empty",
                    "Message bodies stay on the project. Assign or reassign from here."
                }
            }
        }
    }
}

fn mailbox_navigation(page: &InboxPage) -> Element {
    if page.project_code.is_some() {
        return rsx! {};
    }
    let filters = Filters::of(page);
    let active_mailbox = page
        .mailboxes
        .iter()
        .find(|mailbox| page.mailbox_filter.as_deref() == Some(mailbox.id.as_str()));
    rsx! {
        nav { class: "actions", aria_label: "Inbox mailboxes",
            a { class: "btn", href: filters.mailbox_href(&page.base_href, None), "All inboxes" }
            a { class: "btn", href: filters.mailbox_href(&page.base_href, Some("firm")), "Firm Inbox" }
            for mailbox in &page.mailboxes {
                a { class: "btn",
                    aria_current: (page.mailbox_filter.as_deref() == Some(mailbox.id.as_str())).then_some("page"),
                    href: filters.mailbox_href(&page.base_href, Some(&mailbox.id)),
                    "{mailbox.label}"
                }
            }
        }
        form { action: "{page.base_href}", method: "get", class: "inbox-search", role: "search", aria_label: "Inbox",
            if let Some(mailbox) = &page.mailbox_filter {
                input { r#type: "hidden", name: "mailbox", value: "{mailbox}" }
            }
            if let Some(work) = &page.work_queue {
                input { r#type: "hidden", name: "work", value: "{work}" }
            }
            input { class: "nav-input", r#type: "search", name: "q",
                placeholder: "Search messages", aria_label: "Search Inbox",
                value: page.search.as_deref().unwrap_or_default(),
            }
            button { class: "nav-btn", r#type: "submit", "Search" }
        }
        {inbox_views(page, filters)}
        if let Some(mailbox) = active_mailbox.filter(|mailbox| mailbox.manage) {
            { grant_controls(mailbox, None, &page.csrf_token) }
        }
        if matches!(page.role, ViewerRole::Owner | ViewerRole::Admin) && !page.shell.firms.is_empty() {
            details { class: "card",
                summary { "Set up a Shared Inbox" }
                FormCard {
                    title: "Google Group routing".to_string(),
                    action: "/app/inbox/mailboxes".to_string(),
                    submit_label: "Create Shared Inbox".to_string(),
                    heading: Heading::H2,
                    csrf_token: Some(page.csrf_token.clone()),
                    fields: vec![
                        Field::select("Firm", "firm_id",
                            page.shell.firms.iter().map(|(id, label)| Choice::new(id.to_string(), label)).collect(),
                            None).required(),
                        Field::email("Google Group address", "address", "").required(),
                        Field::email("Dedicated inbound routing address", "receiving_route", "").required(),
                    ],
                }
            }
        }
    }
}

/// The views a teammate works from, in one rail: the open Inbox and its work queues with their counts, then
/// Snoozed, Done, Sent and Trash.
fn inbox_views(page: &InboxPage, filters: Filters<'_>) -> Element {
    let open = Filters {
        sent: false,
        trash: false,
        ..filters
    };
    let counts = page.counts;
    let views = [
        ("Inbox", None, Some(counts.inbox)),
        ("Assigned to me", Some("mine"), Some(counts.mine)),
        ("Unassigned", Some("unassigned"), None),
        ("Needs review", Some("review"), Some(counts.review)),
        ("Snoozed", Some("snoozed"), None),
        ("Done", Some("done"), None),
    ]
    .into_iter()
    .map(|(label, queue, count)| {
        let active = !page.sent_only && !page.trash_only && page.work_queue.as_deref() == queue;
        (
            label,
            Filters {
                work_queue: queue,
                ..open
            }
            .href(&page.base_href),
            active,
            count,
        )
    })
    .chain([
        (
            "Sent",
            Filters {
                work_queue: None,
                sent: true,
                trash: false,
                ..filters
            }
            .href(&page.base_href),
            page.sent_only && !page.trash_only,
            None,
        ),
        (
            "Trash",
            Filters {
                work_queue: None,
                sent: false,
                trash: true,
                ..filters
            }
            .href(&page.base_href),
            page.trash_only,
            None,
        ),
    ]);
    rsx! {
        nav { class: "seg inbox-views", aria_label: "Inbox views",
            for (label, href, active, count) in views {
                a { class: if active { "on" } else { "" }, href: "{href}",
                    aria_current: active.then_some("page"),
                    "{label}"
                    if let Some(count) = count {
                        span { class: "inbox-views__count", "{count}" }
                    }
                }
            }
        }
    }
}

fn grant_controls(mailbox: &MailboxOption, conversation: Option<&str>, csrf: &str) -> Element {
    let action = format!("{INBOX_PATH}/mailboxes/{}/access", mailbox.id);
    let submit = if conversation.is_some() {
        "Share conversation"
    } else if mailbox.personal {
        "Delegate mailbox"
    } else {
        "Add roster member"
    };
    let email_id = format!("inbox-grant-{}", conversation.unwrap_or(&mailbox.id));
    let access_label = if conversation.is_some() {
        "Conversation access"
    } else {
        "Mailbox access"
    };
    rsx! {
        details { class: "card",
            summary { "{access_label}" }
            form { action: "{action}", method: "post", class: "inbox-mailbox-form",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                if let Some(conversation) = conversation {
                    input { r#type: "hidden", name: "conversation_id", value: "{conversation}" }
                }
                {Field::email("Teammate email", "email", "").id(&email_id).required().render()}
                button { class: "nav-btn", r#type: "submit", "{submit}" }
            }
            for grant in mailbox.grants.iter().filter(|grant| grant.conversation.as_deref() == conversation) {
                form { action: "{action}", method: "post", class: "inbox-mailbox-form",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    input { r#type: "hidden", name: "revoke", value: "true" }
                    input { r#type: "hidden", name: "person_id", value: "{grant.person_id}" }
                    if let Some(conversation) = conversation {
                        input { r#type: "hidden", name: "conversation_id", value: "{conversation}" }
                    }
                    span { "{grant.person_name}" }
                    button { class: "nav-btn", r#type: "submit", "Revoke access" }
                }
            }
        }
    }
}

fn gmail_archive_control(page: &InboxThreadPage) -> Element {
    let Some(archive) = &page.gmail_archive else {
        return rsx! {};
    };
    rsx! {
        if archive.all_archived {
            p { role: "status", "Archived in Gmail" }
        } else if !archive.ready {
            p { "File the remaining messages and attachments before archiving." }
        } else if !archive.configured {
            p { "Gmail archive authorization is unavailable." }
        } else {
            form { action: "{archive.action}", method: "post",
                input { r#type: "hidden", name: "_csrf", value: "{page.csrf_token}" }
                button { class: "nav-btn", r#type: "submit", "Archive in Gmail" }
            }
        }
    }
}

fn gmail_draft_control(page: &InboxThreadPage) -> Element {
    let Some(draft) = &page.gmail_draft else {
        return rsx! {};
    };
    rsx! {
        if draft.configured {
            details { class: "inbox-actionbar__menu",
                summary { class: "nav-btn", "Draft reply in Gmail" }
                form { action: "{draft.action}", method: "post", class: "inbox-actionbar__panel card",
                    input { r#type: "hidden", name: "_csrf", value: "{page.csrf_token}" }
                    input { r#type: "hidden", name: "submission", value: "{draft.submission}" }
                    input { r#type: "hidden", name: "message", value: "{draft.message}" }
                    label {
                        "Reply"
                        textarea { class: "nav-input", name: "body", rows: 4, required: true }
                    }
                    button { class: "nav-btn", r#type: "submit", "Continue to Gmail consent" }
                }
            }
        } else {
            p { "Gmail draft authorization is unavailable." }
        }
    }
}

/// The thread's action bar, as a shared inbox puts it above the messages: claim, Done, Snooze, Mark unread,
/// and Archive in Gmail when the thread is ready. Done and Snooze take the Conversation out of the Inbox until
/// a new inbound Message, or until the snooze time passes.
fn action_bar(page: &InboxThreadPage) -> Element {
    let Some(id) = page.workspace_conversation.as_ref() else {
        return rsx! {};
    };
    let action = format!("{INBOX_PATH}/{id}/work");
    let status = if page.work.done {
        Some("Done".to_string())
    } else {
        page.work
            .snoozed_until
            .as_ref()
            .map(|until| format!("Snoozed until {until}"))
    };
    let csrf = page.csrf_token.as_str();
    rsx! {
        div { class: "inbox-actionbar", role: "toolbar", aria_label: "Conversation actions",
            if let Some(owner) = page.work.owner_name.as_ref() {
                span { class: "tag grey", "Work: {owner}" }
            } else {
                form { action: "{action}", method: "post",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    button { class: "nav-btn", r#type: "submit", name: "action", value: "claim", "Claim" }
                }
            }
            form { action: "{action}", method: "post",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                if page.work.done || page.work.snoozed_until.is_some() {
                    button { class: "nav-btn", r#type: "submit", name: "action", value: "reopen", "Move to Inbox" }
                } else {
                    button { class: "nav-btn", r#type: "submit", name: "action", value: "done", "Done" }
                }
            }
            details { class: "inbox-actionbar__menu",
                summary { class: "nav-btn", "Snooze" }
                form { action: "{action}", method: "post", class: "inbox-actionbar__panel card", aria_label: "Snooze until",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    input { r#type: "hidden", name: "action", value: "snooze" }
                    for (value, label) in [("later", "In 3 hours"), ("tomorrow", "Tomorrow"), ("week", "Next week")] {
                        button { class: "nav-btn", r#type: "submit", name: "snooze", value, "{label}" }
                    }
                }
            }
            form { action: "{action}", method: "post",
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                button { class: "nav-btn", r#type: "submit", name: "action", value: "unread", "Mark unread" }
            }
            { crate::inbox_thread_filing::file_control(page.filing.as_ref()) }
            { gmail_archive_control(page) }
            { gmail_draft_control(page) }
            if let Some(status) = status {
                span { class: "tag grey", role: "status", "{status}" }
            }
        }
        { crate::inbox_thread_filing::filed_summary(page.filing.as_ref()) }
    }
}

fn work_controls(page: &InboxThreadPage) -> Element {
    let Some(id) = page.workspace_conversation.as_ref() else {
        return rsx! {};
    };
    let action = format!("{INBOX_PATH}/{id}/work");
    let owner = page.work.owner_name.as_deref().unwrap_or("Unassigned");
    let review_action = if page.work.needs_review {
        "Mark reviewed"
    } else {
        "Reopen review"
    };
    let needs_review = if page.work.needs_review {
        "false"
    } else {
        "true"
    };
    rsx! {
        section { class: "card", aria_label: "Inbox work",
            p { "Work owner: {owner}" }
            form { action: "{action}", method: "post", class: "inbox-mailbox-form",
                input { r#type: "hidden", name: "_csrf", value: "{page.csrf_token}" }
                if page.work.owner_name.is_some() {
                    button { class: "nav-btn", r#type: "submit", name: "action", value: "unassign", "Unassign" }
                }
                {Field::email("Teammate email", "email", "").id("inbox-work-email").render()}
                button { class: "nav-btn", r#type: "submit", name: "action", value: "assign", "Assign work" }
            }
            form { action: "{action}", method: "post", class: "inbox-mailbox-form",
                input { r#type: "hidden", name: "_csrf", value: "{page.csrf_token}" }
                input { r#type: "hidden", name: "needs_review", value: needs_review }
                input { r#type: "hidden", name: "review_revision", value: "{page.work.review_revision}" }
                button { class: "nav-btn", r#type: "submit", name: "action", value: "review", "{review_action}" }
            }
            div { class: "inbox-mailbox-form", aria_label: "Receipt tags",
                for tag in ["Receipt", "Invoice", "Payment confirmation", "Court notice"] {
                    {
                        let tagged = page.work.receipt_tags.iter().any(|selected| selected.as_str() == tag);
                        let enabled = (!tagged).to_string();
                        rsx! {
                            form { action: "{action}", method: "post",
                                input { r#type: "hidden", name: "_csrf", value: "{page.csrf_token}" }
                                input { r#type: "hidden", name: "receipt_tag", value: tag }
                                input { r#type: "hidden", name: "enabled", value: "{enabled}" }
                                button { class: "nav-btn", r#type: "submit", name: "action", value: "tags",
                                    aria_pressed: tagged.to_string(), "{tag}"
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(mailbox) = page.mailbox.as_ref().filter(|mailbox| mailbox.manage && mailbox.personal) {
            { grant_controls(mailbox, Some(id), &page.csrf_token) }
        }
    }
}

fn contact_chip(page: &InboxThreadPage) -> Element {
    rsx! {
        li { class: "inbox-chip",
            if let Some(href) = page.contact_href.as_ref() {
                span {
                    "From: "
                    a { class: "nav-link", href: "{href}", "{page.sender}" }
                }
            } else {
                "From: {page.sender}"
            }
        }
    }
}

fn link_phone_control(page: &InboxThreadPage) -> Element {
    let Some(action) = page.link_phone_action.clone() else {
        return rsx! {};
    };
    rsx! {
        FormCard {
            title: "Link phone to contact".to_string(),
            action,
            submit_label: "Link number".to_string(),
            heading: Heading::H2,
            csrf_token: Some(page.csrf_token.clone()),
            fields: vec![Field::email("Contact email", "email", "").required()],
        }
    }
}

/// What the inbound messages name — deadlines, dates, case numbers, and an
/// attachments count — as one chip row. A detected date is a prompt for the
/// Lawyer, never a Deadline on its own, and the row says so.
fn facts_list(page: &InboxThreadPage) -> Element {
    if page.facts.is_empty() {
        return rsx! {};
    }
    rsx! {
        div { class: "inbox-facts",
            ul { class: "inbox-chips", "aria-label": "Detected in the correspondence",
                for fact in page.facts.iter() {
                    li { class: "inbox-chip inbox-chip--{fact.kind}", "{fact.label}" }
                }
            }
            p { class: "inbox-facts__note",
                "Read automatically from inbound messages. Confirm before docketing a Deadline."
            }
        }
    }
}

/// The one-line assign control: a Project picker posting to the
/// conversation's assign action. The reading pane returns to the inbox
/// (`to_inbox`); the full thread stays on the conversation. A `?assigned=`
/// flash renders a confirmation above the still-open form, so batch triage
/// keeps assigning without re-navigating. Absent without an action or a
/// Project to choose.
fn assign_control(page: &InboxThreadPage, to_inbox: bool) -> Element {
    let Some(action) = page.assign_action.clone() else {
        return rsx! {};
    };
    if page.projects.is_empty() {
        return rsx! {};
    }
    let label = if page.assignee == "Unassigned" {
        "Assign to project"
    } else {
        "Move to project"
    };
    rsx! {
        div { class: "inbox-assign-wrap",
            if let Some(assigned) = page.assigned.as_ref() {
                p { class: "nav-muted", role: "status", "Assigned to {assigned}." }
            }
            form { class: "inbox-assign", method: "post", action: "{action}",
                if !page.csrf_token.is_empty() {
                    input { r#type: "hidden", name: "_csrf", value: "{page.csrf_token}" }
                }
                if to_inbox {
                    input { r#type: "hidden", name: "next", value: "inbox" }
                }
                label { r#for: "inbox-assign-project", class: "inbox-assign__label", "{label}" }
                select { id: "inbox-assign-project", name: "project_id", class: "nav-input", required: true,
                    option { value: "", "Choose a project…" }
                    for project in page.projects.iter() {
                        option { key: "{project.id}", value: "{project.id}", "{project.label}" }
                    }
                }
                button { class: "nav-btn nav-btn--primary", r#type: "submit", "Assign" }
            }
        }
    }
}

/// The trash control: one button that moves the conversation to the trash,
/// or restores it when it is already there. Absent for a viewer who may not.
fn trash_control(page: &InboxThreadPage) -> Element {
    let Some(action) = page.trash_action.clone() else {
        return rsx! {};
    };
    let label = if page.trashed {
        "Restore to inbox"
    } else {
        "Move to trash"
    };
    rsx! {
        form { class: "inbox-assign", method: "post", action: "{action}",
            if !page.csrf_token.is_empty() {
                input { r#type: "hidden", name: "_csrf", value: "{page.csrf_token}" }
            }
            if page.trashed {
                input { r#type: "hidden", name: "restore", value: "true" }
                span { class: "inbox-assign__label", "In trash" }
            }
            button { class: "nav-btn", r#type: "submit", "{label}" }
        }
    }
}

/// Who a message is from and to, as a mail header shows it: an inbound
/// message comes from the counterparty to the firm's receiving account; a
/// firm message goes the other way; an internal note stays inside.
fn message_parties(message: &InboxMessageView, page: &InboxThreadPage) -> (String, String) {
    let account = if page.provider_account.is_empty() {
        page.source_page.clone().unwrap_or_default()
    } else {
        page.provider_account.clone()
    };
    let firm = if page.firm_name.is_empty() {
        "The firm".to_string()
    } else {
        page.firm_name.clone()
    };
    if message.internal {
        ("Internal note".into(), "Visible to the firm only".into())
    } else if message.direction == "outbound" {
        let from = if message.automated {
            format!("{firm} (automatic)")
        } else {
            firm
        };
        (from, page.sender.clone())
    } else {
        (page.sender.clone(), account)
    }
}

/// One transcript message as a mail card: a From / To header with the time,
/// the body, then attachments — images drawn at the card's full width, every
/// other file a download link. Shared by the reading pane and the thread page.
fn inbox_message_article(message: &InboxMessageView, page: &InboxThreadPage) -> Element {
    let (from, to) = message_parties(message, page);
    let audience = message.visibility.as_deref().map_or("", |visibility| {
        if visibility == "public" {
            "Public"
        } else if visibility == "private" {
            "Private"
        } else {
            ""
        }
    });
    let when = if message.occurred_label.is_empty() {
        message.occurred_at.clone()
    } else {
        message.occurred_label.clone()
    };
    let card = if message.internal {
        "inbox-message inbox-message--internal"
    } else if message.direction == "outbound" {
        "inbox-message inbox-message--outbound"
    } else {
        "inbox-message"
    };
    let (images, files): (Vec<_>, Vec<_>) = message
        .attachments
        .iter()
        .partition(|attachment| is_inline_image(attachment));
    rsx! {
        article {
            key: "{message.id}",
            id: "inbox-message-{message.id}",
            class: "{card}",
            if let Some(filing) = &message.filing_status {
                p { class: "small muted", "{filing}" }
            }
            header { class: "inbox-message__header",
                div { class: "inbox-message__parties",
                    p { class: "inbox-message__from", "{from}" }
                    if !to.is_empty() {
                        p { class: "inbox-message__to", "to {to}" }
                    }
                }
                div { class: "inbox-message__meta",
                    time { datetime: "{message.occurred_at}", "{when}" }
                    span { class: "inbox-message__delivery",
                        "{page.channel} · {message.delivery}"
                        if !audience.is_empty() { " · {audience}" }
                    }
                    if let Some(filing) = message.filing.as_deref() {
                        span { class: "inbox-message__filing", "{filing}" }
                    }
                }
            }
            if message.delivery == "unknown" {
                p { class: "nav-muted", "Delivery has not been confirmed. Check the provider before sending another reply." }
            } else if message.delivery == "failed" {
                p { class: "nav-muted", "The provider rejected this reply. Check the receiving account and channel configuration." }
            }
            div { class: "inbox-message__body", "{message.body}" }
            for image in images.iter() {
                figure { class: "inbox-message__image",
                    a { href: "{image.href}",
                        img {
                            src: "{image.href}",
                            alt: "{attachment_label(image)}",
                            loading: "lazy",
                        }
                    }
                    figcaption { class: "nav-muted", "{attachment_label(image)}" }
                }
            }
            if !files.is_empty() {
                ul { class: "inbox-message-attachments",
                    for attachment in files.iter() {
                        li {
                            a { class: "nav-link", href: "{attachment.href}",
                                "{attachment_label(attachment)}"
                            }
                        }
                    }
                }
            }
            if let Some(reference) = message.provider_message_id.as_ref() {
                p { class: "inbox-message__reference nav-muted", "Provider message: {reference}" }
            }
        }
    }
}

#[allow(clippy::too_many_lines)]
pub fn inbox_thread_body(page: &InboxThreadPage) -> Element {
    let role = page.role;
    let title = page.title.clone();
    let unread = if page.unread { "Unread" } else { "Read" };
    let brand = page.brand_key.as_deref().unwrap_or("unbranded");
    let fi_metadata = page.provider_account.starts_with("google_fi:");
    let next_action = if page.next_action == "Reassign"
        && page.assign_action.is_none()
        && (page.channel == "voice" || fi_metadata)
    {
        "Review"
    } else {
        page.next_action.as_str()
    };
    let messages = page
        .messages
        .iter()
        .map(|message| inbox_message_article(message, page));
    let note = page.note_action.clone().map(|action| {
        rsx! {
            FormCard {
                title: "Internal note".to_string(),
                action,
                submit_label: "Save note".to_string(),
                heading: Heading::H2,
                csrf_token: Some(page.csrf_token.clone()),
                fields: vec![Field::textarea("Note", "body", "", 4).required()],
            }
        }
    });
    let private_social = page.interaction_type == "direct_message"
        || page.messages.iter().any(|message| {
            message.direction == "inbound" && message.visibility.as_deref() == Some("private")
        });
    let unsupported_private =
        private_social && matches!(page.channel.as_str(), "threads" | "youtube" | "tiktok");
    let reply = page
        .reply_action
        .clone()
        .filter(|_| !unsupported_private)
        .map(|action| {
            let mut fields = vec![Field::textarea("Reply", "body", "", 4).required()];
            if matches!(
                page.channel.as_str(),
                "facebook" | "instagram" | "threads" | "youtube" | "tiktok"
            ) {
                let private = private_social;
                let mut audiences = Vec::new();
                if !private {
                    audiences.push(Choice::new("public", "Public reply"));
                }
                if matches!(page.channel.as_str(), "facebook" | "instagram") {
                    audiences.push(Choice::new("private", "Private reply"));
                }
                fields.push(
                    Field::select(
                        "Reply audience",
                        "visibility",
                        audiences,
                        Some(if private { "private" } else { "public" }.into()),
                    )
                    .required(),
                );
            }
            rsx! {
                FormCard {
                    title: "Send a reply".to_string(),
                    action,
                    submit_label: "Send reply".to_string(),
                    heading: Heading::H2,
                    csrf_token: Some(page.csrf_token.clone()),
                    fields,
                }
            }
        });
    let (back, back_label, active) = match page.project_code.as_ref() {
        Some(code) => (
            format!("/app/projects/{code}/inbox"),
            "Communications inbox",
            "Projects",
        ),
        None => (INBOX_PATH.to_string(), "Inbox", "Inbox"),
    };
    rsx! {
        document::Title { "{title} · Navigator" }
        document::Meta { name: "description", content: "One inbox conversation." }
        crate::redesign::Shell {
            destinations: page.shell.counts.destinations(role, None, false),
            active,
            logo: page.logo.clone(),
            person: page.shell.person.clone(),
            firms: crate::redesign::ShellFirms { firms: page.shell.firms.clone(), selected: None, path: back.clone() },
            alerts: page.shell.counts.overdue(),
            div { id: "inbox-thread", class: "inbox-redesign",
                crate::keyboard::PageShortcuts { shortcuts: crate::keyboard::inbox_shortcuts(page.note_action.is_some(), page.reply_action.is_some()) }
                a { class: "pm-back", href: "{back}", {crate::redesign::ic("left")} "{back_label}" }
                div { class: "page-head",
                    div {
                        h1 { "{title}" }
                        p {
                            "From "
                            if let Some(href) = page.contact_href.as_ref() {
                                a { class: "nav-link", href: "{href}", "{page.sender}" }
                            } else {
                                b { "{page.sender}" }
                            }
                            " · {channel_name(&page.channel)} · "
                            if let Some(href) = page.project_href.as_ref() {
                                a { class: "nav-link", href: "{href}", "{page.assignee}" }
                            } else {
                                "{page.assignee}"
                            }
                        }
                    }
                    div { class: "actions",
                        span { class: "tag {triage_tone(next_action)}", "{next_action}" }
                    }
                }
                if let Some(error) = page.error.clone() {
                    div { class: "callout warn", role: "alert", style: "margin-bottom:12px", "{error}" }
                }
                { action_bar(page) }
                { crate::inbox_thread_filing::review_card(page.filing.as_ref(), &page.csrf_token) }
                div { class: "two",
                    div { class: "stack",
                        div { class: "card",
                            div { class: "card-head", h2 { "Messages" } span { class: "sub", "{page.messages.len()}" } }
                            div { class: "card-body",
                                if page.bodies_visible {
                                    div { id: "inbox-messages", class: "stack", style: "gap:10px", {messages} }
                                } else {
                                    p { id: "inbox-bodies-hidden", class: "muted",
                                        "Message bodies stay on the project. Assign or reassign from here."
                                    }
                                }
                            }
                        }
                        {reply}
                        if unsupported_private {
                            p { class: "small muted", "This channel supports public comment replies only; private replies are unavailable." }
                        }
                        if fi_metadata {
                            p { class: "small muted", "Imported Fi history cannot send external replies." }
                        } else if page.reply_action.is_none() && page.gmail_draft.is_none() {
                            p { class: "small muted", "Replies require an assigned matter and active Lawyer or Clerk participation. Owner and the firm administrator may reply to texts and supported social interactions." }
                        }
                    }
                    div { class: "stack",
                        div { class: "card",
                            div { class: "card-head", h2 { "Conversation" } }
                            dl { class: "facts", "aria-label": "Conversation facts",
                                dt { "Channel" } dd { {channel_icon(&page.channel)} "{channel_name(&page.channel)}" }
                                dt { "Brand" } dd { "{brand}" }
                                dt { "Project" } dd { "{page.assignee}" }
                                dt { "Status" } dd { "{unread}" }
                                dt { "Delivery" } dd { "{page.delivery}" }
                                dt { "Account" } dd { "{page.provider_account}" }
                                dt { "Type" } dd { "{page.interaction_type}" }
                                if let Some(source) = page.source_page.as_ref() {
                                    dt { "Received via" } dd { "{source}" }
                                }
                                if let Some(reference) = page.provider_post_id.as_ref() {
                                    dt { "Provider post" } dd { "{reference}" }
                                }
                                if let Some(reference) = page.provider_thread_ref.as_ref() {
                                    dt { "Provider thread" } dd { "{reference}" }
                                }
                            }
                            div { class: "card-body stack", style: "gap:10px;padding-top:0",
                                { assign_control(page, false) }
                                { trash_control(page) }
                            }
                        }
                        { facts_list(page) }
                { work_controls(page) }
                        {note}
                        { link_phone_control(page) }
                        div { class: "callout", "Filed by Navigator’s inbound triage. The original message is kept on the matter as a Communication." }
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
    fn channel_filter_links_keep_the_selected_brand() {
        let mut view = page(ViewerRole::Lawyer, Vec::new());
        view.brand_filter = Some("vesta".into());
        view.brands = vec![BrandOption {
            key: "vesta".into(),
            name: "Vesta".into(),
        }];
        let html = list_html(&view);
        assert!(html.contains("channel=sms&#38;brand=vesta"), "{html}");
    }

    #[test]
    fn direction_and_attachment_filters_compose_with_the_existing_ones() {
        let mut view = page(
            ViewerRole::Lawyer,
            vec![
                InboxRowView {
                    work: InboxWorkView::default(),
                    mailbox_address: None,
                    id: "c1".into(),
                    href: "/app/inbox/c1".into(),
                    channel: "email".into(),
                    brand_key: Some("neon".into()),
                    assignee: "Unassigned".into(),
                    unread: true,
                    delivery: "received".into(),
                    next_action: String::new(),
                    subject: "Notice".into(),
                    sender: "court@example.com".into(),
                    updated: "Oct 11, 04:06 UTC".into(),
                    updated_iso: "2026-10-11T04:06:15+00:00".into(),
                    updated_short: "Oct 11".into(),
                    direction: store::inbox::direction::INBOUND.into(),
                    has_attachments: true,
                    sent: false,
                    preview: None,
                    person: None,
                },
                InboxRowView {
                    work: InboxWorkView::default(),
                    mailbox_address: None,
                    id: "c2".into(),
                    href: "/app/inbox/c2".into(),
                    channel: "email".into(),
                    brand_key: Some("neon".into()),
                    assignee: "Unassigned".into(),
                    unread: false,
                    delivery: "sent".into(),
                    next_action: String::new(),
                    subject: "Reply".into(),
                    sender: "firm@example.com".into(),
                    updated: "Oct 12, 04:06 UTC".into(),
                    updated_iso: "2026-10-12T04:06:15+00:00".into(),
                    updated_short: "Oct 11".into(),
                    direction: store::inbox::direction::OUTBOUND.into(),
                    has_attachments: false,
                    sent: false,
                    preview: None,
                    person: None,
                },
            ],
        );
        // All five filters at once: the channel/brand/unread trio from
        // before, plus direction and has-attachments (LAW-238 D3).
        view.channel_filter = Some("email".into());
        view.brand_filter = Some("neon".into());
        view.unread_only = true;
        view.direction_filter = Some(store::inbox::direction::INBOUND.into());
        view.attachments_only = true;
        let html = list_html(&view);
        // Every filter link preserves the other four selections.
        assert!(
            html.contains("channel=email&#38;brand=neon&#38;direction=inbound&#38;unread=true&#38;attachments=true"),
            "{html}"
        );
        // Dropping a filter drops it from every link — the all-channels
        // link carries only the surviving filters.
        view.attachments_only = false;
        view.direction_filter = None;
        let html = list_html(&view);
        assert!(
            html.contains(r#"href="/app/inbox?brand=neon&#38;unread=true""#),
            "{html}"
        );
    }

    /// The conversation's latest message direction and attachment flag
    /// decide the new filters, composed with the existing three.
    #[test]
    #[cfg(feature = "server")]
    fn row_matches_requires_every_selected_filter() {
        let row = store::inbox::IntakeRow {
            mailbox_address: None,
            work: store::inbox::work::InboxWork::default(),
            contact: None,
            id: uuid::Uuid::nil(),
            firm_id: uuid::Uuid::nil(),
            brand_key: Some("neon".into()),
            project_id: None,
            channel: "email".into(),
            assignee: "Unassigned".into(),
            unread: true,
            delivery: "received".into(),
            next_action: "Assign".into(),
            external_address: "court@example.com".into(),
            external_name: None,
            subject: Some("Notice".into()),
            direction: store::inbox::direction::INBOUND.into(),
            has_attachments: true,
            sent: false,
            trashed: false,
            preview: None,
            person: None,
            email_sent_at: Some(
                chrono::DateTime::parse_from_rfc3339("2026-09-10T09:30:00-04:00")
                    .unwrap()
                    .to_utc(),
            ),
            updated_at: chrono::Utc::now(),
        };
        let view = row_view(&row, "/app/inbox/fixture".into());
        assert_eq!(view.updated_short, "Sep 10");
        assert_eq!(view.updated_iso, "2026-09-10T13:30:00+00:00");
        let selected = (
            Some("email"),
            Some("neon"),
            true,
            Some(store::inbox::direction::INBOUND),
            true,
        );
        assert!(row_matches(
            &row, selected.0, selected.1, selected.2, selected.3, selected.4, false
        ));
        // Each filter is load-bearing: drop the match on any one of the
        // five and the row is excluded.
        for (index, miss) in [
            Some("call"),  // channel
            Some("vesta"), // brand
        ]
        .into_iter()
        .enumerate()
        {
            let (channel, brand) = if index == 0 {
                (miss, selected.1)
            } else {
                (selected.0, miss)
            };
            assert!(
                !row_matches(&row, channel, brand, selected.2, selected.3, selected.4, false),
                "filter {index} is load-bearing"
            );
        }
        assert!(row_matches(
            &row, selected.0, selected.1,
            false, // unread_only off: the unread row still matches
            selected.3, selected.4, false
        ));
        // unread_only on excludes a read row.
        let mut read_row = row.clone();
        read_row.unread = false;
        assert!(!row_matches(
            &read_row, selected.0, selected.1, true, selected.3, selected.4, false
        ));
        assert!(!row_matches(
            &row,
            selected.0,
            selected.1,
            true,
            Some(store::inbox::direction::OUTBOUND),
            selected.4,
            false
        ));
        // attachments_only on excludes a row with nothing filed.
        let mut bare_row = row.clone();
        bare_row.has_attachments = false;
        assert!(row_matches(
            &bare_row, selected.0, selected.1, true, selected.3, false, false
        ));
        assert!(!row_matches(
            &bare_row, selected.0, selected.1, true, selected.3, true, false
        ));
    }

    #[test]
    fn unread_links_keep_channel_and_brand_and_thread_shows_the_source() {
        let mut view = page(ViewerRole::Lawyer, Vec::new());
        view.brand_filter = Some("neon".into());
        view.channel_filter = Some("email".into());
        let html = list_html(&view);
        assert!(
            html.contains("channel=email&#38;brand=neon&#38;unread=true"),
            "{html}"
        );
        let mut view = base_thread();
        view.brand_key = Some("neon".into());
        view.provider_account = "receiving-account".into();
        view.sender = "sender@example.com".into();
        let html = thread(&view);
        for context in [
            "receiving-account",
            "sender@example.com",
            "source-message-1",
            "2026-10",
        ] {
            assert!(html.contains(context), "missing {context}: {html}");
        }
    }

    #[test]
    fn unsupported_private_replies_have_no_empty_audience_composer() {
        let mut view = base_thread();
        view.channel = "youtube".into();
        view.interaction_type = "direct_message".into();
        view.reply_action = Some("/app/inbox/c1/replies".into());
        let html = thread(&view);
        assert!(!html.contains("Send a reply"));
        assert!(html.contains("private replies are unavailable"));
    }

    #[test]
    fn private_message_composer_never_offers_a_public_reply() {
        let mut view = base_thread();
        view.channel = "instagram".into();
        view.messages[0].visibility = Some("private".into());
        view.reply_action = Some("/app/inbox/c1/replies".into());
        let html = thread(&view);
        assert!(html.contains("Private reply"), "{html}");
        assert!(!html.contains("Public reply"), "{html}");
    }

    #[test]
    fn channel_filter_keeps_only_matching_conversations() {
        assert!(channel_matches("instagram", Some("instagram")));
        assert!(!channel_matches("email", Some("instagram")));
        assert!(channel_matches("email", None));
        assert!(brand_matches(Some("neon"), Some("neon")));
        assert!(!brand_matches(Some("other"), Some("neon")));
        assert!(!brand_matches(None, Some("neon")));
        assert!(brand_matches(None, None));
    }

    #[cfg(feature = "server")]
    #[test]
    fn voice_filter_preserves_the_selected_brand() {
        let mut view = page(ViewerRole::Owner, Vec::new());
        view.channels = super::inbox_channels();
        view.brand_filter = Some("neon".into());
        let html = list_html(&view);
        assert!(
            html.contains(r#"href="/app/inbox?channel=voice&#38;brand=neon""#),
            "the Inbox must offer voice calls without dropping the Brand filter: {html}"
        );
    }

    fn page(role: ViewerRole, rows: Vec<InboxRowView>) -> InboxPage {
        let mut brands = rows
            .iter()
            .filter_map(|row| row.brand_key.clone())
            .collect::<Vec<_>>();
        brands.sort();
        brands.dedup();
        let brands = brands
            .into_iter()
            .map(|key| BrandOption {
                name: key.clone(),
                key,
            })
            .collect();
        let total_rows = u64::try_from(rows.len()).unwrap_or(0);
        InboxPage {
            counts: InboxCounts::default(),
            mailbox_filter: None,
            work_queue: None,
            search: None,
            mailboxes: Vec::new(),
            role,
            title: "Inbox".into(),
            rows,
            base_href: "/app/inbox".into(),
            offset: 0,
            total_rows,
            page_size: 50,
            channel_filter: None,
            unread_only: false,
            brand_filter: None,
            direction_filter: None,
            attachments_only: false,
            sent_only: false,
            trash_only: false,
            brands,
            compose_action: None,
            csrf_token: String::new(),
            channels: [
                "email",
                "sms",
                "facebook",
                "instagram",
                "threads",
                "youtube",
                "tiktok",
                "x",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            error: None,
            logo: None,
            tokens_href: String::new(),
            firm_name: "Practice".into(),
            shell: InboxShell::default(),
            project_code: None,
            project_client: None,
            project_tabs: Vec::new(),
            logged_communications_href: None,
        }
    }

    /// The workspace as a browser would receive it, nothing selected: the Firm Inbox's chat layout, or one Project's
    /// mail-client list.
    fn list_html(page: &InboxPage) -> String {
        if page.project_code.is_some() {
            dioxus_ssr::render_element(rsx! { InboxWorkspace { page: page.clone() } })
        } else {
            dioxus_ssr::render_element(rsx! { InboxChat { page: page.clone(), thread: None } })
        }
    }

    fn thread(page: &InboxThreadPage) -> String {
        dioxus_ssr::render_element(inbox_thread_body(page))
    }

    #[test]
    fn gmail_archive_control_explains_readiness_and_replay() {
        let mut page = base_thread();
        page.gmail_archive = Some(GmailArchiveView {
            action: "/app/inbox/example/gmail/archive".into(),
            ready: false,
            configured: true,
            all_archived: false,
        });
        let render =
            |page: &InboxThreadPage| dioxus_ssr::render_element(gmail_archive_control(page));
        assert!(render(&page).contains("File the remaining messages"));
        assert!(!render(&page).contains("Archive in Gmail"));
        page.gmail_archive.as_mut().unwrap().ready = true;
        assert!(render(&page).contains("Archive in Gmail"));
        page.gmail_archive.as_mut().unwrap().all_archived = true;
        assert!(render(&page).contains("Archived in Gmail"));
        assert!(!render(&page).contains("Archive in Gmail"));
    }

    #[test]
    fn gmail_draft_control_uses_the_consent_action_with_session_csrf() {
        let mut page = base_thread();
        let render = |page: &InboxThreadPage| dioxus_ssr::render_element(gmail_draft_control(page));
        assert!(render(&page).is_empty());
        page.csrf_token = "synthetic-csrf".into();
        page.gmail_draft = Some(GmailDraftView {
            action: "/app/inbox/example/gmail/drafts".into(),
            submission: "synthetic-submission".into(),
            message: "synthetic-message".into(),
            configured: true,
        });
        let html = render(&page);
        assert!(html.contains("Draft reply in Gmail"));
        assert!(html.contains("Continue to Gmail consent"));
        assert!(html.contains(r#"name="_csrf" value="synthetic-csrf""#));
        assert!(html.contains(r#"action="/app/inbox/example/gmail/drafts""#));
        assert!(!html.contains("Send reply"));
        assert!(!thread(&page).contains("Replies require an assigned matter"));
    }

    #[test]
    fn action_bar_offers_claim_done_snooze_unread_and_the_way_back() {
        let mut page = base_thread();
        let render = |page: &InboxThreadPage| dioxus_ssr::render_element(action_bar(page));
        assert!(render(&page).is_empty());
        page.workspace_conversation = Some("example".into());
        let open = render(&page);
        for action in ["claim", "done", "tomorrow", "unread"] {
            assert!(open.contains(&format!(r#"value="{action}""#)), "{action}");
        }
        assert!(!open.contains("Move to Inbox"));
        page.work.owner_name = Some("Synthetic Lawyer".into());
        let owned = render(&page);
        assert!(owned.contains("Work: Synthetic Lawyer"));
        assert!(!owned.contains(r#"value="claim""#));
        page.work.snoozed_until = Some("Dec 17, 9:00 AM UTC".into());
        let snoozed = render(&page);
        assert!(snoozed.contains("Snoozed until Dec 17, 9:00 AM UTC"));
        assert!(snoozed.contains("Move to Inbox"));
        page.work.done = true;
        let done = render(&page);
        assert!(done.contains(r#"role="status">Done</span>"#));
        assert!(!done.contains(r#"value="done""#));
    }

    #[test]
    fn the_views_rail_counts_the_open_queues_and_marks_the_current_view() {
        let mut page = page(ViewerRole::Owner, Vec::new());
        page.counts = InboxCounts {
            inbox: 7,
            mine: 2,
            review: 3,
        };
        page.work_queue = Some("review".into());
        let html = dioxus_ssr::render_element(inbox_views(&page, Filters::of(&page)));
        for label in [
            "Inbox",
            "Assigned to me",
            "Unassigned",
            "Needs review",
            "Snoozed",
            "Done",
            "Sent",
            "Trash",
        ] {
            assert!(html.contains(label), "{label}");
        }
        assert!(html.contains(r#"<span class="inbox-views__count">7</span>"#));
        assert!(
            html.contains(r#"href="/app/inbox?work=review" aria-current="page""#)
                || html.contains(r#"aria-current="page""#)
        );
        assert!(html.contains("work=snoozed"));
        assert!(html.contains("trash=true"));
    }

    fn base_thread() -> InboxThreadPage {
        InboxThreadPage {
            gmail_archive: None,
            gmail_draft: None,
            filing: None,
            workspace_conversation: None,
            work: InboxWorkView::default(),
            mailbox: None,
            shell: InboxShell::default(),
            role: ViewerRole::Owner,
            title: "Question".into(),
            project_code: None,
            project_href: None,
            brand_key: Some("neon".into()),
            provider_account: "support@example.com".into(),
            source_page: Some("support@example.com".into()),
            sender: "sender@example.com".into(),
            interaction_type: "message".into(),
            provider_post_id: None,
            provider_thread_ref: None,
            channel: "email".into(),
            assignee: "Unassigned".into(),
            unread: true,
            delivery: "received".into(),
            next_action: "Assign to a project".into(),
            bodies_visible: true,
            facts: Vec::new(),
            messages: vec![InboxMessageView {
                filing_status: None,
                id: "m1".into(),
                direction: "inbound".into(),
                body: "Hello from outside.".into(),
                delivery: "received".into(),
                internal: false,
                occurred_at: "2026-10-10T12:00:00Z".into(),
                occurred_label: String::new(),
                automated: false,
                provider_message_id: Some("source-message-1".into()),
                filing: None,
                visibility: None,
                attachments: Vec::new(),
            }],
            projects: vec![ProjectOption {
                id: "project-1".into(),
                label: "Alpha (alpha)".into(),
            }],
            assign_action: Some("/app/owner/inbox/c1/assign".into()),
            can_attribute: true,
            note_action: None,
            reply_action: None,
            assistant_reply_action: None,
            contact_href: None,
            link_phone_action: None,
            trash_action: Some("/app/inbox/c1/trash".into()),
            trashed: false,
            csrf_token: "token".into(),
            error: None,
            assigned: None,
            logo: None,
            tokens_href: String::new(),
            firm_name: "Practice".into(),
        }
    }

    #[test]
    fn project_thread_shows_filing_separately_from_delivery() {
        let mut page = base_thread();
        page.project_code = Some("sample-litigation".into());
        page.messages[0].filing = Some("Not yet filed".into());
        let html = thread(&page);
        assert!(html.contains("Not yet filed"), "{html}");
        assert!(html.contains("email · received"), "{html}");
    }

    #[test]
    fn compose_is_a_modal_dialog_offered_only_when_the_server_allows_it() {
        let plain = list_html(&page(ViewerRole::Owner, vec![]));
        assert!(!plain.contains("id=\"inbox-compose\""), "{plain}");
        assert!(!plain.contains(">New text<"), "{plain}");

        let mut composing = page(ViewerRole::Owner, vec![]);
        composing.compose_action = Some("/app/inbox/texts".into());
        composing.csrf_token = "token".into();
        let html = list_html(&composing);
        assert!(html.contains("aria-controls=\"inbox-compose\""), "{html}");
        assert!(html.contains(">New text<"), "{html}");
        // The form lives inside the closed dialog, never as a box on the page.
        let dialog = &html[html
            .find("<dialog id=\"inbox-compose\"")
            .expect("a compose dialog")..];
        assert!(
            !dialog[..dialog.find('>').unwrap()].contains(" open"),
            "{dialog}"
        );
        assert!(dialog.contains("action=\"/app/inbox/texts\""), "{dialog}");
        for name in ["name=\"to\"", "name=\"body\"", "name=\"consent\""] {
            assert!(dialog.contains(name), "{name}: {dialog}");
        }
        assert_eq!(
            html.matches("action=\"/app/inbox/texts\"").count(),
            1,
            "{html}"
        );
    }

    #[test]
    fn the_sent_folder_is_a_mailbox_that_keeps_the_other_filters() {
        let mut view = page(ViewerRole::Owner, Vec::new());
        view.channel_filter = Some("sms".into());
        let html = list_html(&view);
        assert!(
            html.contains(r#"href="/app/inbox?channel=sms&#38;sent=true""#),
            "{html}"
        );
        assert!(html.contains("<h1>Inbox</h1>"), "{html}");

        view.sent_only = true;
        let html = list_html(&view);
        assert!(html.contains("<h1>Sent</h1>"), "{html}");
        assert!(
            html.contains(
                r#"href="/app/inbox?channel=sms&#38;sent=true" aria-current="page">Sent</a>"#
            ),
            "{html}"
        );
        // Inbox drops only the Sent filter.
        assert!(
            html.contains(r#"href="/app/inbox?channel=sms">Inbox<span"#),
            "{html}"
        );
    }

    #[test]
    fn the_firm_inbox_header_carries_no_parked_calls_link_or_subtitle() {
        let mut view = page(ViewerRole::Owner, Vec::new());
        view.channel_filter = Some("voice".into());
        let html = list_html(&view);
        assert!(!html.contains("Parked calls"), "{html}");
        assert!(!html.contains("Conversations across the firm"), "{html}");

        view.sent_only = true;
        assert!(list_html(&view).contains("Conversations someone at the firm wrote in"));
    }

    #[test]
    fn the_project_reading_dialog_is_a_closed_modal_until_a_row_is_selected() {
        let mut project = page(ViewerRole::Lawyer, Vec::new());
        project.project_code = Some("alpha".into());
        let html = list_html(&project);
        let dialog = &html[html
            .find("<dialog id=\"inbox-pane\"")
            .expect("a reading dialog")..];
        assert!(
            !dialog[..dialog.find('>').unwrap()].contains(" open"),
            "{dialog}"
        );
        assert!(dialog.contains(r#"aria-label="Close""#), "{dialog}");
        assert!(!dialog.contains("inbox-pane__thread"), "{dialog}");
    }

    #[test]
    fn the_reading_dialog_links_an_assigned_conversation_to_its_project() {
        let mut assigned = base_thread();
        assigned.assignee = "Alpha".into();
        assigned.project_href = Some("/app/projects/alpha".into());
        let html = dioxus_ssr::render_element(inbox_pane_body(&assigned, "/app/inbox/c1"));
        assert!(
            html.contains(r#"href="/app/projects/alpha">Alpha</a>"#),
            "{html}"
        );

        let html = dioxus_ssr::render_element(inbox_pane_body(&base_thread(), "/app/inbox/c1"));
        assert!(!html.contains("/app/projects/"), "{html}");
        assert!(html.contains("Unassigned"), "{html}");
    }

    #[test]
    fn the_reading_pane_assigns_to_a_project_and_returns_to_the_inbox() {
        let page = base_thread();
        let html = dioxus_ssr::render_element(inbox_pane_body(&page, "/app/inbox/c1"));
        assert!(
            html.contains(r#"action="/app/owner/inbox/c1/assign""#),
            "{html}"
        );
        assert!(html.contains(r#"name="next" value="inbox""#), "{html}");
        assert!(
            html.contains(r#"<label for="inbox-assign-project""#),
            "{html}"
        );
        assert!(
            html.contains(r#"<option value="project-1">Alpha (alpha)</option>"#),
            "{html}"
        );
        assert!(html.contains("Assign to project"), "{html}");

        let mut assigned = base_thread();
        assigned.assignee = "Alpha".into();
        let html = dioxus_ssr::render_element(inbox_pane_body(&assigned, "/app/inbox/c1"));
        assert!(html.contains("Move to project"), "{html}");

        let mut no_projects = base_thread();
        no_projects.projects.clear();
        let html = dioxus_ssr::render_element(inbox_pane_body(&no_projects, "/app/inbox/c1"));
        assert!(!html.contains("inbox-assign-project"), "{html}");
    }

    #[test]
    fn the_thread_confirms_an_assignment_and_keeps_the_form_up() {
        let mut page = base_thread();
        page.assignee = "Alpha".into();
        page.assigned = Some("Alpha".into());
        let html = thread(&page);
        assert!(html.contains("Assigned to Alpha."), "{html}");
        assert!(html.contains(r#"role="status""#), "{html}");
        assert!(
            html.contains(r#"action="/app/owner/inbox/c1/assign""#),
            "{html}"
        );
        assert!(
            html.contains(r#"<option value="project-1">Alpha (alpha)</option>"#),
            "{html}"
        );

        let mut unconfirmed = base_thread();
        unconfirmed.assigned = None;
        assert!(!thread(&unconfirmed).contains("Assigned to"));
    }

    #[test]
    fn the_thread_offers_trash_then_restore_and_the_rail_links_the_trash_folder() {
        let mut page = base_thread();
        let html = thread(&page);
        assert!(html.contains(r#"action="/app/inbox/c1/trash""#), "{html}");
        assert!(html.contains("Move to trash"), "{html}");
        assert!(!html.contains(r#"name="restore""#), "{html}");

        page.trashed = true;
        let html = dioxus_ssr::render_element(inbox_pane_body(&page, "/app/inbox/c1"));
        assert!(html.contains("Restore to inbox"), "{html}");
        assert!(html.contains(r#"name="restore" value="true""#), "{html}");

        page.trash_action = None;
        assert!(!thread(&page).contains("/trash"));

        let mut list = super::tests::page(ViewerRole::Owner, Vec::new());
        list.unread_only = true;
        let html = list_html(&list);
        assert!(
            html.contains(r#"href="/app/inbox?unread=true&#38;trash=true""#),
            "{html}"
        );
        list.trash_only = true;
        let html = list_html(&list);
        assert!(html.contains("<h1>Trash</h1>"), "{html}");
    }

    #[test]
    fn the_full_thread_assigns_from_its_conversation_card_and_stays_on_the_conversation() {
        let html = dioxus_ssr::render_element(inbox_thread_body(&base_thread()));
        // The prototype's message page: messages on the left, the conversation card with the assign control on the
        // right.
        let messages = html.find(r#"id="inbox-messages""#).expect(&html);
        let card = html.find("<h2>Conversation</h2>").expect(&html);
        let assign = html
            .find(r#"action="/app/owner/inbox/c1/assign""#)
            .expect(&html);
        assert!(messages < card && card < assign, "{html}");
        assert!(!html.contains(r#"name="next""#), "{html}");
    }

    #[test]
    fn a_message_card_names_its_parties_and_draws_images_full_width() {
        let mut page = base_thread();
        page.messages[0].occurred_label =
            crate::components::utc_label("2026-11-06T22:29:11.5+00:00");
        page.messages[0].attachments = vec![
            InboxAttachmentView {
                filename: Some("photo.jpg".into()),
                kind: None,
                content_type: Some("image/jpeg".into()),
                href: "/app/inbox/c1/messages/m1/attachments/a1".into(),
            },
            InboxAttachmentView {
                filename: Some("retainer.pdf".into()),
                kind: None,
                content_type: Some("application/pdf".into()),
                href: "/app/inbox/c1/messages/m1/attachments/a2".into(),
            },
        ];
        page.messages.push(InboxMessageView {
            filing_status: None,
            id: "m2".into(),
            direction: "outbound".into(),
            body: "Thanks, received.".into(),
            delivery: "submitted".into(),
            internal: false,
            occurred_at: String::new(),
            occurred_label: String::new(),
            automated: true,
            provider_message_id: None,
            filing: None,
            visibility: None,
            attachments: Vec::new(),
        });
        let html = thread(&page);
        assert!(html.contains("Nov 6, 2026, 22:29 UTC"), "{html}");
        // Inbound: from the counterparty, to the receiving account.
        assert!(
            html.contains(r#"<p class="inbox-message__from">sender@example.com</p>"#),
            "{html}"
        );
        assert!(html.contains("to support@example.com"), "{html}");
        // An automatic acknowledgement is labelled as one.
        assert!(html.contains("Practice (automatic)"), "{html}");
        assert!(
            html.contains(r#"<img src="/app/inbox/c1/messages/m1/attachments/a1""#),
            "{html}"
        );
        assert!(
            !html.contains(r#"<img src="/app/inbox/c1/messages/m1/attachments/a2""#),
            "{html}"
        );
        assert!(html.contains("retainer.pdf"), "{html}");
    }

    #[test]
    fn every_inbox_channel_draws_an_icon_and_a_name() {
        for channel in [
            "email",
            "sms",
            "voice",
            "facebook",
            "instagram",
            "threads",
            "youtube",
            "tiktok",
            "x",
        ] {
            let html = dioxus_ssr::render_element(channel_icon(channel));
            assert!(html.contains("<svg"), "{channel}: {html}");
            assert!(html.contains("<path"), "{channel}: {html}");
            assert!(html.contains(r#"aria-hidden="true""#), "{channel}: {html}");
            assert_ne!(channel_name(channel), channel, "{channel}");
        }
    }

    #[test]
    fn only_browser_drawable_images_render_inline() {
        let attachment = |filename: &str, content_type: Option<&str>| InboxAttachmentView {
            filename: Some(filename.into()),
            kind: None,
            content_type: content_type.map(str::to_string),
            href: String::new(),
        };
        assert!(is_inline_image(&attachment("a.bin", Some("image/png"))));
        assert!(is_inline_image(&attachment("IMG.JPG", None)));
        assert!(!is_inline_image(&attachment(
            "a.svg",
            Some("image/svg+xml")
        )));
        assert!(!is_inline_image(&attachment("a.heic", Some("image/heic"))));
        assert!(!is_inline_image(&attachment(
            "a.png",
            Some("application/pdf")
        )));
    }

    #[test]
    fn a_text_thread_offers_to_link_the_number_until_a_person_is_linked() {
        let mut page = base_thread();
        page.channel = "sms".into();
        page.link_phone_action = Some("/app/inbox/c1/contact".into());
        let html = thread(&page);
        assert!(html.contains("Link phone to contact"), "{html}");
        assert!(html.contains("/app/inbox/c1/contact"), "{html}");
        assert!(html.contains("name=\"email\""), "{html}");
        let reading_html = dioxus_ssr::render_element(inbox_pane_body(&page, "/app/inbox/c1"));
        assert!(
            reading_html.contains("Link phone to contact"),
            "{reading_html}"
        );

        page.link_phone_action = None;
        page.contact_href = Some("/app/admin/people/p1".into());
        let reading_html = dioxus_ssr::render_element(inbox_pane_body(&page, "/app/inbox/c1"));
        assert!(
            reading_html.contains(r#"href="/app/admin/people/p1""#),
            "{reading_html}"
        );
        assert!(
            !reading_html.contains("Link phone to contact"),
            "{reading_html}"
        );
        assert!(!thread(&page).contains("Link phone to contact"));
    }

    #[test]
    fn the_transcript_renders_attachments_under_their_message() {
        let mut page = base_thread();
        page.messages[0].attachments = vec![
            InboxAttachmentView {
                filename: Some("exhibit-a.pdf".into()),
                kind: Some("pdf".into()),
                content_type: None,
                href: "/app/projects/24-1043/documents/9f2c".into(),
            },
            InboxAttachmentView {
                filename: None,
                kind: None,
                content_type: None,
                href: "/app/projects/24-1043/documents/aaa1".into(),
            },
        ];
        let html = thread(&page);
        assert!(
            html.contains("href=\"/app/projects/24-1043/documents/9f2c\""),
            "{html}"
        );
        assert!(html.contains("exhibit-a.pdf (pdf)"), "{html}");
        assert!(html.contains("Untitled attachment"), "{html}");

        // A message with nothing filed renders no attachment list.
        page.messages[0].attachments = Vec::new();
        let html = thread(&page);
        assert!(!html.contains("inbox-message-attachments"), "{html}");
    }

    #[test]
    fn thread_attachments_dedupe_the_first_slot_and_keep_list_order() {
        let project_id = uuid::Uuid::from_u128(10);
        let primary_id = uuid::Uuid::nil();
        let filed_id = uuid::Uuid::from_u128(2);
        let asset = |id, filename: &str| store::assets::AttachmentMetadata {
            id,
            filename: Some(filename.into()),
            kind: Some("pdf".into()),
            project_id: Some(project_id),
            content_type: "application/pdf".into(),
            storage_key: "assets/test".into(),
        };
        let views = thread_attachment_views(
            "sample-litigation",
            project_id,
            uuid::Uuid::from_u128(11),
            uuid::Uuid::from_u128(12),
            &[
                asset(primary_id, "exhibit-a.pdf"),
                asset(primary_id, "exhibit-a.pdf"),
                asset(filed_id, "exhibit-b.pdf"),
            ],
            Vec::new(),
        );
        assert_eq!(views.len(), 2, "the first attachment occupies both slots");
        assert_eq!(views[0].filename.as_deref(), Some("exhibit-a.pdf"));
        assert_eq!(views[1].filename.as_deref(), Some("exhibit-b.pdf"));
        assert_eq!(
            views[1].href,
            format!("/app/projects/sample-litigation/documents/{filed_id}")
        );
        assert_eq!(
            attachment_label(&views[0]),
            "exhibit-a.pdf (pdf)".to_string()
        );
    }

    #[test]
    fn bare_inbox_attachments_keep_provider_names_order_and_download_scope() {
        let project = uuid::Uuid::from_u128(10);
        let conversation = uuid::Uuid::from_u128(11);
        let message = uuid::Uuid::from_u128(12);
        let links = [(1_u128, 0_i64, "first.txt"), (2, 1, "second.txt")]
            .into_iter()
            .map(|(id, position, name)| store::inbox::MessageAttachment {
                asset_id: uuid::Uuid::from_u128(id),
                filename: name.into(),
                position,
                sha256: String::new(),
            })
            .collect();
        let views = thread_attachment_views(
            "sample-litigation",
            project,
            conversation,
            message,
            &[],
            links,
        );
        assert_eq!(views.len(), 2);
        assert_eq!(views[0].filename.as_deref(), Some("first.txt"));
        assert_eq!(views[1].filename.as_deref(), Some("second.txt"));
        assert_eq!(views[1].href, format!("/app/api/projects/{project}/inbox/{conversation}/messages/{message}/attachments/{}", uuid::Uuid::from_u128(2)));
    }

    #[test]
    fn a_linked_sender_shows_the_person_without_inferred_client_status() {
        let row = store::inbox::IntakeRow {
            mailbox_address: None,
            work: store::inbox::work::InboxWork::default(),
            contact: Some(store::inbox::ContactLink {
                person_id: uuid::Uuid::nil(),
                name: "Pat Client".into(),
                role: "client".into(),
            }),
            id: uuid::Uuid::nil(),
            firm_id: uuid::Uuid::nil(),
            brand_key: None,
            project_id: None,
            channel: "sms".into(),
            assignee: "Unassigned".into(),
            unread: true,
            delivery: "received".into(),
            next_action: "Assign".into(),
            external_address: "+15555550123".into(),
            external_name: None,
            subject: None,
            direction: store::inbox::direction::INBOUND.into(),
            has_attachments: false,
            sent: false,
            trashed: false,
            preview: None,
            person: None,
            email_sent_at: None,
            updated_at: chrono::Utc::now(),
        };
        assert_eq!(row_view(&row, "/x".into()).sender, "Pat Client");
    }

    #[test]
    fn a_text_thread_reply_has_no_social_audience_picker() {
        let mut page = base_thread();
        page.channel = "sms".into();
        page.reply_action = Some("/app/inbox/c1/replies".into());
        let html = thread(&page);
        assert!(html.contains("/app/inbox/c1/replies"), "{html}");
        assert!(!html.contains("name=\"visibility\""), "{html}");
    }

    #[test]
    fn owner_list_shows_channel_assignee_unread_delivery_and_next_action() {
        let html = list_html(&page(
            ViewerRole::Owner,
            vec![InboxRowView {
                work: InboxWorkView::default(),
                mailbox_address: None,
                id: "c1".into(),
                href: "/app/owner/inbox/c1".into(),
                channel: "sms".into(),
                brand_key: Some("neon".into()),
                assignee: "Unassigned".into(),
                unread: true,
                delivery: "received".into(),
                next_action: "Assign to a project".into(),
                subject: "Question".into(),
                sender: "Pat Client".into(),
                updated: "Oct 11, 04:06 UTC".into(),
                updated_iso: "2026-10-11T04:06:15+00:00".into(),
                updated_short: "Oct 11".into(),
                direction: store::inbox::direction::INBOUND.into(),
                has_attachments: false,
                sent: false,
                preview: None,
                person: None,
            }],
        ));
        assert!(html.contains("inbox-chat__row--unread"), "{html}");
        assert!(html.contains("Choose a conversation"), "{html}");
        for cell in [
            "Pat Client",
            "Question",
            "sms",
            "Unassigned",
            "Oct 11, 04:06 UTC",
            ", unread",
            "Assign to a project",
        ] {
            assert!(html.contains(cell), "{cell}: {html}");
        }
        assert!(html.contains(r#"href="/app/owner/inbox/c1""#), "{html}");
        assert!(
            html.contains(r#"href="/app/inbox?channel=email""#),
            "{html}"
        );
        assert!(html.contains(r#"href="/app/inbox?channel=sms""#), "{html}");
        assert!(
            !html.contains("Filter inbox by Brand"),
            "one Brand needs no switcher: {html}"
        );
    }

    #[test]
    fn owner_thread_assigns_and_hides_bodies_after_assignment_without_participation() {
        let mut hidden = base_thread();
        hidden.bodies_visible = false;
        hidden.messages.clear();
        hidden.next_action = "Reassign".into();
        hidden.assignee = "Alpha".into();
        let html = thread(&hidden);
        assert!(
            html.contains(r#"action="/app/owner/inbox/c1/assign""#),
            "{html}"
        );
        assert!(
            html.contains("Reassign") || html.contains("Assign to a project"),
            "{html}"
        );
        assert!(html.contains("inbox-bodies-hidden"), "{html}");
        assert!(!html.contains("Hello from outside."), "{html}");
        assert!(!html.contains("Send a reply"), "{html}");
    }

    #[test]
    fn lawyer_thread_offers_a_private_note_and_not_a_send() {
        let mut page = base_thread();
        page.role = ViewerRole::Lawyer;
        page.assign_action = None;
        page.note_action = Some("/app/projects/alpha/inbox/c1/notes".into());
        page.reply_action = None;
        page.next_action = "Leave an internal note".into();
        page.messages.push(InboxMessageView {
            filing_status: None,
            id: "m2".into(),
            direction: "internal".into(),
            body: "Private strategy.".into(),
            delivery: "received".into(),
            internal: true,
            occurred_at: "2026-10-10T12:00:00Z".into(),
            occurred_label: String::new(),
            automated: false,
            provider_message_id: None,
            filing: None,
            visibility: None,
            attachments: Vec::new(),
        });
        let html = thread(&page);
        assert!(html.contains("Internal note"), "{html}");
        assert!(html.contains("Private strategy."), "{html}");
        assert!(
            html.contains(r#"action="/app/projects/alpha/inbox/c1/notes""#),
            "{html}"
        );
        assert!(!html.contains("Send a reply"), "{html}");
        assert!(!html.contains("/replies"), "{html}");
    }

    #[test]
    fn clerk_thread_can_send_and_shows_unknown_delivery() {
        let mut page = base_thread();
        page.role = ViewerRole::Clerk;
        page.assign_action = None;
        page.note_action = Some("/app/projects/alpha/inbox/c1/notes".into());
        page.reply_action = Some("/app/projects/alpha/inbox/c1/replies".into());
        page.delivery = "unknown".into();
        page.next_action = "Reconcile delivery".into();
        page.messages.push(InboxMessageView {
            filing_status: None,
            id: "m2".into(),
            direction: "outbound".into(),
            body: "We received your message.".into(),
            delivery: "unknown".into(),
            internal: false,
            occurred_at: "2026-10-10T12:00:00Z".into(),
            occurred_label: String::new(),
            automated: false,
            provider_message_id: None,
            filing: None,
            visibility: Some("private".into()),
            attachments: Vec::new(),
        });
        let html = thread(&page);
        assert!(html.contains("Reconcile delivery"), "{html}");
        assert!(html.contains("email · unknown"), "{html}");
        assert!(
            html.contains(r#"action="/app/projects/alpha/inbox/c1/replies""#),
            "{html}"
        );
        assert!(html.contains("We received your message."), "{html}");
        assert!(html.contains("inbox-message--outbound"), "{html}");
        assert!(html.contains("unknown · Private"), "{html}");
    }

    #[test]
    fn social_thread_discloses_public_reply_audience() {
        let mut page = base_thread();
        page.channel = "instagram".into();
        page.messages[0].visibility = Some("public".into());
        let html = thread(&page);
        assert!(html.contains("instagram · received · Public"), "{html}");
    }

    #[test]
    fn social_reply_form_offers_public_and_private_audiences() {
        let mut page = base_thread();
        page.channel = "instagram".into();
        page.reply_action = Some("/app/inbox/c1/replies".into());
        let html = thread(&page);
        assert!(html.contains("Reply audience"), "{html}");
        assert!(html.contains("name=\"visibility\""), "{html}");
        assert!(html.contains("Public reply"), "{html}");
        assert!(html.contains("Private reply"), "{html}");
        assert!(html.contains("/app/inbox/c1/replies"), "{html}");
    }

    #[test]
    fn threads_and_youtube_replies_are_public_only() {
        for channel in ["threads", "youtube", "tiktok", "facebook"] {
            let mut page = base_thread();
            page.channel = channel.into();
            page.reply_action = Some("/app/inbox/c1/replies".into());
            page.messages[0].visibility = Some(
                if channel == "facebook" {
                    "private"
                } else {
                    "public"
                }
                .into(),
            );
            let html = thread(&page);
            assert!(html.contains("Reply audience"), "{html}");
            if channel == "facebook" {
                assert!(!html.contains("Public reply"), "{html}");
                assert!(html.contains("Private reply"), "{html}");
                assert!(html.contains("facebook · received · Private"), "{html}");
            } else {
                assert!(html.contains("Public reply"), "{html}");
                assert!(!html.contains("Private reply"), "{html}");
            }
        }
    }

    #[test]
    fn channel_and_brand_filters_accept_an_exact_match() {
        assert!(channel_matches("instagram", None));
        assert!(channel_matches("instagram", Some("instagram")));
        assert!(!channel_matches("instagram", Some("facebook")));
        assert!(brand_matches(Some("neon"), None));
        assert!(brand_matches(Some("neon"), Some("neon")));
        assert!(!brand_matches(Some("neon"), Some("vesta")));
        assert!(!brand_matches(None, Some("neon")));
    }

    #[test]
    fn conversation_navigation_stays_within_the_filtered_list() {
        assert_eq!(conversation_target(&Key::ArrowUp, 0, 3), Some(0));
        assert_eq!(conversation_target(&Key::ArrowDown, 0, 3), Some(1));
        assert_eq!(conversation_target(&Key::ArrowDown, 2, 3), Some(2));
        assert_eq!(conversation_target(&Key::Home, 1, 3), Some(0));
        assert_eq!(conversation_target(&Key::End, 1, 3), Some(2));
        assert_eq!(conversation_target(&Key::Enter, 1, 3), None);
        assert_eq!(conversation_target(&Key::End, 0, 0), None);
    }

    #[test]
    fn inbox_list_shows_an_empty_state_and_active_filters() {
        let mut page = page(ViewerRole::Owner, Vec::new());
        page.error = Some("Choose a project first.".into());
        page.channel_filter = Some("instagram".into());
        page.brand_filter = Some("neon".into());
        page.brands = vec![BrandOption {
            key: "neon".into(),
            name: "Neon Law".into(),
        }];
        let html = list_html(&page);
        assert!(html.contains("Choose a project first."), "{html}");
        // The filters sit in the bar over the list; the active filter is marked
        // on its own link with aria-current, and the Filters chip names it.
        assert!(html.contains("class=\"filters inbox-filters\""), "{html}");
        assert!(html.contains("Filters: Instagram, Neon Law"), "{html}");
        // Five filter groups; the views rail marks the open Inbox as the current page.
        assert_eq!(html.matches("aria-current=\"true\"").count(), 5, "{html}");
        assert!(
            html.contains("aria-current=\"page\">Inbox<span class=\"inbox-views__count\">"),
            "{html}"
        );
        assert!(
            html.contains(
                "inbox-rail__link--active\" href=\"/app/inbox?channel=instagram&#38;brand=neon\" aria-current=\"true\"><span class=\"inbox-channel-icon\" data-channel=\"instagram\""
            ),
            "{html}"
        );
        // The channel link names the provider beside its mark.
        assert!(html.contains("</span>Instagram</a>"), "{html}");
        // The Brand group names the Brand.
        assert!(
            html.contains(
                "inbox-rail__link--active\" href=\"/app/inbox?channel=instagram&#38;brand=neon\" aria-current=\"true\">Neon Law</a>"
            ),
            "{html}"
        );
        assert!(html.contains("No conversations yet."), "{html}");
    }

    /// The switcher is offered only when the viewer's conversations span
    /// several Brands; with one Brand and none chosen it stays out of the way.
    #[test]
    fn the_brand_switcher_appears_only_across_several_brands() {
        let mut view = page(ViewerRole::Lawyer, Vec::new());
        view.brands = vec![BrandOption {
            key: "neon".into(),
            name: "Neon Law".into(),
        }];
        assert!(!list_html(&view).contains("Filter inbox by Brand"));
        view.brands.push(BrandOption {
            key: "vesta".into(),
            name: "Vesta".into(),
        });
        let html = list_html(&view);
        assert!(
            html.contains("aria-label=\"Filter inbox by Brand\""),
            "{html}"
        );
        assert!(
            html.contains("href=\"/app/inbox?brand=vesta\">Vesta</a>"),
            "{html}"
        );
    }

    /// Facts come from inbound messages only, deadlines first, with the
    /// attachments count last; the thread renders them as one chip row.
    #[test]
    fn inbound_correspondence_facts_render_on_the_thread() {
        let mut thread = base_thread();
        let mut outbound = thread.messages[0].clone();
        outbound.direction = "outbound".into();
        outbound.body = "We will file by January 9, 2027.".into();
        thread.messages[0].body =
            "Case No. A-24-123456-D: the hearing is on December 18, 2026. Letter of Nov. 2, 2026 enclosed."
                .into();
        thread.messages[0].attachments = vec![InboxAttachmentView {
            filename: Some("notice.pdf".into()),
            kind: None,
            content_type: Some("application/pdf".into()),
            href: "/x".into(),
        }];
        thread.messages.push(outbound);
        let labels = correspondence_facts(&thread.messages)
            .into_iter()
            .map(|fact| fact.label)
            .collect::<Vec<_>>();
        assert_eq!(
            labels,
            vec![
                "Deadline? Dec 18, 2026",
                "Nov 2, 2026",
                "Case A-24-123456-D",
                "1 attachment"
            ]
        );
        thread.facts = correspondence_facts(&thread.messages);
        let html = dioxus_ssr::render_element(inbox_thread_body(&thread));
        assert!(
            html.contains("aria-label=\"Detected in the correspondence\""),
            "{html}"
        );
        assert!(
            html.contains("inbox-chip--deadline\">Deadline? Dec 18, 2026</li>"),
            "{html}"
        );
    }

    #[cfg(feature = "server")]
    mod loaders {
        use super::super::*;

        #[test]
        fn intake_brands_are_sorted_and_deduplicated() {
            let row = |brand: Option<&str>| store::inbox::IntakeRow {
                mailbox_address: None,
                work: store::inbox::work::InboxWork::default(),
                contact: None,
                id: uuid::Uuid::now_v7(),
                firm_id: uuid::Uuid::nil(),
                brand_key: brand.map(str::to_string),
                project_id: None,
                channel: "email".into(),
                assignee: "Unassigned".into(),
                unread: false,
                delivery: "received".into(),
                next_action: "Assign".into(),
                external_address: "a@example.com".into(),
                external_name: Some(" ".into()),
                subject: Some("  ".into()),
                direction: store::inbox::direction::INBOUND.into(),
                has_attachments: false,
                sent: false,
                trashed: false,
                preview: None,
                person: None,
                email_sent_at: None,
                updated_at: chrono::Utc::now(),
            };
            let rows = [
                row(Some("vesta")),
                row(None),
                row(Some("neon")),
                row(Some("vesta")),
            ];
            assert_eq!(
                inbox_brands(&rows),
                vec!["neon".to_string(), "vesta".to_string()]
            );
            // A blank name and subject fall back to the address and a placeholder.
            let view = row_view(&rows[1], "/x".into());
            assert_eq!(view.sender, "a@example.com");
            assert_eq!(view.subject, "(no subject)");
        }
    }
}
