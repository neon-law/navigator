//! The lawyer matter dashboard (`/app/projects/{code}`) as a Dioxus component
//! (#641 Phase 3, projects cluster) — the firm-side single-matter view.
//!
//! The successor to the `admin::projects_detail_lawyer` render. Reached only
//! through `store::access::matter_viewer` — a participation row is required of
//! every tier, Owner and Admin included (ENG-81); a lawyer not on the matter,
//! and a non-lawyer caller, both get `404` (the matter does not exist for
//! them). An Owner/Admin who holds no row instead renders
//! [`crate::admin_unassigned_project_detail::AdminUnassignedProjectDetail`], a
//! narrower sibling page — see [`crate::matter_surface`].
//!
//! The page is a shell, not a pile: the header, the summary fact grid, and the
//! tabbed sections live here, while each section's panel lives in its own
//! module — documents in [`crate::lawyer_project_documents`], the notation
//! board in [`crate::lawyer_project_notations`], the participation ledger in
//! [`crate::lawyer_project_participation`], the testimonial card in
//! [`crate::lawyer_project_testimonial`], and billing in [`crate::project_billing`]. The write forms render markup that
//! posts to the existing native `/app/projects/{code}/...` handlers; only the
//! rendering moves.
//!
//! The calendar is [`crate::project_calendar`] scoped to this matter. It is
//! the matter timeline: every docket entry on the matter's cases joined with
//! every open deadline, in date order ([`crate::project_timeline`]).

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{FactCard, FactGrid, Field, FormCard, Toast, ToastTone};
#[cfg(feature = "server")]
use crate::csrf::CsrfToken;
use crate::lawyer_project_communications::{communications_tab, notes_tab, CommunicationRow};
use crate::lawyer_project_documents::{documents_table, LawyerDocRow};
use crate::lawyer_project_notations::{ProjectNotationBoard, ProjectNotationRow};
use crate::lawyer_project_participation::{
    may_govern_lawyer_dri, ParticipationRow, ParticipationTable,
};
use crate::lawyer_project_testimonial::{admin_testimonial_card, AdminTestimonialView};
use crate::people::ViewerRole;
use crate::project_billing::{BillingTab, GenerateInvoiceView, MatterTimer, TimeEntryRow};
use crate::project_stages::{MatterStageView, StageSection};
use crate::project_tasks::{AssigneeChoice, TaskRow, TasksTab};

#[cfg(feature = "server")]
use crate::lawyer_project_documents::{
    asset_kind_choices, service_lines, upload_form_help, visibility_word, LawyerDocRevision,
};
#[cfg(feature = "server")]
use crate::lawyer_project_notations::project_notation_board;
#[cfg(feature = "server")]
use crate::lawyer_project_participation::to_participation_rows;

/// The workbench's read query: the `?error=` flash a refused write redirects
/// back with, the write forms' success flash, and the generate-invoice
/// action's confirm step (`?confirm=1`).
#[derive(Deserialize, Default)]
pub struct MatterQuery {
    #[serde(default)]
    pub folder: String,
    /// The Documents tab's file-name search.
    #[serde(default)]
    pub term: String,
    /// The Documents tab's Expand all (`1`) or Collapse all (`0`).
    #[serde(default)]
    pub expand: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub flash: Option<String>,
    #[serde(default)]
    pub confirm: Option<String>,
    pub through: Option<chrono::NaiveDate>,
    /// Expenses left off the invoice being previewed, comma-separated.
    #[serde(default)]
    pub hold: Option<String>,
    #[serde(default)]
    pub review: Option<String>,
    /// Billing's "Record expense" for one receipt filed in Costs: the drawer opens filled from it.
    #[serde(default)]
    pub receipt: Option<uuid::Uuid>,
    /// The Communications list's `page[offset]`.
    #[serde(
        default,
        rename = "page[offset]",
        deserialize_with = "crate::components::pagination::deserialize_lenient_u64"
    )]
    pub offset: Option<u64>,
}

pub use crate::sections::page::MatterTab;

/// The summary strip under the tab bar: the handful of facts a matter opens
/// with, derived from data the view already carries. A fact this matter does
/// not have is left out rather than shown as a zero, and the strip itself is
/// skipped when nothing renders in it. Docket and work counts use the same
/// rows shown on their respective pages.
fn matter_fact_grid(view: &LawyerDetailView) -> Element {
    let open = view.tasks.iter().filter(|row| row.state != "done");
    let open_tasks = open.clone().count();
    let earliest_task = open
        .filter_map(|row| row.due_on.as_deref().map(|date| (date, row)))
        .min_by_key(|(date, _)| *date);
    let overdue_tasks = view
        .tasks
        .iter()
        .filter(|row| row.is_overdue(&view.today))
        .count();
    let wip = view.wip.clone();
    let outstanding = view.outstanding.clone();
    let unread_inbox = view.unread_inbox;
    let overdue_deadlines = view.deadlines.iter().filter(|row| row.overdue).count();
    let has_facts = !view.deadlines.is_empty()
        || open_tasks > 0
        || unread_inbox > 0
        || wip.is_some()
        || outstanding.is_some();

    if !has_facts {
        return rsx! {};
    }

    rsx! {
        section { class: "lawyer-detail__section lawyer-detail__summary",
            FactGrid {
                if let Some(first) = view.deadlines.first() {
                    FactCard { title: "Open deadlines".to_string(),
                        span { class: "lawyer-detail__fact-value", "{view.deadlines.len()}" }
                        if overdue_deadlines > 0 {
                            span { "{overdue_deadlines} overdue" }
                        }
                        div {
                            "{first.due}"
                            if !first.title.is_empty() { " · {first.title}" }
                        }
                    }
                }
                if open_tasks > 0 {
                    FactCard { title: "Open tasks".to_string(),
                        span { class: "lawyer-detail__fact-value", "{open_tasks}" }
                        if overdue_tasks > 0 {
                            span { "{overdue_tasks} overdue" }
                        }
                        if let Some((date, task)) = earliest_task {
                            div {
                                "Earliest due "
                                time { datetime: "{date}", "{date}" }
                                " · {task.title}"
                            }
                        }
                    }
                }
                if unread_inbox > 0 {
                    FactCard { title: "Unread correspondence".to_string(),
                        a {
                            href: format!("/app/projects/{}/inbox", view.code),
                            class: "lawyer-detail__fact-value lawyer-detail__fact-link",
                            "{unread_inbox}",
                        }
                    }
                }
                if let Some(wip) = wip {
                    FactCard { title: "Work in progress".to_string(),
                        span { class: "lawyer-detail__fact-value", "{wip}" }
                    }
                }
                if let Some(outstanding) = outstanding {
                    FactCard { title: "Outstanding balance".to_string(),
                        span { class: "lawyer-detail__fact-value", "{outstanding}" }
                    }
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct EnvelopeRow {
    pub id: String,
    pub status: String,
    #[serde(default)]
    pub next_action: Option<String>,
    pub documents: Vec<String>,
    pub signers: Vec<String>,
}

/// The selected view on the lawyer's Deadlines tab.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Debug, Default)]
pub enum DeadlineTabView {
    #[default]
    Details,
    Timeline {
        sort: String,
        dir: String,
    },
    CourtDateReview,
}

#[cfg(any(feature = "server", test))]
impl DeadlineTabView {
    fn from_query(review: Option<&str>, calendar: &crate::project_calendar::CalendarQuery) -> Self {
        use crate::project_calendar::{sort_dir, sort_field, MATTER_COLUMNS};
        if review == Some("court-dates") {
            Self::CourtDateReview
        } else if let Some(sort) = calendar.sort.as_deref() {
            Self::Timeline {
                sort: sort_field(Some(sort), MATTER_COLUMNS),
                dir: sort_dir(calendar.dir.as_deref()),
            }
        } else {
            Self::Details
        }
    }
}

/// The rendered lawyer workbench — every field wasm-safe (plain scalars; no
/// `store`/`SeaORM`/`cloud`/`repos` type crosses to the client build).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)] // Independent facts about one matter page.
pub struct LawyerDetailView {
    #[serde(default)]
    pub document_folder: String,
    #[serde(default)]
    pub document_term: String,
    #[serde(default)]
    pub document_expand: Option<bool>,
    #[serde(default)]
    pub record_sort: String,
    #[serde(default)]
    pub record_dir: String,
    #[serde(default)]
    pub matter_answers: Vec<crate::intake_review::NotationAnswerRow>,
    /// The matter's one tab strip: Overview, its synced `pages:` through the
    /// lawyer lens, then the workbench built-ins.
    pub page_tabs: Vec<crate::sections::page::PageTab>,
    #[serde(default)]
    pub onboarding: crate::sections::engagement::OnboardingSummary,
    /// The engagement letter, and the offboarding letter once it applies, previewed on Overview.
    #[serde(default)]
    pub letters: Vec<crate::lifecycle_letters::LetterPreview>,
    pub id: String,
    pub code: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub status: String,
    /// Which house brand's storefront this matter was opened through
    /// (`store::projects::Project::brand`) — `"neon"` or
    /// `"delete-your-data"` today.
    pub brand: String,
    /// The brand's display name (`Guieb & Shook`), or its key when no row names it.
    #[serde(default)]
    pub brand_name: String,
    /// The matter's jurisdiction (`Project::jurisdiction_id`) and its map; `None` until one is set.
    #[serde(default)]
    pub jurisdiction: Option<crate::jurisdiction_map::JurisdictionView>,
    /// The IOLTA the matter's invoices collect into (`NV IOLTA`), from the Firm's Stripe trust routes; `None`
    /// when no route serves the matter, so its trust invoices are refused.
    #[serde(default)]
    pub trust_account: Option<String>,
    #[serde(default)]
    pub onboarding_jurisdiction: Option<String>,
    #[serde(default)]
    pub client_portal_href: Option<String>,
    pub entity_name: Option<String>,
    /// `store::projects::Project::inserted_at` (RFC 3339): when the matter
    /// was opened.
    #[serde(default)]
    pub opened_at: String,
    /// The committer date (RFC 3339) of the tip commit on the matter's
    /// repository, read live from the deployment's GitHub organization.
    /// `None` when the matter has no repository there or the read failed.
    #[serde(default)]
    pub last_committed_at: Option<String>,
    /// A `closed` matter with no offboarding letter on file
    /// (`store::projects::matter_flags`), shown as a warning badge.
    #[serde(default)]
    pub missing_offboarding_letter: bool,
    /// Everyone accountable on each side, by name. Empty on the lawyer side is
    /// the unassigned matter the oversight lens exists to flag.
    pub lawyer_dris: Vec<String>,
    /// Each lawyer DRI's profile photo (`/app/people/{id}/avatar`), in `lawyer_dris` order; `None` shows initials.
    #[serde(default)]
    pub lawyer_dri_avatars: Vec<Option<String>>,
    pub client_dris: Vec<String>,
    /// `true` when the reader is one of this matter's lawyer DRIs, which is what
    /// entitles them to govern the lawyer side from this page. The server
    /// resolves it; the render never infers accountability from the tier.
    pub viewer_is_lawyer_dri: bool,
    /// The matter's six collaboration resources, already filtered to what this
    /// reader may see. The two Slack columns and the Notion pages are not
    /// carried loose on this view: a firm-only URL must not be serialised into
    /// a page whose reader may not see it, and one filtered list is the only
    /// place that decision is made.
    pub resources: crate::project_resources::ProjectResourcesView,
    /// This matter's client-trust position — the same client-safe numbers
    /// the client sees on their own page, for the lawyers on this matter.
    /// A Firm-wide view of the pooled account is a different surface and
    /// never renders here.
    #[serde(default)]
    pub trust: crate::portal_project_detail::TrustView,
    /// The matter's Work in Progress — unbilled billable time at snapshot
    /// rates plus unbilled confirmed costs, formatted server-side by
    /// `store::matter_financials`. Absent when the projection is zero (a fact
    /// the matter does not have is never shown as a zero) or when the
    /// deployment has no PostgreSQL configured.
    #[serde(default)]
    pub wip: Option<String>,
    /// The matter's Outstanding Balance — invoiced minus paid across the
    /// matter's ledger invoices, formatted server-side. Same absence
    /// rules as `wip`.
    #[serde(default)]
    pub outstanding: Option<String>,
    pub repository_url: Option<String>,
    pub participations: Vec<ParticipationRow>,
    #[serde(default)]
    pub testimonial: Option<AdminTestimonialView>,
    pub documents: Vec<LawyerDocRow>,
    /// Every matter folder a checkout's `documents/` holds, in Finder order,
    /// so the table lists each one even while it is empty.
    #[serde(default)]
    pub document_move_folders: Vec<String>,
    #[serde(default)]
    pub notations: Vec<ProjectNotationRow>,
    #[serde(default)]
    pub envelopes: Vec<EnvelopeRow>,
    /// The `?error=` flash a refused write redirects back with — a re-upload
    /// whose kind conflicts with its chain, a DRI change, or an admin's
    /// testimonial save.
    #[serde(default)]
    pub error: Option<String>,
    /// The section this render shows, resolved server-side from the request
    /// path (`/app/projects/{code}/{segment}`). URL state, never client state.
    #[serde(default)]
    pub active_tab: MatterTab,
    /// The upload form's Kind select, as `(value, label)` pairs — every
    /// `rules::kind::Kind::valid_for(Lane::Asset)` value, computed
    /// server-side so the wasm client never needs the `rules` crate.
    pub asset_kind_choices: Vec<(String, String)>,
    /// The upload form's help line, stating its file and byte limits.
    #[serde(default)]
    pub upload_help: String,
    pub csrf_token: String,
    #[serde(default)]
    pub deadline_view: DeadlineTabView,
    /// The court-date queue, loaded only for the court-date review view.
    #[serde(default)]
    pub court_dates: Vec<crate::court_date_review::CourtDateRow>,
    /// The matter timeline: docket entries and open deadlines, in date order.
    #[serde(default)]
    pub calendar_events: Vec<crate::project_calendar::CalendarEvent>,
    /// The Calendar tab's Project Calendar events, read on the server. `None`
    /// off that tab, or when the reader may not see this Project's calendar.
    #[serde(default)]
    pub scheduled_events: Option<crate::project_calendar::ScheduledEvents>,
    /// Every open deadline on this matter, soonest first, overdue marked.
    #[serde(default)]
    pub deadlines: Vec<crate::project_deadlines::DeadlineRow>,
    /// Completed and cancelled deadlines, collapsed in the Deadlines panel.
    #[serde(default)]
    pub past_deadlines: Vec<crate::project_deadlines::DeadlineRow>,
    /// The matter's firm-internal notes (the `note` channel), oldest first —
    /// rendered with the Communications log.
    #[serde(default)]
    pub notes: Vec<CommunicationRow>,
    /// Every logged email, text, and call on this matter, oldest first — the
    /// body of the Communications tab. The logging is verified working for
    /// emails without a call (LAW-230); this is that log's surface.
    #[serde(default)]
    pub correspondence: Vec<CommunicationRow>,
    /// One page of the Communications list: notes and correspondence together, newest first.
    #[serde(default)]
    pub communications: Vec<CommunicationRow>,
    /// The Communications list's `page[offset]`, snapped to the page shown.
    #[serde(default)]
    pub communications_offset: u64,
    /// Every note and piece of correspondence on the matter, for the list's page count.
    #[serde(default)]
    pub communications_total: u64,
    /// Unread Inbox conversations assigned to this matter — the summary
    /// grid's correspondence tile, deep-linking the existing per-project
    /// inbox. Firm-wide as the Inbox keeps its read-state (there is no
    /// per-participant read flag to derive a per-reader count from).
    #[serde(default)]
    pub unread_inbox: i64,
    /// The matter's tasks — assignable work with a state and an assignee,
    /// deliberately not the docket's deadlines. Empty when the deployment
    /// has no PostgreSQL configured (the task store is PostgreSQL-native).
    #[serde(default)]
    pub tasks: Vec<TaskRow>,
    pub pending_handoffs: Vec<crate::project_tasks::HandoffRow>,
    /// The Contacts tab: the matter's client and references, grouped by side, and the reasons its Add form offers.
    #[serde(default)]
    pub matter_contacts: crate::workspace_contacts::MatterContacts,
    /// The people a task on this matter can be assigned to, resolved
    /// server-side to `(person id, display name)` — the matter's
    /// participants, since the store refuses an assignee off the matter.
    #[serde(default)]
    pub task_assignees: Vec<AssigneeChoice>,
    /// A lawyer turned this matter's tasks off its Google Calendar (they show there by default).
    #[serde(default)]
    pub tasks_off_calendar: bool,
    /// The matter's stage — where it sits in the Firm's workflow. Not a
    /// lifecycle status (`project.status`) and not a court case's status
    /// (`case.status`); the copy keeps the three apart. Empty when the
    /// deployment has no PostgreSQL configured (the stage store is
    /// PostgreSQL-native).
    #[serde(default)]
    pub stage: MatterStageView,
    /// The Billing tab's captured time — the time-entry table (PostgreSQL-
    /// native; empty without a configured deployment, like the tasks above).
    #[serde(default)]
    pub billing_entries: Vec<TimeEntryRow>,
    #[serde(default)]
    pub billing_claims: Vec<crate::project_billing::PlanClaimRow>,
    /// The matter's Legal Plan, shown on every tab; `None` without a plan or for a viewer who may not read it.
    #[serde(default)]
    pub plan: Option<crate::plan_header::PlanHeader>,
    /// The Communications tab's dated history with that plan.
    #[serde(default)]
    pub plan_log: Vec<crate::plan_header::PlanLogRow>,
    #[serde(default)]
    pub billing_legal_plan: Option<crate::project_billing::LegalPlanView>,
    #[serde(default)]
    pub billing_annotations: Vec<crate::project_billing::AnnotationRow>,
    /// The Billing tab's resolved fee structure — the reader's hourly rate
    /// on this matter and the matter's agreed flat fee, server-formatted.
    #[serde(default)]
    pub billing_fees: crate::project_billing::FeeStructureView,
    /// Invoice rows from the matter ledger.
    #[serde(default)]
    pub billing_invoices: Vec<crate::project_billing::InvoiceRow>,
    /// The Billing tab's expense rows — the same `project_cost` rows the
    /// project-costs JSON API serves.
    #[serde(default)]
    pub billing_expenses: Vec<crate::project_billing::ExpenseRow>,
    /// The reader's open Timer, if any — shown in the header on every tab.
    /// One on another matter renders as a link to that matter's Billing tab,
    /// because the timer's write doors are matter-scoped.
    #[serde(default)]
    pub running_timer: Option<crate::project_billing::TimerView>,
    /// The Billing dashboard's new-entry drawer, set to this matter, for the signed-in attorney.
    #[serde(default)]
    pub billing_entry: Option<crate::billing_entry::EntryForm>,
    /// Billing's New expense drawer, set to this matter, for the signed-in attorney.
    #[serde(default)]
    pub billing_expense: Option<crate::billing_expenses::ExpenseForm>,
    /// The generate-invoice action's composed state — the preview of the
    /// exact composition the command would raise.
    #[serde(default)]
    pub invoice_generate: GenerateInvoiceView,
    /// Today as `yyyy-mm-dd` — pre-fills the log-time form's date.
    #[serde(default)]
    pub today: String,
    /// The write forms' success flash (`?flash=`) — rendered as a toast
    /// naming what happened (e.g. the invoice just raised).
    #[serde(default)]
    pub flash: Option<String>,
    /// `true` when the URL carries `?confirm=1` — the Billing tab shows the
    /// generate-invoice compose and its confirm step.
    #[serde(default)]
    pub confirm_generate: bool,
    pub role: ViewerRole,
    /// The deploy's brand mark for the navbar. `None` when the mounted brand
    /// configures none.
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The signed-in person, for the sidebar's foot.
    #[serde(default)]
    pub shell_person: Option<crate::redesign::ShellPerson>,
    /// The extra tabs this matter pins after the fixed nine, oldest first.
    #[serde(default)]
    pub pinned_tabs: Vec<String>,
    /// The Firm this matter belongs to, for the sidebar's firm switcher.
    #[serde(default)]
    pub firm_id: Option<uuid::Uuid>,
    /// The reader's open matters as `(code, name)`, for the Deadlines and Timeline tabs' matter switcher; empty on
    /// other tabs.
    #[serde(default)]
    pub switch_matters: Vec<(String, String)>,
}

/// Resolve a side's DRI names from the designated ids, alphabetical.
///
/// A designated person who is no longer on file drops out rather than blanking
/// the whole side: the other names are still the answer to "who is accountable".
#[cfg(feature = "server")]
async fn dri_names(
    application_store: &store::application_store::ApplicationStore,
    person_ids: &[uuid::Uuid],
) -> Result<(Vec<String>, Vec<Option<String>>), ServerFnError> {
    if person_ids.is_empty() {
        return Ok(Default::default());
    }
    let mut people: Vec<(String, Option<String>)> =
        store::persons::find_by_ids(application_store, person_ids)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|person| {
                let avatar = person
                    .profile_image_url
                    .as_ref()
                    .map(|_| format!("/app/people/{}/avatar", person.id));
                (person.name, avatar)
            })
            .collect();
    people.sort();
    Ok(people.into_iter().unzip())
}

/// Resolve the browser link and activity for the same Project source.
#[cfg(feature = "server")]
async fn project_source(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
) -> (Option<String>, Option<String>) {
    use cloud::forge::ForgeService;
    use cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;

    let Some(recorded) = project.repository_url.as_deref() else {
        return (None, None);
    };
    let forgejo_url = match (
        std::env::var(NAVIGATOR_FORGEJO_ROOT_URL_ENV),
        project.firm_id,
    ) {
        (Ok(root), Some(firm_id)) => store::firms::find_by_id(application_store, firm_id)
            .await
            .ok()
            .flatten()
            .and_then(|firm| forgejo_repository_url(recorded, &root, &firm.slug, &project.code)),
        _ => None,
    };
    if let Some(url) = forgejo_url {
        let kms = cloud::runtime_kms_from_env().await;
        let activity = match store::project_surfaces::forgejo_for_project(
            application_store,
            project.id,
            kms.as_ref(),
            |key| std::env::var(key).ok(),
        )
        .await
        {
            Ok(forge) => forge
                .head_commit_committed_at(&project.code)
                .await
                .ok()
                .flatten(),
            Err(_) => None,
        };
        return (Some(url), activity);
    }

    (None, None)
}

/// The folders a document can be moved to: every standard matter folder,
/// then each top folder the Project laid out for itself, by name.
#[cfg(feature = "server")]
fn document_move_folders(
    documents: &[crate::lawyer_project_documents::LawyerDocRow],
) -> Vec<String> {
    use store::document_pointers::{Folder, MatterFolder};
    let mut own: Vec<String> = documents
        .iter()
        .filter_map(|doc| doc.path.split_once('/').map(|(top, _)| top))
        .filter_map(|top| Folder::parse(top).ok())
        .filter(|folder| folder.standard().is_none())
        .map(|folder| folder.as_str().to_string())
        .collect();
    own.sort_unstable();
    own.dedup();
    MatterFolder::ALL
        .iter()
        .map(|folder| folder.as_str().to_string())
        .chain(own)
        .collect()
}

#[cfg(feature = "server")]
fn forgejo_repository_url(recorded: &str, root: &str, firm: &str, code: &str) -> Option<String> {
    let expected = format!("{}/{firm}/{code}", root.trim().trim_end_matches('/'));
    let normalized = recorded.trim_end_matches('/');
    (normalized == expected || normalized.strip_suffix(".git") == Some(expected.as_str()))
        .then_some(expected)
}

/// Fetch the lawyer-lens workbench for one matter. Refuses a non-lawyer caller and
/// a lawyer not on the matter with `404`; a query failure is a `500`.
#[server]
#[cfg_attr(feature = "server", allow(clippy::too_many_lines))]
pub async fn get_lawyer_project_detail() -> Result<LawyerDetailView, ServerFnError> {
    let axum::extract::Path(code) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Path<String>, _>()
            .await?;
    // The calendar's sort. Lenient like the workbench's — an unrecognised
    // column falls back to the leftmost rather than refusing the matter, which
    // is why this route carries no bad-sort pre-handler.
    let calendar_query = dioxus_fullstack_core::FullstackContext::extract::<
        axum::extract::Query<crate::project_calendar::CalendarQuery>,
        _,
    >()
    .await
    .map_or_else(
        |_| crate::project_calendar::CalendarQuery::default(),
        |axum::extract::Query(q)| q,
    );
    // The `?error=` flash a refused write's redirect carries, the write
    // forms' success flash, and the generate-invoice action's confirm step.
    let query =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<MatterQuery>, _>()
            .await
            .map_or_else(|_| MatterQuery::default(), |axum::extract::Query(q)| q);
    let error = query.error;
    let flash = query.flash;
    let confirm_generate = query.confirm.is_some();
    // The section is the request path's; the dispatcher already refused one
    // the workbench does not have (`matter_surface::serves`).
    let active_tab = crate::sections::page::request_tab()
        .await
        .unwrap_or_default();
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    // The navbar renders on the 404 body too, so the mark is resolved before the
    // first early return rather than only on the happy path.
    let logo = crate::app_chrome::app_logo_from_context().await;
    let tokens_href = crate::app_chrome::app_tokens_href_from_context().await;
    // A non-lawyer caller gets the handler's 404 — the workbench is hidden,
    // not merely refused.
    if !role.is_lawyer_tier() {
        return Ok(not_found(uuid::Uuid::nil(), role, logo, String::new()));
    }
    let csrf_token =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<CsrfToken>, _>()
            .await
            .map(|axum::Extension(token)| token.0)
            .unwrap_or_default();
    let person_id = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::portal_project_list::PersonId>,
        _,
    >()
    .await
    .ok()
    .and_then(|axum::Extension(pid)| pid.0)
    .and_then(|raw| raw.parse::<uuid::Uuid>().ok());

    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let storage = consume_context::<std::sync::Arc<dyn cloud::StorageService>>();
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .map_err(server_error)?
    else {
        return Ok(not_found(uuid::Uuid::nil(), role, logo, String::new()));
    };
    let id = project.id;

    // Anyone not on the matter gets a 404, not a peek — Owner and Admin
    // included. This goes through `store::access`, which is the layer that
    // requires the participation row of every tier; the raw
    // `store::projects` predicate still carries the privileged short-circuit
    // its own remaining callers depend on, and reaching for it here is what
    // silently handed the workbench to an unassigned Owner.
    let viewer = store::access::matter_viewer(&application_store, person_id, store_role, id)
        .await
        .map_err(server_error)?;
    let Some(viewer) = viewer else {
        return Ok(not_found(id, role, logo, csrf_token));
    };
    if active_tab == MatterTab::Fields && !viewer.is_firm_side() {
        return Ok(not_found(id, role, logo, csrf_token));
    }
    let entity = store::entities::find_by_id(&application_store, project.entity_id)
        .await
        .map_err(server_error)?;
    let entity_name = entity.map(|entity| entity.name);
    let brand_name = store::brands::find_by_key(&application_store, &project.brand)
        .await
        .map_err(server_error)?
        .map_or_else(|| project.brand.clone(), |brand| brand.name);
    let jurisdiction = match project.jurisdiction_id {
        Some(id) => {
            let lineage = store::jurisdictions::lineage(&application_store, id)
                .await
                .map_err(server_error)?;
            let department = store::matter_captions::for_project(&application_store, project.id)
                .await
                .map_err(server_error)?
                .map(|caption| caption.matter.department)
                .filter(|department| !department.is_empty());
            crate::jurisdiction_map::from_lineage(&lineage, department)
        }
        None => None,
    };
    // A matter with no state of its own may fall back to the Nevada IOLTA, so name the route's state.
    let trust_account = store::firm_secrets::stripe_trust_route(&application_store, &project)
        .await
        .ok()
        .flatten()
        .map(|route| format!("{} IOLTA", route.state));
    let (repository_url, last_committed_at) = project_source(&application_store, &project).await;
    let onboarding_status =
        store::projects::onboarding_status(&application_store, id, &project.code)
            .await
            .map_err(server_error)?;
    let onboarding_runs = crate::sections::engagement::onboarding_runs(&application_store, id)
        .await
        .map_err(server_error)?;
    let onboarding_files = store::assets::for_project(&application_store, id)
        .await
        .map_err(server_error)?;
    let onboarding_notation_ids: Vec<_> =
        onboarding_runs.iter().map(|run| run.notation_id).collect();
    let completed_signatures =
        store::signatures::completed_for_notations(&application_store, &onboarding_notation_ids)
            .await
            .map_err(|error| server_error(error.to_string()))?
            .into_iter()
            .filter_map(|signature| {
                let run = onboarding_runs
                    .iter()
                    .find(|run| run.notation_id == signature.notation_id)?;
                Some(crate::sections::engagement::ExecutedSignature {
                    notation_id: signature.notation_id,
                    title: run.title.clone(),
                    provider: signature.provider,
                    signed_at: signature.signed_at.unwrap_or_default(),
                })
            })
            .collect::<Vec<_>>();
    let onboarding_pg = store::postgres::PostgresDb::application()
        .await
        .map_err(server_error)?;
    let onboarding_evidence = store::onboarding::evidence(&onboarding_pg, id)
        .await
        .map_err(server_error)?;
    let onboarding_attestation = onboarding_evidence.verified_by.as_ref().map(|verified_by| {
        crate::sections::engagement::Attestation {
            verified_by: verified_by.clone(),
            method: onboarding_evidence.method.clone().unwrap_or_default(),
            client_signed_on: onboarding_evidence
                .client_signed_on
                .map_or_else(String::new, |date| date.to_string()),
            firm_signed_on: onboarding_evidence
                .firm_signed_on
                .map_or_else(String::new, |date| date.to_string()),
        }
    });
    let onboarding = crate::sections::engagement::onboarding_summary(
        &onboarding_runs,
        &onboarding_files,
        &completed_signatures,
        onboarding_status == store::projects::OnboardingStatus::Official,
        onboarding_attestation.as_ref(),
    );
    let (has_engagement, has_closing) =
        store::projects::matter_lifecycle_sets(&application_store, std::slice::from_ref(&project))
            .await
            .map_err(server_error)?;
    let (_, missing_offboarding_letter) = store::projects::matter_flags(
        has_engagement.contains(&id),
        &project.status,
        has_closing.contains(&id),
    );

    let pg = dashboard_postgres().await.map_err(server_error)?;
    let trust = if active_tab.is_financial() {
        let position = store::trust::position_for_project(&application_store, id)
            .await
            .map_err(server_error)?;
        let mut trust = crate::portal_project_detail::trust_view(
            &position,
            &store::iolta_withdrawals::for_project(&application_store, id)
                .await
                .map_err(server_error)?,
        );
        if let Some(pg) = &pg {
            trust.journal_activity = store::firm_journal::cleared_trust_activity(pg, id)
                .await
                .map_err(server_error)?
                .map(|activity| {
                    use crate::portal_project_detail::{format_usd, ClearedTrustView};
                    ClearedTrustView {
                        received: format_usd(activity.received_cents),
                        withdrawn: format_usd(activity.withdrawn_cents),
                        net: format_usd(activity.received_cents - activity.withdrawn_cents),
                    }
                });
        }
        trust
    } else {
        crate::portal_project_detail::TrustView::default()
    };

    // Per-matter financial projections — Work in Progress and Outstanding
    // Balance, read-only over the time-entry, project-cost, and invoice-mirror
    // stores. A deployment without PostgreSQL configured renders the
    // workbench without the two billing tiles rather than failing the whole
    // page; a read failure inside a configured deployment is a 500 like every
    // other read here. A zero projection is left out like any other fact the
    // matter does not have. The same handle feeds the task store below.
    let financials = match pg.as_ref().filter(|_| active_tab == MatterTab::Overview) {
        Some(pg) => Some(
            store::matter_financials::for_project(&application_store, pg, id)
                .await
                .map_err(server_error)?,
        ),
        None => None,
    };
    let (wip, outstanding) = financials.map_or((None, None), |financials| {
        let wip = (financials.wip_cents != 0)
            .then(|| crate::portal_project_detail::format_usd(financials.wip_cents));
        let outstanding = (financials.outstanding_cents != 0)
            .then(|| crate::portal_project_detail::format_usd(financials.outstanding_cents));
        (wip, outstanding)
    });

    // The Tasks tab's rows — assignable work, not the docket's deadlines. A
    // deployment without PostgreSQL renders the workbench without them, the
    // same absence rule as the financial projections; a read failure inside a
    // configured deployment is a 500.
    let tasks = match pg.as_ref() {
        Some(pg) => crate::project_tasks::read_rows(&application_store, pg, id).await?,
        None => Vec::new(),
    };
    let tasks_off_calendar = match pg.as_ref() {
        Some(pg) if active_tab == MatterTab::Tasks => store::task_calendar::opted_out(pg, id)
            .await
            .unwrap_or(false),
        _ => false,
    };

    let matter_contacts = if active_tab == MatterTab::Contacts && role.is_lawyer_tier() {
        crate::workspace_contacts::matter_tab_data(&application_store, id, &project.code).await?
    } else {
        crate::workspace_contacts::MatterContacts::default()
    };
    let pending_handoffs = if active_tab == MatterTab::Tasks {
        store::task_handoffs::for_project(pg.as_ref(), viewer, id, &project.code, true)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(crate::project_tasks::HandoffRow::from)
            .collect()
    } else {
        Vec::new()
    };

    // The stage surface's read — where the matter sits in the Firm's
    // workflow. Same absence rule as the task rows: a deployment without
    // PostgreSQL renders the workbench without a stage; a read failure
    // inside a configured deployment is a 500.
    let stage = match pg.as_ref().filter(|_| active_tab == MatterTab::Overview) {
        Some(pg) => crate::project_stages::read_stage(&application_store, pg, &project).await?,
        None => MatterStageView::default(),
    };

    // The Billing tab's reads — captured time, resolved fee structures,
    // mirrored invoices, expenses — plus the reader's open timer for the
    // header and the generate-invoice action's composed preview. Same
    // absence rule as the tasks and stage: a deployment without PostgreSQL
    // renders the workbench without them; a read failure inside a configured
    // deployment is a 500.
    let mut billing_rate_cents = None;
    let (billing_annotations, billing_entries, billing_fees, billing_invoices, billing_expenses) =
        match (active_tab, pg.as_ref()) {
            (tab, Some(pg)) if tab.is_financial() => {
                let reads = crate::project_billing::read_billing(
                    &application_store,
                    pg,
                    &project,
                    person_id,
                    viewer,
                    store_role,
                )
                .await?;
                billing_rate_cents = reads.rate_cents;
                (
                    reads.annotations,
                    reads.entry_rows,
                    reads.fees,
                    reads.invoice_rows,
                    reads.expense_rows,
                )
            }
            (MatterTab::Billing, None) => (
                Vec::new(),
                Vec::new(),
                crate::project_billing::FeeStructureView::default(),
                // Invoices mirror in Surreal, independent of PostgreSQL — the
                // workbench keeps showing them (and their payment state) even in
                // a deployment that has not configured the time and expense
                // store. Only the PostgreSQL-only reads degrade to empty.
                crate::project_billing::ledger_invoice_rows(
                    &application_store,
                    id,
                    project.firm_id,
                )
                .await?,
                Vec::new(),
            ),
            _ => Default::default(),
        };
    let (billing_legal_plan, billing_claims) =
        match pg.as_ref().filter(|_| active_tab.is_financial()) {
            Some(pg) => {
                crate::project_billing::read_claims(
                    &application_store,
                    pg,
                    &project,
                    viewer,
                    store_role,
                    person_id,
                )
                .await?
            }
            None => (None, Vec::new()),
        };
    let legal_plan = match pg.as_ref().filter(|_| project.legal_plan_id.is_some()) {
        Some(pg) => {
            match crate::plan_header::plan_firm(
                &application_store,
                &project,
                viewer,
                store_role,
                person_id,
            )
            .await?
            {
                Some(firm) => crate::plan_header::read(pg, firm, &project).await?,
                None => None,
            }
        }
        None => None,
    };
    let running_timer = match (pg.as_ref(), person_id) {
        (Some(pg), Some(person_id)) => {
            crate::project_billing::read_timer(&application_store, pg, person_id, id).await?
        }
        _ => None,
    };
    let invoice_generate = match pg.as_ref().filter(|_| active_tab.is_financial()) {
        Some(pg) => {
            crate::project_billing::read_generate(
                &application_store,
                pg,
                &project,
                query.through,
                &crate::project_billing::held_expenses(query.hold.as_deref()),
            )
            .await?
        }
        None => GenerateInvoiceView::default(),
    };
    let today = chrono::Utc::now().date_naive().to_string();
    // The Billing dashboard's new-entry drawer, set to this matter, for an attorney on a financial tab.
    let billing_entry = match (pg.as_ref(), person_id) {
        (Some(_), Some(person_id)) if active_tab.is_financial() => {
            let principal_of = crate::billing_entry::principal_firms(Some(person_id)).await;
            let name = store::persons::find_by_ids(&application_store, &[person_id])
                .await
                .map_err(server_error)?
                .into_iter()
                .next()
                .map_or_else(|| "You".to_string(), |person| person.name);
            Some(crate::billing_entry::EntryForm {
                csrf: csrf_token.clone(),
                name,
                day: chrono::Utc::now().date_naive(),
                row_ids: (0..12).map(|_| uuid::Uuid::now_v7()).collect(),
                matters: vec![crate::billing_entry::EntryMatter {
                    code: project.code.clone(),
                    name: project.name.clone(),
                    rate_cents: billing_rate_cents,
                    priceable: project
                        .firm_id
                        .is_some_and(|firm| principal_of.contains(&firm)),
                }],
                return_to: format!("/app/projects/{}/billing", project.code),
            })
        }
        _ => None,
    };
    // The receipts filed on the matter that no expense names yet: Billing lists them, and the Documents tab offers
    // "Record expense" on each.
    let pending_receipts = match pg.as_ref() {
        Some(pg) if active_tab.is_financial() || active_tab == MatterTab::Documents => {
            pending_receipts(&application_store, pg, id).await?
        }
        _ => Vec::new(),
    };
    // Billing's New expense drawer, beside it: the same attorney, the same matter.
    let billing_expense =
        billing_entry
            .as_ref()
            .map(|entry| crate::billing_expenses::ExpenseForm {
                csrf: entry.csrf.clone(),
                key: uuid::Uuid::now_v7(),
                day: entry.day,
                matters: entry.matters.clone(),
                return_to: entry.return_to.clone(),
                receipt: query
                    .receipt
                    .and_then(|id| pending_receipts.iter().find(|r| r.id == id).cloned()),
                pending: pending_receipts.clone(),
            });

    // The two DRIs — a read failure is a 500, never a silently-blank DRI on an
    // accountability surface.
    let participation_rows = store::projects::participations_for_project(&application_store, id)
        .await
        .map_err(server_error)?;
    // Who a task on this matter can name as assignee: the matter's own
    // participants, resolved to display names, alphabetical. The store
    // refuses an assignee off the matter, so the picker offers exactly the
    // set the command would honour.
    let task_assignees = {
        let person_ids: Vec<uuid::Uuid> =
            participation_rows.iter().map(|row| row.person_id).collect();
        let mut people = store::persons::find_by_ids(&application_store, &person_ids)
            .await
            .map_err(server_error)?;
        people.sort_by(|a, b| a.name.cmp(&b.name));
        people
            .into_iter()
            .map(|person| (person.id.to_string(), person.name))
            .collect()
    };
    let lawyer_dri_ids: Vec<uuid::Uuid> = participation_rows
        .iter()
        .filter(|row| row.is_lawyer_dri)
        .map(|row| row.person_id)
        .collect();
    let client_dri_ids: Vec<uuid::Uuid> = participation_rows
        .iter()
        .filter(|row| row.is_client_dri)
        .map(|row| row.person_id)
        .collect();
    // Whether *this* reader is accountable, resolved from the ledger rather
    // than from their tier: a lawyer who is not a DRI on this matter does not
    // govern its lawyer side.
    let viewer_is_lawyer_dri = person_id.is_some_and(|me| lawyer_dri_ids.contains(&me));
    let (lawyer_dris, lawyer_dri_avatars) = dri_names(&application_store, &lawyer_dri_ids).await?;
    let (client_dris, _) = dri_names(&application_store, &client_dri_ids).await?;
    let testimonial = if role.is_admin_tier() {
        match client_dri_ids.first().copied() {
            Some(client_id) => {
                store::testimonials::for_person_project(&application_store, client_id, id)
                    .await
                    .map_err(server_error)?
                    .map(|testimonial| AdminTestimonialView {
                        quote: testimonial.quote,
                        attribution: testimonial.attribution_label.unwrap_or_default(),
                        public_requested: testimonial.consented_at.is_some(),
                        published: testimonial.consented_at.is_some()
                            && testimonial.published_at.is_some(),
                    })
            }
            None => None,
        }
    } else {
        None
    };

    let service_lines = service_lines(&application_store, id)
        .await
        .map_err(server_error)?;
    let documents: Vec<crate::lawyer_project_documents::LawyerDocRow> =
        store::assets::grouped_for_project(&application_store, id)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|group| {
                let service = std::iter::once(group.current.id)
                    .chain(group.revisions.iter().map(|revision| revision.id))
                    .filter_map(|asset| service_lines.get(&asset))
                    .flatten()
                    .cloned()
                    .collect();
                let path = group.current.documents_path();
                LawyerDocRow {
                    record_expense: pending_receipts
                        .iter()
                        .any(|receipt| receipt.id == group.current.id),
                    date: crate::workspace_documents::asset_date(&group.current),
                    id: group.current.id.to_string(),
                    move_from: viewer
                        .is_firm_side()
                        .then(|| group.current.movable_folder())
                        .flatten()
                        .map(|f| f.as_str().to_owned()),
                    filename: group.current.filename.unwrap_or_default(),
                    path,
                    visibility: visibility_word(&group.current.visibility),
                    revisions: group
                        .revisions
                        .into_iter()
                        .map(|revision| LawyerDocRevision {
                            id: revision.id.to_string(),
                            filename: revision.filename.unwrap_or_default(),
                            visibility: visibility_word(&revision.visibility),
                            created_at: revision
                                .inserted_at
                                .format("%-d %b %y %H:%M UTC")
                                .to_string(),
                        })
                        .collect(),
                    service,
                }
            })
            .collect();
    let letters = if active_tab == MatterTab::Overview {
        overview_letters(
            &application_store,
            &project,
            pg.as_ref(),
            &onboarding_runs,
            &onboarding_files,
        )
        .await?
    } else {
        Vec::new()
    };
    let envelopes = match pg
        .as_ref()
        .filter(|_| active_tab == MatterTab::Documents && role.is_lawyer_tier())
    {
        Some(pg) => {
            let proofs = store::project_envelopes::service_proof::for_project(pg, id)
                .await
                .map_err(server_error)?
                .into_iter()
                .map(|proof| (proof.envelope_id, proof))
                .collect::<std::collections::HashMap<_, _>>();
            store::project_envelopes::for_project(pg, id)
                .await
                .map_err(server_error)?
                .into_iter()
                .map(|envelope| {
                    let proof = proofs.get(&envelope.envelope_id);
                    EnvelopeRow {
                        id: envelope.envelope_id.to_string(),
                        status: proof.map_or(envelope.status, |proof| proof.status.clone()),
                        next_action: proof.map(|proof| proof.next_action.to_owned()),
                        documents: envelope
                            .envelope_documents
                            .into_iter()
                            .map(|doc| doc.name)
                            .collect(),
                        signers: envelope
                            .signers
                            .into_iter()
                            .map(|s| format!("{} ({})", s.name, s.status))
                            .collect(),
                    }
                })
                .collect()
        }
        None => Vec::new(),
    };
    let notations = if active_tab == MatterTab::Documents {
        let shown: std::collections::HashSet<String> =
            store::notations::current_by_projects(&application_store, &[id])
                .await
                .map_err(server_error)?
                .into_iter()
                .map(|notation| notation.id.to_string())
                .collect();
        let mut rows = project_notation_board(&application_store, &storage, id)
            .await
            .map_err(server_error)?;
        rows.retain(|row| row.notation_id.as_ref().is_none_or(|id| shown.contains(id)));
        rows
    } else {
        Vec::new()
    };

    // The participation ledger: the rows, plus the linked people in one batched
    // query so the system tier is visible without conflating it with
    // participation.
    let people = store::persons::find_by_ids(
        &application_store,
        &participation_rows
            .iter()
            .map(|r| r.person_id)
            .collect::<Vec<_>>(),
    )
    .await
    .map_err(server_error)?;
    let participations = to_participation_rows(&participation_rows, &people);

    // The matter timeline: every docket entry joined with every open
    // deadline, in date order, through the calendar the page already carries.
    let stored_deadlines = store::project_deadlines::list(&application_store, id)
        .await
        .map_err(server_error)?;
    let docket = store::cases::docket_for_project(&application_store, id)
        .await
        .map_err(server_error)?;
    let docket = if active_tab == MatterTab::Calendar {
        store::cases::calendar_docket_entries(&docket)
            .filter(|e| e.is_appearance() && e.scheduled_on.is_some())
            .cloned()
            .collect()
    } else {
        docket
    };
    let zone = store::projects::calendar_timezone(&application_store, &project)
        .await
        .map_err(server_error)?;
    let clocks = store::deadline_clocks::DeadlineClocks::for_project(
        &application_store,
        &project,
        zone,
        &stored_deadlines,
    )
    .await
    .map_err(server_error)?;
    let mut calendar_events = crate::project_timeline::timeline_events(
        &docket,
        if matches!(active_tab, MatterTab::Timeline | MatterTab::Docket) {
            &[]
        } else {
            &stored_deadlines
        },
        &project.name,
        entity_name.as_deref().unwrap_or_default(),
        &clocks,
    );

    let deadline_groups = crate::project_deadlines::deadline_groups(
        &stored_deadlines,
        chrono::Utc::now(),
        false,
        Some(&clocks),
    );
    let scheduled_events = if active_tab == MatterTab::Calendar {
        match dioxus_fullstack_core::FullstackContext::extract::<
            axum::Extension<std::sync::Arc<crate::project_calendar::ScheduledEventsReader>>,
            _,
        >()
        .await
        {
            Ok(axum::Extension(reader)) => {
                (reader.read)(person_id, store_role, project.code.clone())
                    .await
                    .map(|read| {
                        crate::project_calendar::scheduled_events(read, |deadline| {
                            deadline
                                .and_then(|id| stored_deadlines.iter().find(|row| row.id == id))
                                .map_or(zone, |row| clocks.zone(row))
                        })
                    })
            }
            Err(_) => None,
        }
    } else {
        None
    };

    // The Communications tab reads the
    // firm-visible thread once; the projection splits notes from
    // correspondence so the render never matches channel discriminators.
    let (mut notes, mut correspondence) = if matches!(
        active_tab,
        MatterTab::Communications | MatterTab::Notes | MatterTab::Timeline
    ) {
        let thread = store::communications::for_project(&application_store, id)
            .await
            .map_err(server_error)?;
        let author_ids: Vec<uuid::Uuid> = thread
            .iter()
            .filter_map(|row| row.author_person_id)
            .collect();
        let authors: std::collections::HashMap<uuid::Uuid, String> =
            store::persons::find_by_ids(&application_store, &author_ids)
                .await
                .map_err(server_error)?
                .into_iter()
                .map(|person| (person.id, person.name))
                .collect();
        crate::lawyer_project_communications::communication_views(
            &thread,
            &onboarding_files,
            &authors,
        )
    } else {
        (Vec::new(), Vec::new())
    };

    if active_tab == MatterTab::Timeline {
        crate::project_timeline::matter_activity(
            &application_store,
            id,
            &mut calendar_events,
            &stored_deadlines,
            &onboarding_files,
            notes.iter().chain(&correspondence),
            zone,
        )
        .await
        .map_err(server_error)?;
    }
    let plan_log = match (pg.as_ref(), legal_plan.as_ref()) {
        (Some(pg), Some((_, plan))) if active_tab == MatterTab::Communications => {
            crate::plan_header::log(pg, plan, id, &correspondence).await?
        }
        _ => Vec::new(),
    };
    let (communications, communications_offset, communications_total) =
        if active_tab == MatterTab::Communications {
            let page = crate::lawyer_project_communications::feed_page(
                &notes,
                &correspondence,
                query.offset.unwrap_or(0),
            );
            // Only the page crosses to the browser.
            notes.clear();
            correspondence.clear();
            page
        } else {
            (Vec::new(), 0, 0)
        };
    // The summary grid's correspondence tile: unread Inbox conversations on
    // this matter, a read-only count over the Inbox's own read-state. The
    // reader's participation is already resolved by the `matter_viewer` seam
    // above.
    let unread_inbox = store::inbox::unread_count_for_project(&application_store, id)
        .await
        .map_err(server_error)?;

    let shell_person =
        crate::workspace_agenda::shell_person(&application_store, person_id, role).await?;
    let firm_id = project.firm_id;
    let switch_matters = if matches!(
        active_tab,
        MatterTab::Deadlines | MatterTab::Timeline | MatterTab::Docket | MatterTab::Documents
    ) {
        let mut matters: Vec<(String, String)> =
            store::access::active_participating_projects(&application_store, person_id, store_role)
                .await
                .map_err(server_error)?
                .into_iter()
                .map(|p| (p.code, p.name))
                .collect();
        matters.sort_by(|a, b| a.1.cmp(&b.1));
        matters
    } else {
        Vec::new()
    };
    let code_for_resources = project.code.clone();
    let page_tabs =
        crate::sections::page::stored_page_tabs(&application_store, id, &project.code, viewer)
            .await;
    let (verified_drive_root, verified_submissions) =
        crate::project_resources::verified_drive_links(&application_store, person_id, role, id)
            .await;
    let integrations = crate::project_resources::firm_integrations(project.firm_id).await;
    let deadline_view = DeadlineTabView::from_query(query.review.as_deref(), &calendar_query);
    let court_dates = crate::court_date_review::load_rows(
        &application_store,
        store_role,
        person_id,
        id,
        deadline_view == DeadlineTabView::CourtDateReview,
    )
    .await
    .map_err(server_error)?;

    let headers = dioxus_fullstack_core::FullstackContext::extract::<axum::http::HeaderMap, _>()
        .await
        .unwrap_or_default();
    let authority = headers
        .get(axum::http::header::HOST)
        .and_then(|host| host.to_str().ok());

    Ok(LawyerDetailView {
        client_portal_href: views::brand::project_origin_for_request(&project.brand, authority)
            .map(|origin| format!("{origin}{}", crate::client_preview::PORTAL_PATH)),
        matter_answers: if active_tab == MatterTab::Fields {
            let zone = store::projects::calendar_timezone(&application_store, &project)
                .await
                .map_err(server_error)?;
            crate::intake_review::answer_rows(
                store::answers::current_for_project(&application_store, id)
                    .await
                    .map_err(server_error)?,
                zone,
            )
        } else {
            Vec::new()
        },
        document_folder: query.folder,
        document_term: query.term.trim().to_string(),
        document_expand: query.expand.as_deref().map(|e| e == "1"),
        record_sort: crate::project_calendar::sort_field(
            calendar_query.sort.as_deref(),
            crate::project_calendar::MATTER_COLUMNS,
        ),
        record_dir: crate::project_calendar::sort_dir(calendar_query.dir.as_deref()),
        page_tabs,
        onboarding,
        id: project.id.to_string(),
        status: store::projects::execution_lifecycle_label(
            &project.code,
            &project.status,
            onboarding_status == store::projects::OnboardingStatus::Official,
        )
        .into(),
        code: project.code,
        name: project.name,
        description: project.description,
        brand: project.brand,
        brand_name,
        jurisdiction,
        trust_account,
        onboarding_jurisdiction: project.onboarding_jurisdiction,
        entity_name,
        opened_at: project.inserted_at,
        last_committed_at,
        missing_offboarding_letter,
        letters,
        lawyer_dris,
        lawyer_dri_avatars,
        client_dris,
        viewer_is_lawyer_dri,
        resources: crate::project_resources::ProjectResourcesView {
            resources: crate::project_resources::visible_resources(
                &crate::project_resources::ProjectResourceLinks {
                    client_submissions_folder_id: verified_submissions,
                    private_slack_channel_url: project.internal_slack_channel_url,
                    private_slack_channel_id: project.internal_slack_channel_id,
                    private_notion_page_url: project.private_notion_page_url,
                    drive_folder_id: verified_drive_root,
                    shared_slack_channel_url: project.external_slack_channel_url,
                    shared_notion_page_url: project.shared_notion_page_url,
                    calendar_id: project.calendar_id,
                    booking_url: project.booking_url,
                }
                .for_firm(integrations),
                role,
            ),
            can_configure: viewer.is_firm_side() && integrations.drive,
            project_code: code_for_resources,
        },
        trust,
        wip,
        outstanding,
        repository_url,
        participations,
        testimonial,
        document_move_folders: document_move_folders(&documents),
        documents,
        notations,
        envelopes,
        error,
        active_tab,
        asset_kind_choices: asset_kind_choices(),
        upload_help: upload_form_help(),
        csrf_token,
        deadline_view,
        court_dates,
        calendar_events,
        scheduled_events,
        deadlines: deadline_groups.open,
        past_deadlines: deadline_groups.past,
        notes,
        correspondence,
        communications,
        communications_offset,
        communications_total,
        unread_inbox,
        tasks,
        pending_handoffs,
        matter_contacts,
        task_assignees,
        tasks_off_calendar,
        stage,
        billing_entries,
        billing_claims,
        plan: legal_plan.map(|(header, _)| header),
        plan_log,
        billing_legal_plan,
        billing_annotations,
        billing_fees,
        billing_invoices,
        billing_expenses,
        running_timer,
        billing_entry,
        billing_expense,
        invoice_generate,
        today,
        flash,
        confirm_generate,
        role,
        logo,
        tokens_href,
        shell_person,
        pinned_tabs: crate::sections::page::stored_pins(id).await,
        firm_id,
        switch_matters,
    })
}

/// The optional workbench store: an absent deployment is distinct from a
/// configured store that failed to open.
#[cfg(feature = "server")]
async fn dashboard_postgres(
) -> Result<Option<store::postgres::PostgresDb>, store::postgres::PostgresError> {
    if std::env::var_os("NAVIGATOR_POSTGRES_HOST").is_none() {
        return Ok(None);
    }
    store::postgres::PostgresDb::from_env().await.map(Some)
}

/// The receipts filed on a matter, in Costs or filed as receipts, that no expense names yet, oldest first.
#[cfg(feature = "server")]
async fn pending_receipts(
    application_store: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    project_id: uuid::Uuid,
) -> Result<Vec<crate::billing_expenses::FiledReceipt>, ServerFnError> {
    let costed: std::collections::HashSet<uuid::Uuid> =
        store::project_costs::list_for_project(pg, project_id)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|cost| cost.receipt_document_id)
            .collect();
    let mut receipts: Vec<crate::billing_expenses::FiledReceipt> =
        store::assets::grouped_for_project(application_store, project_id)
            .await
            .map_err(server_error)?
            .into_iter()
            .map(|group| group.current)
            .filter(|doc| {
                (doc.kind.as_deref() == Some("receipt")
                    || store::project_costs::slug_in_costs(doc.slug.as_deref()))
                    && !costed.contains(&doc.id)
            })
            .map(|doc| {
                let (_, name) = crate::workspace_documents::split_path(&doc.documents_path());
                let (amount, payee, category, description) =
                    store::project_costs::saved_receipt_details(doc.metadata.as_ref())
                        .unwrap_or_default();
                crate::billing_expenses::FiledReceipt {
                    id: doc.id,
                    day: crate::billing_expenses::file_name_day(&name),
                    amount,
                    payee,
                    category,
                    description,
                    name,
                }
            })
            .collect();
    receipts.sort_by(|a, b| a.day.cmp(&b.day).then_with(|| a.name.cmp(&b.name)));
    Ok(receipts)
}

/// The Overview's letter cards. Each preview reads a fingerprinted, expiring link; the envelope block appears
/// only when the Firm signs through `DocuSign`.
#[cfg(feature = "server")]
async fn overview_letters(
    application_store: &store::application_store::ApplicationStore,
    project: &store::projects::Project,
    pg: Option<&store::postgres::PostgresDb>,
    runs: &[crate::sections::engagement::OnboardingRun],
    assets: &[store::assets::Asset],
) -> Result<Vec<crate::lifecycle_letters::LetterPreview>, ServerFnError> {
    let docusign = match project.firm_id {
        Some(firm) => {
            store::firm_esign::for_firm(firm)
                .await
                .map_err(server_error)?
                == store::signatures::SignatureProvider::DocuSign
        }
        None => true,
    };
    let mut run_envelopes = std::collections::HashMap::new();
    let mut envelopes = Vec::new();
    if docusign {
        for run in runs {
            if let Some(signature) =
                store::signatures::latest_for_notation(application_store, run.notation_id)
                    .await
                    .map_err(|error| server_error(error.to_string()))?
                    .filter(|s| {
                        s.provider == store::signatures::SignatureProvider::DocuSign.as_str()
                    })
            {
                run_envelopes.insert(run.notation_id, signature.provider_id);
            }
        }
        if let Some(pg) = pg {
            envelopes = store::project_envelopes::for_project(pg, project.id)
                .await
                .map_err(server_error)?;
        }
    }
    let signer = try_consume_context::<crate::document_link::DocumentLinkSigner>();
    let now = crate::document_link::now_unix();
    Ok(crate::lifecycle_letters::letters(
        &project.code,
        assets,
        runs,
        &crate::lifecycle_letters::SigningFacts {
            run_envelopes: &run_envelopes,
            envelopes: &envelopes,
        },
        docusign,
        project.status == "closed",
        |asset| {
            let id = asset.id.to_string();
            signer.as_ref().map(|signer| {
                signer.href(
                    &format!("/app/projects/{}/documents/{id}/download", project.code),
                    &project.code,
                    &id,
                    &asset.sha256_hex,
                    now,
                    "",
                )
            })
        },
    ))
}

/// Commit a `500` and wrap a query error — an unavailable workbench is a server
/// error, not a `200` with an error body.
#[cfg(feature = "server")]
pub(crate) fn server_error(e: impl std::fmt::Display) -> ServerFnError {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        None,
    );
    ServerFnError::new(e.to_string())
}

/// Commit the `404` the handler returned for a matter the caller cannot see
/// and return an empty (nameless) view.
#[cfg(feature = "server")]
fn not_found(
    id: uuid::Uuid,
    role: ViewerRole,
    logo: Option<crate::components::AppLogo>,
    csrf_token: String,
) -> LawyerDetailView {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::NOT_FOUND,
        None,
    );
    LawyerDetailView {
        id: id.to_string(),
        role,
        logo,
        csrf_token,
        ..LawyerDetailView::default()
    }
}

/// The lawyer matter-detail workbench, server-side rendered.
#[component]
pub fn LawyerProjectDetail() -> Element {
    let resource = use_server_future(get_lawyer_project_detail)?;

    let view = match &*resource.read() {
        Some(Ok(view)) if !view.name.is_empty() => view.clone(),
        Some(Ok(_)) => {
            return rsx! {
                main { id: "lawyer-project", p { "That project was not found." } }
            };
        }
        Some(Err(_)) => {
            return rsx! {
                main { id: "lawyer-project", p { "Failed to load this project." } }
            };
        }
        None => {
            return rsx! {
                main { id: "lawyer-project", p { "Loading…" } }
            };
        }
    };

    let is_admin = view.role.is_admin_tier();
    let csrf = view.csrf_token.clone();
    let current_page = view.active_tab.href(&view.code);
    // Who may govern each side, mirroring `store::participation::authorize` so
    // the page renders exactly the controls the command would honour. An empty
    // lawyer set is the bootstrap case: a lawyer already on this workbench may
    // name the first DRI, because there is no current holder to admit them.
    let may_govern_lawyer_side = may_govern_lawyer_dri(
        is_admin,
        view.viewer_is_lawyer_dri,
        view.lawyer_dris.is_empty() && view.role.is_lawyer_tier(),
    );
    let may_govern_client_side = view.role.is_lawyer_tier();
    let has_stage = view.stage.current.is_some()
        || !view.stage.definitions.is_empty()
        || !view.stage.history.is_empty();

    let alerts = view.deadlines.iter().filter(|d| d.overdue).count();
    rsx! {
        document::Title { "{view.name} · Navigator" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        crate::redesign::Shell {
            destinations: crate::app_chrome::app_destinations(view.role),
            active: "Projects",
            logo: view.logo.clone(),
            person: view.shell_person.clone(),
            firms: crate::redesign::ShellFirms { firms: Vec::new(), selected: view.firm_id, path: "/app/projects".into() },
            alerts,
            {crate::matter_redesign::matter_head(&view, &current_page)}
            div { id: "lawyer-project", class: "nav-theme lawyer-detail matter-body",
                // The reader's open Timer on this matter — on every tab, because time runs while you work. The
                // table row in PostgreSQL is the truth; the header just shows it.
                if let Some(timer) = view.running_timer.as_ref().filter(|t| t.on_this_matter) {
                    MatterTimer { code: view.code.clone(), csrf: csrf.clone(), timer: timer.clone() }
                }
                if let Some(flash) = view.flash.as_ref() {
                    Toast { message: flash.clone(), tone: ToastTone::Success }
                }
                // The editable sections render their errors beside the form.
                if !(view.active_tab == MatterTab::Tasks || view.active_tab.is_financial() || view.active_tab == MatterTab::Overview && has_stage) {
                    if let Some(error) = view.error.as_ref() {
                        p { class: "nav-form-error", role: "alert", "{error}" }
                    }
                }
            {
                match view.active_tab {
                    MatterTab::Overview => crate::matter_redesign::overview(&view, rsx! {
                        crate::lifecycle_letters::LifecycleLetters { letters: view.letters.clone() }
                        {overview_extras(&view, is_admin, has_stage)}
                    }),
                    MatterTab::Onboarding => rsx! {
                        section { class: "lawyer-detail__section project-onboarding",
                            h2 { "Onboarding" }
                            if !view.onboarding.proposed.is_empty() {
                                div { class: "project-onboarding__state project-onboarding__state--proposed",
                                    strong { "Proposed" }
                                    for item in view.onboarding.proposed.iter() { p { "{item}" } }
                                }
                            }
                            if !view.onboarding.executed.is_empty() {
                                div { class: "project-onboarding__state project-onboarding__state--executed",
                                    strong { "Onboarded" }
                                    for item in view.onboarding.executed.iter() { p { "{item}" } }
                                }
                            }
                            if view.onboarding.proposed.is_empty() && view.onboarding.executed.is_empty() {
                                p { "No onboarding Notation or executed onboarding document is recorded." }
                            }
                        }
                    },
                    MatterTab::Deadlines => rsx! {
                        if view.deadline_view == DeadlineTabView::CourtDateReview {
                            a { class: "nav-link", href: "{current_page}", "Back to Deadlines" }
                            crate::court_date_review::CourtDateReview {
                                project_id: view.id.clone(), project_code: view.code.clone(), csrf: csrf.clone(),
                                rows: view.court_dates.clone(),
                            }
                        } else {
                            if let DeadlineTabView::Timeline { sort, dir } = &view.deadline_view {
                                p { class: "nav-muted", "Timed appearances invite eligible Firm-side participants. All-day filing dates appear on the matter calendar without guest invitations." }
                                a { class: "nav-link", href: "{current_page}", "Back to Deadlines" }
                                crate::project_calendar::ProjectCalendar {
                                    section_class: "lawyer-detail__section project-calendar".to_string(),
                                    heading: "Calendar timeline".to_string(),
                                    empty_message: "No calendar events scheduled for this project.".to_string(),
                                    columns: crate::project_calendar::MATTER_COLUMNS.to_vec(),
                                    path: MatterTab::Deadlines.href(&view.code),
                                    query_prefix: String::new(),
                                    sort: sort.clone(),
                                    dir: dir.clone(),
                                    events: view.calendar_events.clone(),
                                }
                            } else {
                                {crate::matter_redesign::deadlines(&view)}
                            }
                        }
                    },
                    MatterTab::Tasks => rsx! {
                        p { class: "nav-muted", "Assign and track the work to do on this project." }
                        crate::project_tasks::PendingHandoffs { rows: view.pending_handoffs.clone() }
                        TasksTab {
                            code: view.code.clone(),
                            csrf: csrf.clone(),
                            tasks: view.tasks.clone(),
                            today: view.today.clone(),
                            assignees: view.task_assignees.clone(),
                            off_calendar: view.tasks_off_calendar,
                            error: view.error.clone(),
                        }
                    },
                    MatterTab::Communications => communications_tab(&view),
                    MatterTab::Notes => notes_tab(&view),
                    MatterTab::Timeline => rsx! { crate::matter_redesign::MatterTimeline { view: view.clone() } },
                    MatterTab::Calendar | MatterTab::Docket => rsx! {
                        if let Some(events) = view.scheduled_events.clone() {
                            crate::project_calendar::ScheduledEventsList {
                                events,
                                calendar_url: view.resources.resources.iter()
                                    .find(|resource| resource.kind == crate::project_resources::ResourceKind::ProjectCalendar)
                                    .map(|resource| resource.url.clone()),
                            }
                        }
                        crate::project_calendar::ProjectCalendar {
                            section_class: "lawyer-detail__section".to_string(),
                            heading: view.active_tab.label().to_string(),
                            empty_message: "No recorded events.".to_string(),
                            columns: crate::project_calendar::MATTER_COLUMNS.to_vec(),
                            path: current_page.clone(), query_prefix: String::new(),
                            sort: view.record_sort.clone(), dir: view.record_dir.clone(), events: view.calendar_events.clone()
                        }
                    },
                    MatterTab::Fields => rsx! {
                        h2 { "Answers" }
                        if view.matter_answers.is_empty() {
                            p { "No questionnaire answers recorded for this matter." }
                        } else {
                            {crate::intake_review::answer_table(&view.matter_answers, true, &[])}
                        }
                    },
                    MatterTab::Documents => rsx! {
                        section { class: "lawyer-detail__section project-documents",
                            {documents_table(&view)}
                            div { id: "document-upload" }
                            FormCard {
                                title: "Upload documents".to_string(),
                                action: "/app/projects/{view.code}/documents/upload",
                                submit_label: "Upload".to_string(),
                                disclosure: Some(view.documents.is_empty()),
                                multipart: true,
                                csrf_token: Some(csrf.clone()),
                                fields: vec![
                                    Field::file("Files", "file").id("document-upload-file").required().multiple()
                                        .help(view.upload_help.clone()),
                                    Field::select(
                                        "Kind",
                                        "kind",
                                        view.asset_kind_choices
                                            .iter()
                                            .map(|(value, label)| crate::components::Choice::new(value.clone(), label.clone()))
                                            .collect(),
                                        Some("unclassified".to_string()),
                                    )
                                    .required()
                                    .help(
                                        "Required. The stored enum is in parentheses. Applies to every file in this batch.",
                                    ),
                                    Field::text("Description", "description", "")
                                        .placeholder("Letter from Acme Bank dated 2026-05-23")
                                        .help("Optional. Applies to every file in this batch."),
                                    Field::select("Visibility", "visibility",
                                        vec![
                                            crate::components::Choice::new("internal", "Internal"),
                                            crate::components::Choice::new("client", "Shared with client"),
                                        ],
                                        Some("internal".to_string()))
                                        .help("Applies to every file in this batch. Internal work product — memos, drafts — stays internal."),
                                ],
                            }
                        }
                        ProjectNotationBoard { rows: view.notations.clone() }
                        if !view.envelopes.is_empty() {
                            section { class: "lawyer-detail__section",
                                h2 { "DocuSign envelopes" }
                                ul {
                                    for envelope in &view.envelopes {
                                        li { key: "{envelope.id}",
                                            code { "{envelope.id}" }
                                            " — {envelope.status}"
                                            if let Some(action) = &envelope.next_action {
                                                div { "{action}" }
                                            }
                                            for document in &envelope.documents {
                                                div { "{document}" }
                                            }
                                            for signer in &envelope.signers {
                                                div { "{signer}" }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    },
                    MatterTab::Billing | MatterTab::TimeExpenses | MatterTab::Transactions => rsx! {
                        BillingTab {
                            section: view.active_tab,
                            code: view.code.clone(),
                            csrf: csrf.clone(),
                            error: view.error.clone(),
                            confirming: view.confirm_generate,
                            timer: view.running_timer.clone(),
                            entries: view.billing_entries.clone(),
                            claims: view.billing_claims.clone(),
                            legal_plan: view.billing_legal_plan.clone(),
                            annotations: view.billing_annotations.clone(),
                            fees: view.billing_fees.clone(),
                            invoices: view.billing_invoices.clone(),
                            expenses: view.billing_expenses.clone(),
                            trust: view.trust.clone(),
                            generate: view.invoice_generate.clone(),
                            today: view.today.clone(),
                            entry: view.billing_entry.clone(),
                            expense: view.billing_expense.clone(),
                        }

                    },
                    MatterTab::Contacts => crate::workspace_contacts::matter_tab(
                        &view.code,
                        &csrf,
                        &view.matter_contacts,
                    ),
                    MatterTab::Participants => rsx! {
                        ParticipationTable {
                            code: view.code.clone(),
                            csrf: csrf.clone(),
                            participations: view.participations.clone(),
                            is_admin,
                            may_govern_lawyer_side,
                            may_govern_client_side,
                        }
                    },
                    // The dispatcher 404s a client's testimonial path first.
                    MatterTab::Testimonial => rsx! {},
                }
            }
            }
        }
    }
}

/// What Overview keeps below the redesign's cards: the stage history and its note form, the admin's testimonial
/// card, and how to close the matter.
fn overview_extras(view: &LawyerDetailView, is_admin: bool, has_stage: bool) -> Element {
    let csrf = view.csrf_token.clone();
    rsx! {
        if has_stage {
            details { class: "card matter-stage-detail", open: view.error.is_some(),
                summary { class: "card-head", h2 { "Case stage" } span { class: "sub", "History, and a move with a note" } }
                StageSection { code: view.code.clone(), csrf: csrf.clone(), stage: view.stage.clone(), error: view.error.clone() }
            }
        }
        {matter_fact_grid(view)}
        if is_admin && !view.client_dris.is_empty() {
            {admin_testimonial_card(&view.code, &csrf, view.testimonial.as_ref())}
        }
        // A matter always has at least one lawyer DRI; an empty set is a gap to fill.
        if matches!(view.status.as_str(), "active" | "pitch")
            && view.lawyer_dris.is_empty()
            && view.role.is_lawyer_tier()
        {
            section { class: "lawyer-detail__section project-close",
                p { class: "nav-form-error", role: "alert",
                    "This matter has no lead attorney. "
                    if is_admin {
                        a { class: "nav-link", href: "/app/projects/{view.code}/people/new", "Designate the accountable lawyer" }
                    } else {
                        "Use Make lead attorney on an attorney already on this matter"
                    }
                    "."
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
    async fn dashboard_postgres_distinguishes_absence_from_configured_failures() {
        use store::postgres::PostgresError;
        const CASE: &str = "NAV_DASHBOARD_POSTGRES_CASE";
        if let Ok(case) = std::env::var(CASE) {
            let result = super::dashboard_postgres().await;
            match case.as_str() {
                "absent" => assert!(matches!(result, Ok(None)), "{result:?}"),
                "incomplete" => assert!(
                    matches!(result, Err(PostgresError::Configuration)),
                    "{result:?}"
                ),
                "unreachable" => assert!(
                    matches!(result, Err(PostgresError::Connection)),
                    "{result:?}"
                ),
                _ => panic!("unknown isolated dashboard PostgreSQL case"),
            }
            return;
        }
        for case in ["absent", "incomplete", "unreachable"] {
            let mut command = std::process::Command::new(std::env::current_exe().unwrap());
            command.args([
                "--exact",
                "lawyer_project_detail::tests::dashboard_postgres_distinguishes_absence_from_configured_failures",
                "--nocapture",
            ]).env(CASE, case);
            for key in [
                "NAVIGATOR_POSTGRES_HOST",
                "NAVIGATOR_POSTGRES_PORT",
                "NAVIGATOR_POSTGRES_USER",
                "NAVIGATOR_POSTGRES_PASSWORD",
                "NAVIGATOR_POSTGRES_DATABASE",
                "NAVIGATOR_POSTGRES_SSLMODE",
                "NAVIGATOR_POSTGRES_ROOT_CERT",
            ] {
                command.env_remove(key);
            }
            if case != "absent" {
                command.env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1");
            }
            if case == "unreachable" {
                command
                    .env("NAVIGATOR_POSTGRES_PORT", "1")
                    .env("NAVIGATOR_POSTGRES_USER", "navigator")
                    .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
                    .env("NAVIGATOR_POSTGRES_DATABASE", "synthetic")
                    .env("NAVIGATOR_POSTGRES_SSLMODE", "disable");
            }
            let status = command.status().unwrap();
            assert!(status.success(), "dashboard PostgreSQL case {case} failed");
        }
    }

    #[cfg(feature = "server")]
    #[test]
    fn source_link_uses_the_browser_url_for_its_own_forgejo_binding() {
        let root = "https://forge.example.test";
        for repo in [
            "https://forge.example.test/example/sample-project",
            "https://forge.example.test/example/sample-project.git",
        ] {
            assert_eq!(
                forgejo_repository_url(repo, root, "example", "sample-project").as_deref(),
                Some("https://forge.example.test/example/sample-project")
            );
        }
        for repo in [
            "https://forge.example.test/other-firm/sample-project",
            "https://forge.example.test/example/another-sample-project",
            "https://forge.example.test.evil.test/example/sample-project",
            "https://github.com/example/sample-project",
        ] {
            assert!(forgejo_repository_url(repo, root, "example", "sample-project").is_none());
        }
    }

    #[test]
    fn fact_grid_skips_empty_matters() {
        let html = dioxus_ssr::render_element(matter_fact_grid(&LawyerDetailView::default()));
        assert!(!html.contains("lawyer-detail__summary"), "{html}");
        assert!(!html.contains("Open deadlines"), "{html}");
    }

    #[test]
    fn court_review_and_the_sorted_timeline_are_distinct_deadline_views() {
        let calendar = crate::project_calendar::CalendarQuery {
            sort: Some("date".into()),
            dir: Some("desc".into()),
        };
        assert_eq!(
            DeadlineTabView::from_query(Some("court-dates"), &calendar),
            DeadlineTabView::CourtDateReview
        );
        assert_eq!(
            DeadlineTabView::from_query(None, &calendar),
            DeadlineTabView::Timeline {
                sort: "date".into(),
                dir: "desc".into()
            }
        );
        assert_eq!(
            DeadlineTabView::from_query(
                Some("unrecognized"),
                &crate::project_calendar::CalendarQuery::default()
            ),
            DeadlineTabView::Details
        );
    }

    #[test]
    fn overview_accounts_for_docket_dates_and_assignable_work_separately() {
        let view = LawyerDetailView {
            code: "synthetic".into(),
            today: "2026-11-16".into(),
            tasks: vec![TaskRow {
                title: "Review the exhibit index".into(),
                state: "in_progress".into(),
                cutoff: None,
                due_on: Some("2026-11-15".into()),
                ..TaskRow::default()
            }],
            deadlines: vec![crate::project_deadlines::DeadlineRow {
                title: "Scheduled appearance".into(),
                due: "Monday, 14 Dec 26".into(),
                ..crate::project_deadlines::DeadlineRow::default()
            }],
            trust: crate::portal_project_detail::TrustView {
                journal_activity: None,
                any: true,
                held: "$5,000".to_string(),
                ..crate::portal_project_detail::TrustView::default()
            },
            ..Default::default()
        };

        let html = dioxus_ssr::render_element(matter_fact_grid(&view));
        assert!(html.contains("lawyer-detail__summary"), "{html}");
        let (docket, work) = html.split_once("Open tasks").expect("open Tasks card");
        for text in [
            "Open deadlines",
            "Monday, 14 Dec 26",
            "Scheduled appearance",
        ] {
            assert!(docket.contains(text), "{html}");
        }
        assert!(!docket.contains("overdue"), "{html}");
        assert!(work.contains("1 overdue"), "{html}");
        assert!(
            !html.contains(r#"href="/app/projects/synthetic/tasks""#),
            "{html}"
        );
        assert!(html.contains("<div>Earliest due "), "{html}");
        assert!(html.contains("Review the exhibit index"), "{html}");
        assert!(html.contains(r#"datetime="2026-11-15""#), "{html}");
        assert!(!html.contains("$5,000"), "{html}");
    }

    #[test]
    fn fact_grid_renders_the_financial_projections() {
        let view = LawyerDetailView {
            wip: Some("$4,210".to_string()),
            outstanding: Some("$1,850".to_string()),
            ..Default::default()
        };

        let html = dioxus_ssr::render_element(matter_fact_grid(&view));
        assert!(html.contains("lawyer-detail__summary"), "{html}");
        assert!(html.contains("Work in progress"), "{html}");
        assert!(html.contains("$4,210"), "{html}");
        assert!(html.contains("Outstanding balance"), "{html}");
        assert!(html.contains("$1,850"), "{html}");
    }

    #[test]
    fn fact_grid_renders_the_unread_correspondence_count_deep_linked() {
        let view = LawyerDetailView {
            code: "acme".to_string(),
            unread_inbox: 2,
            ..Default::default()
        };

        let html = dioxus_ssr::render_element(matter_fact_grid(&view));
        assert!(html.contains("lawyer-detail__summary"), "{html}");
        assert!(html.contains("Unread correspondence"), "{html}");
        // The tile deep-links the matter's own inbox — the existing
        // per-project surface, not a re-built one.
        assert!(
            html.contains(r#"href="/app/projects/acme/inbox""#),
            "{html}"
        );
        assert!(html.contains(">2<"), "{html}");
    }

    #[test]
    fn a_zero_unread_count_leaves_no_correspondence_tile() {
        // Zero unread is a fact the matter does not have — no tile, like
        // every other absent fact in the grid.
        let view = LawyerDetailView {
            code: "acme".to_string(),
            unread_inbox: 0,
            ..Default::default()
        };

        let html = dioxus_ssr::render_element(matter_fact_grid(&view));
        assert!(!html.contains("Unread correspondence"), "{html}");
        assert!(!html.contains("/app/projects/acme/inbox"), "{html}");
    }

    #[test]
    fn a_zero_or_absent_projection_leaves_no_tile() {
        // Absent projections render nothing — the default view, like a
        // deployment without PostgreSQL configured.
        let html = dioxus_ssr::render_element(matter_fact_grid(&LawyerDetailView::default()));
        assert!(!html.contains("Work in progress"), "{html}");
        assert!(!html.contains("Outstanding balance"), "{html}");
    }
}
