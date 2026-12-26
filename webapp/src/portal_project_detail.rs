//! The matter page (`/portal/projects/{code}`) as a Dioxus
//! component (#641 Phase 3, projects cluster) — the single-matter client view.
//!
//! The successor to the `portal::projects::detail` render. Every caller
//! sees the matter through the client lens: a lawyer/admin user who also holds
//! client-side matters gets the same view a client does, and a caller without
//! client-side scope gets `404` (never `403` — the matter does not exist from
//! their perspective). The page gathers, server-side of the render:
//!
//! - the matter name and status;
//! - client-visible invoices from the matter ledger;
//! - the matter's notations (retainer, etc.) with a download link per PDF that
//!   exists in the object store (`store::notations` keys, probed through the
//!   injected storage handle) — except the signed copy, which additionally
//!   requires a completed `store::signatures` record, so an object at that
//!   key never reads as executed on its own;
//! - the client-readable review drafts;
//! - the matter's documents.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{Choice, Field, FormCard, Heading};
use crate::people::ViewerRole;
#[cfg(feature = "server")]
use crate::portal_project_list::PersonId;
use crate::sections::page::MatterTab;

/// The pending client-intake notation resolved by the portal request layer.
/// The resolver lives in `portal`, which owns the workflow dependency; this
/// wasm-safe extension carries only the link target into the Dioxus server fn.
#[derive(Clone, Default)]
pub struct PendingClientIntake(pub Option<String>);

/// One of the matter's invoices the lawyer made client-visible, from the
/// Matter Invoice ledger. Issuer ids are deliberately not carried — only
/// client-facing fields.
#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct InvoiceView {
    /// The invoice-level reference (`Matter <project_id>`).
    pub reference: String,
    /// Formatted total, e.g. `$3,333.00`.
    pub amount: String,
    /// What is paid and what remains, e.g. `$400.00 paid · $711.00 remaining`; empty unless partly paid.
    #[serde(default)]
    pub balance: String,
    /// `Due`, `Paid`, `Void`, or `Unpaid`.
    pub status: String,
    /// The date the invoice was issued, `YYYY-MM-DD`.
    pub issued_on: String,
    #[serde(default)]
    pub pdf: InvoicePdfView,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum InvoicePdfView {
    #[default]
    Hidden,
    Unavailable,
    Ready {
        number: String,
        href: String,
    },
}

#[cfg(feature = "server")]
type ResolveInvoiceNumber = dyn Fn(store::matter_invoices::MatterInvoice) -> futures::future::BoxFuture<'static, Option<String>>
    + Send
    + Sync;

/// The portal's PDF resolver is supplied only on mounted matter pages.
#[cfg(feature = "server")]
#[derive(Clone)]
pub struct InvoicePdfLookup(pub std::sync::Arc<ResolveInvoiceNumber>);

#[cfg(feature = "server")]
pub(crate) async fn invoice_views(
    application_store: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    code: &str,
    client_lens: bool,
    show_pdfs: bool,
) -> Result<Vec<InvoiceView>, store::matter_invoices::MatterInvoiceError> {
    use futures::{stream, StreamExt, TryStreamExt};
    use store::matter_invoices::Status;

    let invoices = store::matter_invoices::for_projects(application_store, &[project_id]).await?;
    let viewer =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
            .await
            .map(|axum::Extension(role)| role);
    let path_prefix = if viewer.map_or(client_lens, |role| role == ViewerRole::Client) {
        "/portal"
    } else {
        "/app"
    };
    let lookup = if show_pdfs {
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<InvoicePdfLookup>, _>()
            .await
            .ok()
            .map(|axum::Extension(lookup)| lookup)
    } else {
        None
    };
    let visible = invoices.into_iter().filter(|invoice| {
        if client_lens {
            invoice.visible_to_client()
        } else {
            invoice.status != Status::Pending
        }
    });
    stream::iter(visible)
        .map(|invoice| {
            let lookup = lookup.as_ref();
            async move {
                let (paid, processing) = (invoice.amount_paid_cents, invoice.processing_cents());
                let remaining = invoice.balance_due_cents() - processing;
                let status = match invoice.status {
                    // A bank debit covers the balance and has yet to clear: nothing is left to pay.
                    Status::Sent if processing > 0 && remaining == 0 => "Processing",
                    Status::Sent => "Due",
                    Status::Paid => "Paid",
                    Status::Void => "Void",
                    Status::Uncollectible => "Unpaid",
                    // A chargeback holds the invoice while Stripe adjudicates it.
                    Status::Disputed => "In dispute",
                    Status::Pending | Status::Draft => "Draft",
                };
                let id = invoice.id;
                let money = |cents: i64| {
                    crate::firm_expenses::format_expense(i128::from(cents), &invoice.currency)
                };
                let open = processing > 0 || remaining > 0;
                // The paid and remaining amounts would both give away a payment the client is not shown.
                let shared = paid == 0 || !client_lens || payments_shared(id).await?;
                let mut parts = Vec::new();
                if open && paid > 0 && shared {
                    parts.push(format!("{} paid", money(paid)));
                }
                if processing > 0 {
                    parts.push(format!("{} processing", money(processing)));
                }
                if remaining > 0 && shared && !parts.is_empty() {
                    parts.push(format!("{} remaining", money(remaining)));
                }
                let balance = parts.join(" · ");
                let mut view = InvoiceView {
                    reference: invoice.reference.clone(),
                    amount: money(invoice.amount_cents),
                    balance,
                    status: status.to_owned(),
                    issued_on: invoice
                        .issued_on
                        .map_or_else(String::new, |date| date.to_string()),
                    pdf: if show_pdfs {
                        InvoicePdfView::Unavailable
                    } else {
                        InvoicePdfView::Hidden
                    },
                };
                if let Some(lookup) = lookup {
                    if let Some(number) = (lookup.0)(invoice).await {
                        view.pdf = InvoicePdfView::Ready {
                            number,
                            href: format!(
                                "{path_prefix}/projects/{code}/billing/invoices/{id}/pdf"
                            ),
                        };
                    }
                }
                Ok(view)
            }
        })
        .buffered(8)
        .try_collect()
        .await
}

/// Whether the client may see every payment on an invoice, so a total discloses nothing the lawyer kept internal.
#[cfg(feature = "server")]
async fn payments_shared(
    invoice: uuid::Uuid,
) -> Result<bool, store::matter_invoices::MatterInvoiceError> {
    let payments = store::matter_invoices::payments(invoice).await?;
    Ok(payments.iter().all(|payment| payment.client_visible))
}

/// What the matter holds in the firm's client trust account, and how it got
/// there — this matter's own funds only.
///
/// IOLTA is a pooled bank account: the firm's Nevada account holds many
/// clients' money at once. A client is shown their own position and nothing
/// else — never the pooled balance, never another matter's cents. The numbers
/// are folded from the stored trust movements in `store::trust`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct TrustView {
    /// Total this matter has paid into trust, e.g. `"$5,000.00"`.
    pub deposited: String,
    /// Still held for this matter — money paid in advance and not yet
    /// earned, which is what would be refunded if the matter closed today.
    pub held: String,
    /// Earned by the firm and drawn out of trust against this matter's
    /// invoices.
    pub drawn: String,
    /// Returned to the client.
    pub refunded: String,
    /// `true` when this matter has any trust posting at all — the section is
    /// not rendered otherwise, so a matter that never held client funds says
    /// nothing rather than showing four zeroes.
    pub any: bool,
    /// How this matter's funds left trust, newest first. Only this matter's
    /// lines: the pooled transfer they were part of is a firm-side number.
    #[serde(default)]
    pub allocations: Vec<TrustAllocationView>,
    #[serde(default)]
    pub journal_activity: Option<ClearedTrustView>,
}

/// Cleared activity in the Firm journal shown in the matter’s lawyer view.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ClearedTrustView {
    pub received: String,
    pub withdrawn: String,
    pub net: String,
}

/// One line of a pooled withdrawal that belonged to **this** matter: how
/// much of the firm's transfer out of trust settled which of this matter's
/// invoices.
///
/// The bank made one transfer covering several matters. What is rendered
/// here is only the part funded by this client's money — never the pooled
/// total, never another matter's share, and never the external IDs behind
/// either.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct TrustAllocationView {
    /// The invoice this settled, by its human reference.
    pub invoice_reference: String,
    /// This matter's share, e.g. `"$600.00"`.
    pub amount: String,
    /// The date the money left trust, `YYYY-MM-DD`.
    pub occurred_on: String,
}

/// Render one matter's [`store::trust::Position`] as the client-safe view
/// both the client page and the lawyer matter page show. One constructor, so
/// the two surfaces cannot drift into showing different numbers for the same
/// matter.
#[cfg(feature = "server")]
#[must_use]
pub fn trust_view(
    position: &store::trust::Position,
    allocations: &[store::iolta_withdrawals::IoltaAllocation],
) -> TrustView {
    TrustView {
        journal_activity: None,
        deposited: format_usd(position.deposited_cents),
        held: format_usd(position.held_cents()),
        drawn: format_usd(position.earned_cents),
        refunded: format_usd(position.refunded_cents),
        any: position.deposited_cents != 0
            || position.earned_cents != 0
            || position.refunded_cents != 0,
        allocations: allocations
            .iter()
            .map(|line| TrustAllocationView {
                invoice_reference: line.invoice_reference.clone(),
                amount: format_usd(line.amount_cents),
                occurred_on: line.occurred_at.format("%Y-%m-%d").to_string(),
            })
            .collect(),
    }
}

/// Where a notation sits in the matter's life, from its template's declared
/// kind: the [Onboarding](../../docs/glossary/onboarding.md) letter that opens
/// it, the [Offboarding](../../docs/glossary/offboarding.md) letter that
/// closes it, or any other agreement in between.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgreementPhase {
    Onboarding,
    #[default]
    Other,
    Offboarding,
}

/// One of the matter's notations (e.g. the retainer), in plain words, with the
/// download links keyed off which of its three PDFs exist in storage.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)] // One independent readiness flag per document/action.
pub struct NotationRow {
    pub id: String,
    pub title: String,
    /// Client-friendly status, e.g. "Signed" / "Awaiting your signature".
    pub status: String,
    #[serde(default)]
    pub phase: AgreementPhase,
    /// The client-facing explanation of what happens next.
    pub whats_next: String,
    pub rendered_ready: bool,
    /// Whether the signed PDF can be downloaded: a completed signature
    /// record — provider id and `signed_at` — backs this notation, and its
    /// signed copy is filed in storage. The evidence alone drives the
    /// "Signed" status (see [`notation_status_label`]); an object at the
    /// storage key alone never reads as executed.
    pub signed_copy_ready: bool,
    pub certificate_ready: bool,
    /// True only for a live envelope (signature
    /// [`store::signatures::SignatureState::Requested`]) whose bound signer
    /// (`notation.person_id`) is the current session's person — never for a
    /// declined, voided, expired, or already-completed envelope, and never
    /// for a notation addressed to a different participant on the same
    /// matter.
    ///
    /// Also false for `emailed` delivery, whose recipient carries no
    /// `clientUserId`: the sign route has no embedded session to mint for
    /// one and answers `409`, so the action would lead nowhere.
    pub signable: bool,
    /// Where the client reaches the firm when the status tells them to:
    /// a `mailto:` for the brand's firm address on a declined, voided, or
    /// expired envelope, `None` otherwise.
    #[serde(default)]
    pub contact_href: Option<String>,
}

/// One document the firm shared with the client.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SharedDocument {
    /// The asset id the download route resolves, under the client lens.
    pub id: String,
    /// The path below `documents/` (`Work Product/memo.pdf`).
    pub path: String,
}

#[cfg(test)]
impl From<&str> for SharedDocument {
    fn from(path: &str) -> Self {
        Self {
            id: "00000000-0000-0000-0000-0000000000aa".to_string(),
            path: path.to_string(),
        }
    }
}

/// One attorney-advanced draft the client may read and comment on.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct ReviewDocRow {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub status: String,
}

/// The client DRI's editable testimonial, without internal record ids or
/// publication timestamps.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ClientTestimonialView {
    pub quote: String,
    pub attribution: String,
    /// A public request is represented by client consent; publication remains
    /// a separate lawyer/admin decision and is never client-controlled.
    pub public_requested: bool,
}

/// Consent copy aligned with the public homepage: the quote plus the chosen
/// attribution, and nothing inferred from the stored Person record.
const TESTIMONIAL_CONSENT: &str = "You can keep this testimonial private or request that the firm consider it for the public homepage. If the firm publishes it, the homepage shows the quote and the attribution you enter here. It does not show your stored name, title, or profile image. Leave attribution blank to publish the quote without a name. Public use requires your consent and the firm's approval.";

/// The rendered matter-detail view — every field wasm-safe (plain scalars; no
/// `store`/`SeaORM`/`cloud` type crosses to the client build).
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProjectDetailView {
    #[serde(default)]
    pub document_folder: String,
    /// The matter's lawyer DRIs, by name, for the portal's header ("your lawyer is …").
    #[serde(default)]
    pub lawyers: Vec<String>,
    /// The matter's page strip from its synced `pages:`, client lens.
    pub page_tabs: Vec<crate::sections::page::PageTab>,
    pub id: String,
    /// The Project code, which keys both the matter page and Portal.
    pub code: String,
    pub name: String,
    /// Every invoice mirrored for this matter, newest first — a matter may
    /// carry more than one over time (ENG-588). Empty until an invoice is recorded.
    pub invoices: Vec<InvoiceView>,
    #[serde(default)]
    pub project_costs: crate::sections::ProjectCostsView,
    /// This matter's client-trust position. Never another matter's, and
    /// never the pooled account's own balance.
    #[serde(default)]
    pub trust: TrustView,
    pub notations: Vec<NotationRow>,
    /// Each shared document, one row per document.
    pub documents: Vec<SharedDocument>,
    #[serde(default)]
    pub meeting_summaries: Vec<String>,
    pub review_docs: Vec<ReviewDocRow>,
    /// The matter's collaboration resources, filtered to a client's audience:
    /// the shared Slack channel, the shared Notion page, and the portal. The
    /// firm's three private resources are never built for this view, so no
    /// firm-only URL reaches a client's markup or hydration payload.
    #[serde(default)]
    pub resources: crate::project_resources::ProjectResourcesView,
    /// The open deadlines the firm chose to warn the client about: only rows
    /// with a client lead time. Internal dates never reach this view.
    #[serde(default)]
    pub deadlines: Vec<crate::project_deadlines::DeadlineRow>,
    /// Historical rows that still carry an explicit client lead time.
    #[serde(default)]
    pub past_deadlines: Vec<crate::project_deadlines::DeadlineRow>,
    pub csrf_token: String,
    pub role: ViewerRole,
    /// The client lens a firm-side reader asked to preview.
    #[serde(default)]
    pub preview: Option<crate::client_preview::ClientPreview>,
    /// Whether the preview opened at the Brand portal landing.
    #[serde(default)]
    pub portal_landing: bool,
    /// The Project Brand’s mark for the navbar. `None` when the Brand
    /// configures none.
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    /// The practice whose public storefront opened this Project. The client
    /// matter view alone wears this mark rather than the deployment's mark.
    #[serde(default)]
    pub brand_name: String,
    /// The resolved brand's tokens stylesheet href, so the page wears
    /// its own palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The one client-facing intake continuation for this matter, when the
    /// current client-facing workflow still needs an answer.
    #[serde(default)]
    pub pending_intake: Option<String>,
    /// The current client's testimonial, visible and editable only to the
    /// project's client DRI.
    #[serde(default)]
    pub testimonial: Option<ClientTestimonialView>,
    #[serde(default)]
    pub can_edit_testimonial: bool,
    /// The section the request path addresses: Overview, or Testimonial at
    /// `/portal/projects/{code}/testimonial` for the client DRI.
    #[serde(default)]
    pub selected_tab: MatterTab,
    /// The `?error=` flash a refused testimonial save redirects back with.
    #[serde(default)]
    pub error: Option<String>,
    /// The client Timeline, read only when that tab is selected.
    #[serde(default)]
    pub timeline: Vec<crate::client_timeline::ClientTimelineRow>,
    /// The viewer's own confirmed answers, read only on the Answers tab.
    #[serde(default)]
    pub answers: Vec<crate::intake_review::NotationAnswerRow>,
}

/// A signer refused the envelope.
#[cfg(feature = "server")]
const DECLINED_LABEL: &str = "Signing was declined. Contact the firm to continue.";
/// The firm cancelled the signature request.
#[cfg(feature = "server")]
const VOIDED_LABEL: &str =
    "The firm cancelled this signature request. Contact the firm to continue.";
/// The request lapsed before every signer finished; the firm can reissue it.
#[cfg(feature = "server")]
const EXPIRED_LABEL: &str =
    "This signature request expired. Contact the firm to have it sent again.";
/// The client has signed; the firm has not countersigned yet.
#[cfg(feature = "server")]
const COUNTERSIGNATURE_LABEL: &str = "You have signed. Awaiting the firm's countersignature.";

/// Client-friendly status for a notation, derived from its workflow state,
/// its signature evidence, and which PDFs have materialized — never the raw
/// docket state. Mirrors the `notation_status_label`.
///
/// `signed_ready` here is signature evidence
/// ([`store::signatures::completed_for_notation`]), not object presence — a
/// declined or voided envelope, or one still outstanding, both leave it
/// `false`, so neither renders "Signed". `signature_state` is what tells
/// those two apart: a live envelope reads
/// [`store::signatures::SignatureState::Requested`], while a dead one reads
/// `Declined`, `Voided`, or `Expired` — none of those may read as "Ready for
/// signature" or "Awaiting your signature", both of which offer a signing
/// action that no longer exists (ENG-558/ENG-560).
///
/// `awaiting_countersignature` is true while the envelope is still live but
/// the client's own recipient step is recorded as complete
/// ([`store::signatures::Signature::completed_signer_roles`], written by
/// `esignature_webhook` on `recipient-completed`): the client has signed
/// and the firm has not yet countersigned.
#[cfg(feature = "server")]
fn notation_status_label(
    state: &str,
    signature_state: Option<store::signatures::SignatureState>,
    signed_ready: bool,
    rendered_ready: bool,
    awaiting_countersignature: bool,
) -> &'static str {
    use store::signatures::SignatureState;
    if signed_ready {
        "Signed"
    } else if signature_state == Some(SignatureState::Declined) {
        DECLINED_LABEL
    } else if signature_state == Some(SignatureState::Voided) {
        VOIDED_LABEL
    } else if signature_state == Some(SignatureState::Expired) {
        EXPIRED_LABEL
    } else if awaiting_countersignature {
        COUNTERSIGNATURE_LABEL
    } else if state == "END" {
        "Closed"
    } else if state.starts_with("sent_for_signature") {
        "Awaiting your signature"
    } else if rendered_ready {
        "Ready for signature"
    } else {
        workflows::client_phrase_for(state).where_this_is
    }
}

/// Format integer cents as a US dollar amount with thousands separators, e.g.
/// `333_300` → `"$3,333.00"`. Mirrors the `format_usd`; money never flows
/// through a float.
pub(crate) fn format_usd(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    let digits = (abs / 100).to_string();
    let mut grouped = String::new();
    for (i, ch) in digits.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    let grouped: String = grouped.chars().rev().collect();
    format!("${sign}{grouped}.{:02}", abs % 100)
}

/// Fetch one matter's client-lens detail for the current request. Refuses a
/// caller without client-side scope with a `404` (the matter does not exist for
/// them), then gathers the invoice, notations (with per-PDF storage probes),
/// review drafts, and documents.
#[server]
pub async fn get_project_detail() -> Result<ProjectDetailView, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(project_detail_data())).await
}

#[cfg(feature = "server")]
#[allow(clippy::too_many_lines)]
async fn project_detail_data() -> Result<ProjectDetailView, ServerFnError> {
    use std::sync::Arc;

    let uri = dioxus_fullstack_core::FullstackContext::extract::<axum::http::Uri, _>().await?;
    let code = crate::client_preview::request_matter_code(&uri)
        .await
        .ok_or_else(|| ServerFnError::new("Missing Project code"))?;
    let PersonId(person_id) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<PersonId>, _>()
            .await
            .map(|axum::Extension(id)| id)
            .unwrap_or_default();
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    // The navbar renders on the 404 body too, so the mark is resolved before the
    // first early return rather than only on the happy path.
    let logo = crate::app_chrome::app_logo_from_context().await;
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();
    let pending_intake = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<PendingClientIntake>,
        _,
    >()
    .await
    .map(|axum::Extension(intake)| intake.0)
    .unwrap_or_default();
    let person_id = person_id.and_then(|raw| raw.parse::<uuid::Uuid>().ok());

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let storage = consume_context::<Arc<dyn cloud::StorageService>>();
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .map_err(server_error)?
    else {
        return Ok(not_found(uuid::Uuid::nil(), role, logo, csrf_token));
    };
    let id = project.id;
    let store_role = match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    };
    // A firm-side reader previewing the client page reads it on this host as
    // the matter's client DRI, or as a client with no person-specific rows.
    let preview = crate::client_preview::preview_for(
        store::access::matter_viewer(&application_store, person_id, store_role, id)
            .await
            .map_err(server_error)?,
        crate::client_preview::requested().await,
    );
    let portal_landing = uri.path() == crate::client_preview::PORTAL_PATH;
    if portal_landing
        && (preview.is_none() || crate::app_chrome::request_brand().await.as_str() != project.brand)
    {
        return Ok(not_found(id, role, logo, csrf_token));
    }
    let client_person = match preview {
        None => person_id,
        Some(crate::client_preview::ClientPreview::Client) => None,
        Some(crate::client_preview::ClientPreview::ClientDri) => {
            store::projects::participations_for_project(&application_store, id)
                .await
                .map_err(server_error)?
                .into_iter()
                .find(|row| row.is_client_dri)
                .map(|row| row.person_id)
        }
    };
    // Row-visibility runs before the row load, so an unauthorised caller never
    // even pulls the matter name into the response — the same 404 a missing id
    // would produce (never 403). A read error is a 500.
    if preview.is_none() {
        let visible = store::projects::can_access_as_client(&application_store, person_id, id)
            .await
            .map_err(server_error)?;
        if !visible || crate::app_chrome::request_brand().await.as_str() != project.brand {
            return Ok(not_found(id, role, logo, csrf_token));
        }
    }
    let tokens_href = crate::brand_style::brand_tokens_href(&project.brand);
    let (logo, brand_name) = project_brand_chrome(&application_store, &project.brand).await;
    let client_dri = store::projects::participation_for_person(
        &application_store,
        client_person.unwrap_or_default(),
        id,
    )
    .await
    .map_err(server_error)?
    .filter(|row| {
        row.is_client_dri
            && store::projects::PARTICIPATION_CLIENT_SIDE.contains(&row.participation.as_str())
    });
    let can_edit_testimonial = client_dri.is_some();
    // The dispatcher already refused a section this reader does not have.
    let selected_tab = crate::sections::page::request_tab()
        .await
        .unwrap_or_default();
    // The testimonial save's `?error=` flash, rendered above its form.
    let query = dioxus_fullstack_core::FullstackContext::extract::<
        axum::extract::Query<crate::lawyer_project_detail::MatterQuery>,
        _,
    >()
    .await
    .map(|axum::extract::Query(query)| query)
    .unwrap_or_default();
    let testimonial = if can_edit_testimonial {
        store::testimonials::for_person_project(
            &application_store,
            client_person.unwrap_or_default(),
            id,
        )
        .await
        .map_err(server_error)?
        .map(|row| ClientTestimonialView {
            quote: row.quote,
            attribution: row.attribution_label.unwrap_or_default(),
            public_requested: row.consented_at.is_some(),
        })
    } else {
        None
    };
    // Record only a real client session: a firm member's preview must not
    // look like client activity in the firm's channel. The write is
    // best-effort for the page: an outage must not turn an authorized portal
    // read into a failed client request.
    if let (ViewerRole::Client, None, Some(person_id)) = (role, preview, person_id) {
        tokio::spawn(record_client_project_open(id, person_id));
    }
    // Notations, each with which of its three PDFs exist in storage.
    // The firm address a dead envelope's status points the client at, from
    // the Project's own brand like the rest of this page's chrome.
    let contact_email = views::brand::BrandKey::parse(&project.brand).map_or_else(
        || views::brand::firm_email().to_string(),
        |key| {
            key.resolve_branding(&views::brand::DEFAULT_BRANDING)
                .firm_email
                .to_string()
        },
    );
    let notation_rows = if preview.is_some() {
        notation_rows_for_lens(
            &application_store,
            storage.as_ref(),
            id,
            client_person,
            &contact_email,
            false,
        )
        .await?
    } else {
        notation_rows_for_viewer(
            &application_store,
            storage.as_ref(),
            id,
            person_id,
            store_role,
            &contact_email,
        )
        .await?
    };

    // Client-readable drafts (only those an attorney has advanced past `draft`).
    let review_docs = store::review_documents::client_visible_for_project(&application_store, id)
        .await
        .map_err(server_error)?;
    let review_rows = review_docs
        .iter()
        .map(|d| ReviewDocRow {
            id: d.id.to_string(),
            title: d.title.clone(),
            kind: d.kind.clone(),
            status: d.status.clone(),
        })
        .collect();

    // Documents (read-only, each at its path below `documents/`) — gated to
    // the assets a lawyer has explicitly marked client-visible. Internal work
    // product (`review_memo`, `unclassified` lawyer/email uploads) never
    // reaches this list (#782). A document lists once, as its newest shared
    // revision; an older shared copy is history, not a second document.
    let documents = store::client_portal_read::visible_documents(&application_store, id)
        .await
        .map_err(server_error)?
        .into_iter()
        .map(|d| SharedDocument {
            id: d.id.to_string(),
            path: d.documents_path(),
        })
        .collect();

    let invoices = invoice_views(
        &application_store,
        id,
        &code,
        true,
        matches!(selected_tab, MatterTab::Overview | MatterTab::Billing),
    )
    .await
    .map_err(server_error)?;
    let project_costs = if selected_tab == MatterTab::Billing {
        crate::sections::page::load_project_costs(&application_store, id, &code, true).await
    } else {
        crate::sections::ProjectCostsView::default()
    };

    // This matter's trust position, folded from its own ledger. A pooled
    // IOLTA account holds many clients' funds; nothing here reads beyond
    // this one matter's postings.
    let trust = trust_view(
        &store::trust::position_for_project(&application_store, id)
            .await
            .map_err(server_error)?,
        &store::iolta_withdrawals::for_project(&application_store, id)
            .await
            .map_err(server_error)?,
    );

    let resources = crate::project_resources::ProjectResourcesView {
        resources: crate::project_resources::visible_resources(
            &crate::project_resources::ProjectResourceLinks {
                client_submissions_folder_id: None,
                private_slack_channel_url: project.internal_slack_channel_url.clone(),
                private_slack_channel_id: project.internal_slack_channel_id.clone(),
                private_notion_page_url: project.private_notion_page_url.clone(),
                drive_folder_id: None,
                shared_slack_channel_url: project.external_slack_channel_url.clone(),
                shared_notion_page_url: project.shared_notion_page_url.clone(),
                calendar_id: project.calendar_id.clone(),
                booking_url: project.booking_url.clone(),
            }
            .for_firm(crate::project_resources::firm_integrations(project.firm_id).await),
            // This page is the client's surface, so a firm member previewing it
            // sees only what the client sees: the shared resources.
            ViewerRole::Client,
        ),
        // A client never configures a resource; the affordance is a lawyer's.
        can_configure: false,
        project_code: project.code.clone(),
    };
    let zone = store::projects::calendar_timezone(&application_store, &project)
        .await
        .map_err(server_error)?;
    let deadlines = store::project_deadlines::list(&application_store, id)
        .await
        .map_err(server_error)?;
    let clocks = store::deadline_clocks::DeadlineClocks::for_project(
        &application_store,
        &project,
        zone,
        &deadlines,
    )
    .await
    .map_err(server_error)?;
    let deadline_groups = crate::project_deadlines::deadline_groups(
        &deadlines,
        chrono::Utc::now(),
        true,
        Some(&clocks),
    );
    let viewer = preview.map_or_else(
        || {
            if can_edit_testimonial {
                store::access::MatterViewer::ClientDri
            } else {
                store::access::MatterViewer::Client
            }
        },
        crate::client_preview::ClientPreview::viewer,
    );
    let page_tabs = crate::sections::page::previewed(
        crate::sections::page::stored_page_tabs(&application_store, id, &project.code, viewer)
            .await,
        preview,
    );
    let timeline = if selected_tab == MatterTab::Timeline {
        crate::client_timeline::load(&application_store, id, &project.code, client_person)
            .await
            .map_err(ServerFnError::new)?
    } else {
        Vec::new()
    };
    let answers = match client_person {
        Some(person) if selected_tab == MatterTab::Fields => crate::intake_review::answer_rows(
            store::answers::current_for_respondent(&application_store, id, person)
                .await
                .map_err(server_error)?,
            zone,
        ),
        _ => Vec::new(),
    };
    let lawyers = store::projects::lawyer_dri_people(&application_store, project.id)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|person| person.name)
        .collect();
    Ok(ProjectDetailView {
        lawyers,
        page_tabs,
        id: project.id.to_string(),
        code: project.code,
        name: project.name,
        invoices,
        project_costs,
        trust,
        notations: notation_rows,
        documents,
        meeting_summaries: store::communications::shared_meeting_summaries(id)
            .await
            .map_err(server_error)?,
        review_docs: review_rows,
        resources,
        deadlines: deadline_groups.open,
        past_deadlines: deadline_groups.past,
        csrf_token,
        role,
        preview,
        portal_landing,
        logo,
        brand_name,
        tokens_href,
        pending_intake,
        testimonial,
        can_edit_testimonial,
        selected_tab,
        document_folder: query.folder,
        error: query.error,
        timeline,
        answers,
    })
}

/// Resolve the Project's brand after the client-scope gate succeeds. The
/// project row carries a closed compiled key, while the store row supplies an
/// uploaded logo or a renamed brand when either has changed.
#[cfg(feature = "server")]
pub(crate) async fn project_brand_chrome(
    application_store: &store::application_store::ApplicationStore,
    project_brand: &str,
) -> (Option<crate::components::AppLogo>, String) {
    let compiled = views::brand::BrandKey::parse(project_brand);
    let branding = compiled.map(|key| key.resolve_branding(&views::brand::DEFAULT_BRANDING));
    let fallback_name = branding.map_or_else(
        || project_brand.to_string(),
        |branding| branding.firm.site_name.to_string(),
    );
    let brand = store::brands::find_by_key(application_store, project_brand)
        .await
        .ok()
        .flatten();
    let brand_name = brand
        .as_ref()
        .map_or(fallback_name, |brand| brand.name.clone());
    let logo = brand
        .and_then(|brand| {
            brand
                .logo_object_key
                .map(|object_key| crate::components::AppLogo {
                    src: format!("/assets/{object_key}"),
                    href: "/".to_string(),
                    brand_name: brand_name.clone(),
                })
        })
        .or_else(|| {
            let key = compiled?;
            let firm = &branding?.firm;
            (!firm.logo_href.is_empty()).then(|| crate::components::AppLogo {
                src: crate::app_chrome::compiled_app_mark_src(key, firm.logo_href).to_string(),
                href: firm.home_href.to_string(),
                brand_name: brand_name.clone(),
            })
        });

    (logo, brand_name)
}

/// Record the client's open of the Project, from which the Project's private
/// Slack channel hears of it at most once a day.
#[cfg(feature = "server")]
async fn record_client_project_open(project_id: uuid::Uuid, person_id: uuid::Uuid) {
    let recorded = async {
        let pg = store::postgres::PostgresDb::application()
            .await
            .map_err(|error| error.to_string())?;
        store::client_project_opens::record(&pg, project_id, person_id, chrono::Utc::now())
            .await
            .map_err(|error| error.to_string())
    }
    .await;
    if let Err(error) = recorded {
        tracing::error!(%project_id, %error, "client Project open was not recorded");
    }
}

/// Check the signed engagement shown in the client Project view's documents
/// or agreements. The caller has already applied the client access gate.
///
/// # Errors
/// Returns a document or agreement read failure from the client view.
#[cfg(feature = "server")]
pub async fn client_signed_engagement_visible(
    db: &store::application_store::ApplicationStore,
    storage: &dyn cloud::StorageService,
    project: uuid::Uuid,
    client: uuid::Uuid,
) -> Result<bool, String> {
    for asset in store::client_portal_read::visible_documents(db, project)
        .await
        .map_err(|error| error.to_string())?
    {
        let name = asset
            .slug
            .as_deref()
            .or(asset.filename.as_deref())
            .unwrap_or_default();
        if asset.kind.as_deref() == Some("onboarding")
            && (asset.content_type == "application/pdf"
                || name.to_ascii_lowercase().ends_with(".pdf"))
            && store::onboarding::names_signed_letter(name, asset.signing.is_some())
        {
            return Ok(true);
        }
    }
    let agreements = notation_rows_for_lens(db, storage, project, Some(client), "", false)
        .await
        .map_err(|error| error.to_string())?;
    Ok(agreements
        .iter()
        .any(|row| row.phase == AgreementPhase::Onboarding && row.signed_copy_ready))
}

#[cfg(feature = "server")]
async fn notation_rows_for_lens(
    application_store: &store::application_store::ApplicationStore,
    storage: &dyn cloud::StorageService,
    project_id: uuid::Uuid,
    person_id: Option<uuid::Uuid>,
    contact_email: &str,
    lawyer_lens: bool,
) -> Result<Vec<NotationRow>, ServerFnError> {
    let notations = store::notations::current_by_projects(application_store, &[project_id])
        .await
        .map_err(server_error)?;
    let template_ids: Vec<_> = notations
        .iter()
        .map(|notation| notation.template_id)
        .collect();
    let templates = store::templates::find_by_ids(application_store, &template_ids)
        .await
        .map_err(server_error)?;
    let mut rows = Vec::with_capacity(notations.len());
    // Oldest first, so the engagement leads.
    for n in notations.iter().rev() {
        let template = templates
            .iter()
            .find(|template| template.id == n.template_id);
        if !lawyer_lens && template.is_none() {
            continue;
        }
        if !notation_kind_visible_to_lens(
            template.and_then(|template| template.kind.as_deref()),
            lawyer_lens,
        ) {
            continue;
        }
        let title = template.map_or_else(|| "Agreement".to_string(), |t| t.title.clone());
        let rendered_ready = storage
            .exists(&store::notations::document_pdf_storage_key(n.id))
            .await
            .unwrap_or(false);
        let signed_ready = store::signatures::completed_for_notation(application_store, n.id)
            .await
            .ok()
            .flatten()
            .is_some();
        let signed_copy_ready = signed_ready
            && storage
                .exists(&store::notations::signed_document_storage_key(n.id))
                .await
                .unwrap_or(false);
        let latest = store::signatures::latest_for_notation(application_store, n.id)
            .await
            .ok()
            .flatten();
        let signature_state = latest.as_ref().map(|s| s.state);
        // The client's own recipient step is done on a still-live envelope:
        // they have signed and the firm's countersignature is outstanding.
        let awaiting_countersignature = latest.as_ref().is_some_and(|s| {
            s.state == store::signatures::SignatureState::Requested && s.signer_completed("client")
        });
        let dead_envelope = matches!(
            signature_state,
            Some(
                store::signatures::SignatureState::Declined
                    | store::signatures::SignatureState::Voided
                    | store::signatures::SignatureState::Expired
            )
        ) && !signed_ready;
        let certificate_ready = storage
            .exists(&store::notations::certificate_of_completion_storage_key(
                n.id,
            ))
            .await
            .unwrap_or(false);
        // Live envelope, addressed to this exact signer, that the sign
        // route can actually open — a matter can carry several client
        // participants, so a live envelope bound to one of them must never
        // offer the sign action to another (mirrors the identity gate
        // `esign_view::sign_get` applies before minting a recipient view).
        //
        // `emailed` delivery is excluded for the same reason: a
        // non-captive recipient carries no `clientUserId`, so there is no
        // embedded session to mint and that route answers `409` rather
        // than a redirect (`server/tests/esign_redirect.rs`,
        // `an_emailed_envelope_has_no_embedded_session_to_open`). Offering
        // an action whose only outcome is a conflict is the same defect as
        // offering one for a dead envelope.
        //
        // A client whose own step is already recorded has nothing left to
        // sign; the provider would refuse a view for a completed recipient.
        let signable = person_id == Some(n.person_id)
            && n.delivery != store::notations::DELIVERY_EMAILED
            && !awaiting_countersignature
            && matches!(
                signature_state,
                Some(store::signatures::SignatureState::Requested)
            );
        rows.push(NotationRow {
            id: n.id.to_string(),
            title,
            status: notation_status_label(
                &n.state,
                signature_state,
                signed_ready,
                rendered_ready,
                awaiting_countersignature,
            )
            .to_string(),
            phase: agreement_phase(template.and_then(|template| template.kind.as_deref())),
            // The countersignature window is the firm's signing step, so it
            // reads that step's next-step phrase rather than the wait state's
            // "Review and sign".
            whats_next: workflows::client_phrase_for(if awaiting_countersignature {
                "firm_signature"
            } else {
                &n.state
            })
            .whats_next
            .to_string(),
            rendered_ready,
            signed_copy_ready,
            certificate_ready,
            signable,
            contact_href: dead_envelope.then(|| format!("mailto:{contact_email}")),
        });
    }
    Ok(rows)
}

/// Resolve the listing lens from the participation ledger before building
/// client matter rows. A firm-tier person with client-side participation sees
/// this list through the client lens, even with no explicit View-as-Client
/// extension.
#[cfg(feature = "server")]
async fn notation_rows_for_viewer(
    application_store: &store::application_store::ApplicationStore,
    storage: &dyn cloud::StorageService,
    project_id: uuid::Uuid,
    person_id: Option<uuid::Uuid>,
    role: store::persons::Role,
    contact_email: &str,
) -> Result<Vec<NotationRow>, ServerFnError> {
    let lawyer_lens = store::access::matter_lens(application_store, person_id, role, project_id)
        .await
        .map_err(server_error)?
        == Some(store::access::ProjectLens::Lawyer);
    notation_rows_for_lens(
        application_store,
        storage,
        project_id,
        person_id,
        contact_email,
        lawyer_lens,
    )
    .await
}

#[cfg(feature = "server")]
fn agreement_phase(kind: Option<&str>) -> AgreementPhase {
    match kind.and_then(rules::kind::Kind::parse) {
        Some(kind) if kind.opens_a_matter() => AgreementPhase::Onboarding,
        Some(kind) if kind.closes_a_matter() => AgreementPhase::Offboarding,
        _ => AgreementPhase::Other,
    }
}

#[cfg(feature = "server")]
fn notation_kind_visible_to_lens(kind: Option<&str>, lawyer_lens: bool) -> bool {
    lawyer_lens
        || kind
            .and_then(rules::kind::Kind::parse)
            .is_none_or(rules::kind::Kind::is_client_visible)
}

/// Commit a `500` and wrap a query error, mirroring the sibling list pages: a
/// matter whose detail cannot be loaded is a server error, not a `200` with an
/// error body.
#[cfg(feature = "server")]
fn server_error(e: impl std::fmt::Display) -> ServerFnError {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        None,
    );
    ServerFnError::new(e.to_string())
}

/// Commit the `404` the handler returned for a matter the caller cannot see
/// (or that does not exist) and return an empty view — the render shows the
/// not-found state under the committed status.
#[cfg(feature = "server")]
fn not_found(
    id: uuid::Uuid,
    role: ViewerRole,
    logo: Option<crate::components::AppLogo>,
    csrf_token: String,
) -> ProjectDetailView {
    dioxus_fullstack_core::FullstackContext::commit_http_status(
        axum::http::StatusCode::NOT_FOUND,
        None,
    );
    ProjectDetailView {
        id: id.to_string(),
        role,
        logo,
        csrf_token,
        ..ProjectDetailView::default()
    }
}

/// The client matter-detail page. Server-side rendered with the matter already
/// in the markup (via [`use_server_future`]), readable before hydration.
#[component]
pub fn ClientProjectDetail() -> Element {
    let resource = use_server_future(get_project_detail)?;

    let view = match &*resource.read() {
        Some(Ok(view)) if !view.name.is_empty() => view.clone(),
        // A committed 404 returns an empty (nameless) view; render the same
        // "not found" state the handler served under that status.
        Some(Ok(_)) => {
            return rsx! {
                main { id: "portal-project", p { "That matter was not found." } }
            };
        }
        Some(Err(_)) => {
            return rsx! {
                main { id: "portal-project", p { "Failed to load this matter." } }
            };
        }
        None => {
            return rsx! {
                main { id: "portal-project", p { "Loading…" } }
            };
        }
    };

    rsx! {
        ClientProjectDetailPage { view }
    }
}

fn testimonial_fields(view: &ProjectDetailView) -> Vec<Field> {
    let quote = view
        .testimonial
        .as_ref()
        .map(|row| row.quote.clone())
        .unwrap_or_default();
    let attribution = view
        .testimonial
        .as_ref()
        .map(|row| row.attribution.clone())
        .unwrap_or_default();
    let publication = if view
        .testimonial
        .as_ref()
        .is_some_and(|row| row.public_requested)
    {
        "public"
    } else {
        "private"
    };
    vec![
        Field::textarea("Quote", "quote", quote, 5).required(),
        Field::text("Attribution", "attribution", attribution)
            .placeholder("Name or title to show publicly"),
        Field::radio(
            "Public use",
            "publication",
            vec![
                Choice::new("private", "Keep private"),
                Choice::new("public", "Request public use"),
            ],
            Some(publication.to_string()),
        ),
    ]
}

/// The portal's header (`pm-portal-head`): the firm's badge, the matter, and who the client's lawyer is.
fn portal_head(view: &ProjectDetailView) -> Element {
    let lawyer = match view.lawyers.as_slice() {
        [] => String::new(),
        [one] => format!(" · your lawyer is {one}"),
        many => format!(" · your lawyers are {}", many.join(" and ")),
    };
    rsx! {
        div { class: "pm-portal-head",
            if let Some(logo) = view.logo.as_ref() {
                img { class: "brand-badge", src: "{logo.src}", alt: "{view.brand_name}" }
            }
            div {
                h1 { "Your matter: {view.name}" }
                p { "{view.brand_name}{lawyer}" }
            }
        }
    }
}

/// The viewer's own answers in one table, with the intake still to finish.
/// Machine-extracted answers never show here until a person confirms them
/// (`store::answers::current_for_respondent`).
fn client_answers(view: &ProjectDetailView) -> Element {
    rsx! {
        section { class: "card",
            h2 { "Answers" }
            p { class: "nav-muted", "What you have told us" }
            if let Some(notation_id) = view.pending_intake.as_ref() {
                p { class: "portal-detail__actions",
                    a {
                        class: "nav-btn nav-btn--primary",
                        href: "/portal/projects/{view.code}/intake/{notation_id}",
                        role: "button",
                        "Continue intake"
                    }
                }
            }
            if view.answers.is_empty() {
                p { "No answers recorded yet." }
            } else {
                {crate::intake_review::answer_table(&view.answers, true, &[])}
            }
        }
    }
}

/// The documents the firm has shared, by folder, with the download-all action. The Documents tab shows it alone and
/// the overview's side column carries it as a card.
fn shared_documents(view: &ProjectDetailView) -> Element {
    let prefix = if view.preview.is_some() {
        "/app"
    } else {
        "/portal"
    };
    let folder = crate::document_folder::Folder::open(
        &view.document_folder,
        view.documents
            .iter()
            .map(|doc| (doc.path.as_str(), &doc.id)),
    );
    let has_documents = !view.documents.is_empty();
    rsx! {
        section { class: "card",
            h2 { "Documents" }
            p { class: "nav-muted", "Shared with you" }
            if has_documents {
                p { class: "portal-detail__actions",
                    a {
                        class: "nav-btn nav-btn--secondary",
                        href: "{prefix}/projects/{view.code}/documents.zip",
                        role: "button",
                        "Download all my documents"
                    }
                }
                {folder.navigation()}
                if !folder.files.is_empty() {
                    ul { aria_label: "Files",
                        for (name, id) in &folder.files {
                            li { a { class: "nav-link", href: "{prefix}/projects/{view.code}/documents/{id}", "{name}" } }
                        }
                    }
                }
            } else {
                p { class: "nav-muted", "The firm has not shared any documents with you yet." }
            }
        }
    }
}

/// One phase's agreements in their own card, or nothing when the matter has
/// none in that phase.
fn agreements(view: &ProjectDetailView, phase: AgreementPhase, heading: &str) -> Element {
    let prefix = if view.preview.is_some() {
        "/app"
    } else {
        "/portal"
    };
    let rows: Vec<&NotationRow> = view.notations.iter().filter(|n| n.phase == phase).collect();
    if rows.is_empty() {
        return rsx! {};
    }
    rsx! {
        section { class: "card",
            h2 { "{heading}" }
            div { class: "portal-agreements",
                for n in rows {
                    div { class: "portal-agreement", key: "{n.id}",
                        span {
                            "{n.title}"
                            span { class: "status-chip", " {n.status}" }
                        }
                        if let Some(href) = n.contact_href.as_ref() {
                            p { a { href: "{href}", "Contact the firm" } }
                        }
                        p { class: "nav-muted", "{n.whats_next}" }
                        span { class: "portal-agreement__links",
                            if n.signable {
                                a {
                                    class: "nav-btn nav-btn--primary",
                                    href: "/portal/notations/{n.id}/sign",
                                    role: "button",
                                    "Review and sign"
                                }
                            }
                            a {
                                class: "nav-link",
                                href: "{prefix}/projects/{view.code}/{n.id}/outline",
                                "Outline"
                            }
                            if n.rendered_ready {
                                a {
                                    class: "nav-link",
                                    href: "{prefix}/notations/{n.id}/documents/retainer",
                                    "Agreement"
                                }
                            }
                            if n.signed_copy_ready {
                                a {
                                    class: "nav-link",
                                    href: "{prefix}/notations/{n.id}/documents/signed",
                                    "Signed copy"
                                }
                            }
                            if n.certificate_ready {
                                a {
                                    class: "nav-link",
                                    href: "{prefix}/notations/{n.id}/documents/certificate",
                                    "Certificate"
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

/// The pure matter-detail page. Prop-driven so SSR tests can render it without
/// a server future.
#[component]
pub fn ClientProjectDetailPage(view: ProjectDetailView) -> Element {
    let has_review_docs = !view.review_docs.is_empty();
    let testimonial_selected =
        view.can_edit_testimonial && view.selected_tab == MatterTab::Testimonial;
    let testimonial_fields = testimonial_fields(&view);
    let lawyers = view.lawyers.join(" and ");
    let app_path = view.selected_tab.href(&view.code);
    let current = if view.preview.is_some() {
        app_path
    } else {
        app_path.replacen("/app/", "/portal/", 1)
    };
    let frame_path = if view.portal_landing {
        crate::client_preview::PORTAL_PATH.to_string()
    } else {
        current.clone()
    };
    let active_tab = view
        .preview
        .map_or_else(|| current.clone(), |preview| preview.href(&current));

    rsx! {
        document::Title { "{view.brand_name} | {view.name}" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        if view.preview.is_none() {
            document::Stylesheet { href: "{view.tokens_href}" }
        }
        crate::client_preview::MatterFrame { preview: view.preview, path: frame_path, client: true, code: view.code.clone(), logo: view.logo.clone(), firm_name: view.brand_name.clone(),
        div { id: "portal-project", class: "nav-theme portal-detail",
            nav { class: "crumb", a { href: "/portal/projects", "Your matters" } " / {view.name}" }
            if view.preview.is_none() {
                a { href: "/portal/projects/{view.code}/conversation", "Conversation" }
            }
            {portal_head(&view)}
            {crate::sections::page::tab_strip(&view.page_tabs, &active_tab)}
            if view.selected_tab == MatterTab::Billing {
                crate::sections::InvoiceSection { rows: view.invoices.clone() }
                crate::sections::ProjectCostsSection { view: view.project_costs.clone() }
            } else if view.selected_tab == MatterTab::Documents {
                {shared_documents(&view)}
            } else if view.selected_tab == MatterTab::Timeline {
                crate::client_timeline::ClientTimeline { rows: view.timeline.clone() }
            } else if view.selected_tab == MatterTab::Fields {
                {client_answers(&view)}
            } else if testimonial_selected {
                if let Some(error) = view.error.as_ref() {
                    p { class: "nav-form-error", role: "alert", "{error}" }
                }
                FormCard {
                    title: "Share your experience".to_string(),
                    action: format!("/portal/projects/{}/testimonial", view.code),
                    submit_label: "Save testimonial".to_string(),
                    heading: Heading::H2,
                    csrf_token: Some(view.csrf_token.clone()),
                    intro: rsx! { p { "{TESTIMONIAL_CONSENT}" } },
                    fields: testimonial_fields.clone(),
                }
            } else {
            // The prototype's two columns. The main column is where things stand and what the client is asked to
            // do (the intake to finish, the agreements to sign, the drafts to review), so those come before what
            // the client may only read; the side column is money and records.
            div { class: "two",
                div { class: "stack",
                    section { class: "card",
                        h2 { "Where things stand" }
                        dl { class: "facts",
                            dt { "Service" } dd { "{view.name}" }
                            if !view.lawyers.is_empty() {
                                dt { if view.lawyers.len() == 1 { "Your lawyer" } else { "Your lawyers" } }
                                dd { "{lawyers}" }
                            }
                        }
                    }
                    if let Some(notation_id) = view.pending_intake.as_ref() {
                        section { class: "card",
                            h2 { "Questionnaire" }
                            p { "Answer a few questions so your lawyer has what they need." }
                            p { class: "portal-detail__actions",
                                a {
                                    class: "nav-btn nav-btn--primary",
                                    href: "/portal/projects/{view.code}/intake/{notation_id}",
                                    role: "button",
                                    "Continue intake"
                                }
                            }
                        }
                    }
                    {agreements(&view, AgreementPhase::Onboarding, "Onboarding")}
                    {agreements(&view, AgreementPhase::Other, "Other agreements")}
                    {agreements(&view, AgreementPhase::Offboarding, "Offboarding")}
                    if has_review_docs {
                        section { class: "card",
                            h2 { "Documents to review" }
                            div { class: "nav-table-wrap",
                                table { class: "nav-table",
                                    thead {
                                        tr {
                                            th { scope: "col", "Document" }
                                            th { scope: "col", "Type" }
                                            th { scope: "col", "Status" }
                                            th { scope: "col", class: "nav-table__end", "Action" }
                                        }
                                    }
                                    tbody {
                                        for doc in view.review_docs.iter() {
                                            tr {
                                                td { "{doc.title}" }
                                                td { span { class: "status-chip", "{doc.kind}" } }
                                                td { span { class: "status-chip", "{doc.status}" } }
                                                td { class: "nav-table__end",
                                                    a {
                                                        class: "nav-btn nav-btn--secondary",
                                                        href: "/portal/projects/{view.code}/review/{doc.id}",
                                                        "Review"
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if !view.deadlines.is_empty() || !view.past_deadlines.is_empty() {
                        crate::project_deadlines::ProjectDeadlinesPanel {
                            section_class: "card".to_string(),
                            rows: view.deadlines.clone(),
                            past: view.past_deadlines.clone(),
                        }
                    }
                }
                div { class: "stack",
                    if !view.invoices.is_empty() {
                        section { class: "card",
                            h2 { "Invoices" }
                            for row in view.invoices.clone() { crate::sections::InvoiceCard { row } }
                        }
                    }
                    if view.trust.any {
                        section { class: "card",
                            h2 { "Funds we hold for you" }
                            p { class: "nav-muted",
                                "Money you pay in advance is held in the firm's client trust account \
                                 and drawn only as work is earned. Whatever is still held is yours."
                            }
                            div { class: "portal-card portal-card--trust",
                                div {
                                    div { class: "portal-card__title", "{view.trust.held}" }
                                    div { class: "portal-card__meta", "Still held for you" }
                                }
                                div {
                                    div { class: "portal-card__meta", "Paid in: {view.trust.deposited}" }
                                    div { class: "portal-card__meta", "Earned and drawn: {view.trust.drawn}" }
                                    if view.trust.refunded != "$0.00" {
                                        div { class: "portal-card__meta", "Refunded: {view.trust.refunded}" }
                                    }
                                }
                            }
                            if !view.trust.allocations.is_empty() {
                                p { class: "nav-muted", "How your funds were applied" }
                                ul {
                                    for line in view.trust.allocations.iter() {
                                        li {
                                            "{line.amount} to {line.invoice_reference} on {line.occurred_on}"
                                        }
                                    }
                                }
                            }
                        }
                    }
                    {shared_documents(&view)}
                    if !view.meeting_summaries.is_empty() {
                        section { class: "card",
                            h2 { "Meeting summaries" }
                            for summary in &view.meeting_summaries { p { "{summary}" } }
                        }
                    }
                    crate::project_resources::ProjectResourcesPanel { view: view.resources.clone() }
                }
            }
            }

        }
        }
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        static VIEW: RefCell<ProjectDetailView> = RefCell::new(ProjectDetailView::default());
    }

    fn app() -> Element {
        let view = VIEW.with(|slot| slot.borrow().clone());
        rsx! { ClientProjectDetailPage { view } }
    }

    fn render_page(view: ProjectDetailView) -> String {
        VIEW.with(|slot| *slot.borrow_mut() = view);
        let mut vdom = VirtualDom::new(app);
        vdom.rebuild_in_place();
        dioxus_ssr::render(&vdom)
    }

    /// The prototype's portal header: the matter as the client's own, the firm, and their lawyer.
    #[test]
    fn the_portal_names_the_matter_the_firm_and_the_lawyer() {
        let html = render_page(ProjectDetailView {
            name: "Estate plan".into(),
            brand_name: "Guieb & Shook P.C.".into(),
            lawyers: vec!["Nicholas Shook".into()],
            ..ProjectDetailView::default()
        });
        assert!(html.contains("<h1>Your matter: Estate plan</h1>"), "{html}");
        assert!(
            html.contains("Guieb &#38; Shook P.C. · your lawyer is Nicholas Shook"),
            "{html}"
        );
        assert!(
            html.contains(r#"href="/portal/projects""#) && html.contains("Your matters"),
            "{html}"
        );
    }

    #[test]
    fn client_overview_keeps_invoice_status_and_dates() {
        let html = render_page(ProjectDetailView {
            invoices: vec![
                InvoiceView {
                    amount: "$1,200.00".into(),
                    balance: "$400.00 paid · $800.00 remaining".into(),
                    status: "Due".into(),
                    issued_on: "2026-01-15".into(),
                    ..Default::default()
                },
                InvoiceView {
                    amount: "$800.00".into(),
                    status: "Paid".into(),
                    issued_on: "2026-04-15".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        for expected in ["Status: Due", "Status: Paid", "2026-01-15", "2026-04-15"] {
            assert!(html.contains(expected), "{expected}");
        }
        assert!(html.contains("$400.00 paid · $800.00 remaining"), "{html}");
        assert_eq!(html.matches("portal-card__balance").count(), 1, "{html}");
    }

    #[test]
    fn the_overview_links_an_invoice_to_its_pdf_and_names_its_status() {
        let href = "/portal/projects/synthetic/billing/invoices/issued/pdf";
        let html = render_page(ProjectDetailView {
            invoices: vec![
                InvoiceView {
                    status: "Paid".into(),
                    pdf: InvoicePdfView::Ready {
                        number: "INV-42".into(),
                        href: href.into(),
                    },
                    ..Default::default()
                },
                InvoiceView {
                    status: "Void".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        assert!(html.contains(&format!("href=\"{href}\"")), "{html}");
        assert!(html.contains(">Void<") && !html.contains(">Due<"), "{html}");
    }

    #[test]
    fn client_invoice_pdfs_link_only_when_available_and_precede_cost_receipts() {
        let href = "/portal/projects/synthetic/billing/invoices/issued/pdf";
        let html = render_page(ProjectDetailView {
            selected_tab: MatterTab::Billing,
            invoices: vec![
                InvoiceView {
                    amount: "CAD 125.00".into(),
                    status: "Paid".into(),
                    pdf: InvoicePdfView::Ready {
                        number: "INV-42".into(),
                        href: href.into(),
                    },
                    ..Default::default()
                },
                InvoiceView {
                    amount: "$100.00".into(),
                    status: "Due".into(),
                    pdf: InvoicePdfView::Unavailable,
                    ..Default::default()
                },
            ],
            ..Default::default()
        });
        assert!(html.contains("Invoice INV-42"));
        assert!(html.contains("CAD 125.00"));
        assert!(html.contains(&format!("href=\"{href}\"")));
        assert_eq!(html.matches(">Download invoice PDF</a>").count(), 1);
        let unavailable = html.find("Invoice PDF unavailable").unwrap();
        assert!(unavailable < html.find("Matter costs").unwrap());
    }

    /// The client panel includes only deadline rows prepared through the
    /// client-lead lens, and omits the panel when there is no visible history.
    #[test]
    fn meeting_summary_section_appears_after_a_share() {
        let mut view = ProjectDetailView {
            id: "project-id".into(),
            code: "sample-project".into(),
            name: "Sample project".into(),
            ..Default::default()
        };
        assert!(!render_page(view.clone()).contains("Meeting summaries"));
        view.meeting_summaries.push("Reviewed meeting text".into());
        let html = render_page(view);
        assert!(html.contains("Meeting summaries"));
        assert!(html.contains("Reviewed meeting text"));
    }

    #[test]
    fn the_deadlines_panel_renders_client_visible_open_and_past_rows() {
        let base = ProjectDetailView {
            code: "acme".into(),
            name: "Sample Matter".into(),
            ..ProjectDetailView::default()
        };
        let empty = render_page(base.clone());
        assert!(!empty.contains("project-deadlines"), "{empty}");

        let html = render_page(ProjectDetailView {
            deadlines: vec![crate::project_deadlines::DeadlineRow {
                id: "d1".into(),
                title: "Answer to the complaint".into(),
                due: "2026-11-02 17:00 -08:00".into(),
                role: "Hearing".into(),
                authority: "Notice of hearing".into(),
                authority_preview: "Notice of hearing".into(),
                authority_kind: "Court order".into(),
                status: "open".into(),
                state: "Due soon".into(),
                overdue: false,
                ..Default::default()
            }],
            past_deadlines: vec![crate::project_deadlines::DeadlineRow {
                id: "d2".into(),
                title: String::new(),
                due: "Monday, 7 Sep 26 17:00 -08:00".into(),
                role: "Hearing".into(),
                authority: "Earlier notice".into(),
                authority_preview: "Earlier notice".into(),
                authority_kind: "Court order".into(),
                status: "cancelled".into(),
                state: "Cancelled".into(),
                overdue: false,
                ..Default::default()
            }],
            ..base
        });
        assert!(html.contains("id=\"deadlines\""), "{html}");
        assert!(html.contains("Notice of hearing"), "{html}");
        assert!(html.contains("Due soon"), "{html}");
        assert!(html.contains("Past (1)"), "{html}");
        assert!(html.contains("Earlier notice"), "{html}");
    }

    #[test]
    fn client_overview_shows_the_title_and_keeps_project_links() {
        let html = render_page(ProjectDetailView {
            code: "sample-matter".into(),
            name: "Sample Matter".into(),
            documents: vec!["retainer.pdf".into()],
            ..ProjectDetailView::default()
        });

        assert!(
            html.contains("<h1>Your matter: Sample Matter</h1>"),
            "{html}"
        );
        assert!(!html.contains("status-chip"), "{html}");
        assert!(
            html.contains(r#"href="/portal/projects/sample-matter/documents.zip""#),
            "{html}"
        );
    }

    fn saved_testimonial_view() -> ProjectDetailView {
        ProjectDetailView {
            code: "acme".into(),
            name: "Sample Matter".into(),
            csrf_token: "csrf-token".into(),
            can_edit_testimonial: true,
            selected_tab: MatterTab::Testimonial,
            testimonial: Some(ClientTestimonialView {
                quote: "Saved quote.".into(),
                attribution: "Chosen Label".into(),
                public_requested: true,
            }),
            documents: vec!["retainer.pdf".into()],
            ..ProjectDetailView::default()
        }
    }

    #[test]
    fn a_refused_testimonial_save_flashes_above_its_form() {
        let html = render_page(ProjectDetailView {
            error: Some("Your testimonial could not be saved.".into()),
            ..saved_testimonial_view()
        });
        assert!(html.contains(r#"role="alert""#), "{html}");
        assert!(
            html.contains("Your testimonial could not be saved."),
            "{html}"
        );
    }

    #[test]
    fn testimonial_form_uses_formcard_fields_and_round_trips_saved_values() {
        let html = render_page(saved_testimonial_view());
        assert!(html.contains("nav-form-card"), "{html}");
        assert!(html.contains("nav-field"), "{html}");
        assert!(html.contains(r#"name="quote""#), "{html}");
        assert!(html.contains("Saved quote."), "{html}");
        assert!(html.contains(r#"name="attribution""#), "{html}");
        assert!(html.contains("Chosen Label"), "{html}");
        assert!(html.contains(r#"name="publication""#), "{html}");
        assert!(html.contains(r#"value="private""#), "{html}");
        assert!(html.contains(r#"value="public""#), "{html}");
        assert!(html.contains(r#"name="_csrf""#), "{html}");
        assert!(html.contains("csrf-token"), "{html}");
        assert!(
            html.contains("the homepage shows the quote and the attribution you enter here"),
            "{html}"
        );
        assert!(
            html.contains("It does not show your stored name, title, or profile image"),
            "{html}"
        );
        assert!(!html.contains("portal-form"), "{html}");
        assert!(!html.contains("testimonial-form"), "{html}");
        assert!(!html.contains("Shared with you"), "{html}");
    }

    #[test]
    fn shared_documents_are_grouped_under_only_the_folders_that_hold_them() {
        let html = render_page(ProjectDetailView {
            code: "acme".into(),
            name: "Sample Matter".into(),
            selected_tab: MatterTab::Overview,
            documents: vec![
                "Work Product/memo.pdf".into(),
                "onboarding/engagement.pdf".into(),
                "Docket Filings/pleadings/complaint.pdf".into(),
            ],
            ..ProjectDetailView::default()
        });
        assert!(html.contains(">Docket Filings<"), "{html}");
        assert!(html.contains(">Work Product<"), "{html}");
        assert!(!html.contains(">Discovery<"), "{html}");
        assert!(!html.contains("complaint.pdf"), "{html}");
        let nested = render_page(ProjectDetailView {
            code: "acme".into(),
            document_folder: "Docket Filings/pleadings".into(),
            documents: vec!["Docket Filings/pleadings/complaint.pdf".into()],
            ..ProjectDetailView::default()
        });
        assert!(
            nested.contains(r#"href="/portal/projects/acme/documents/00000000-0000-0000-0000-0000000000aa">complaint.pdf</a>"#),
            "{nested}"
        );
    }

    #[test]
    fn the_answers_tab_shows_the_clients_answers_and_the_intake_to_finish() {
        let answer =
            |notation: &str, question: &str, value: &str| crate::intake_review::NotationAnswerRow {
                notation_id: notation.into(),
                notation: format!("{notation} questionnaire"),
                question: question.into(),
                value: value.into(),
                source: "client".into(),
                ..Default::default()
            };
        let html = render_page(ProjectDetailView {
            code: "acme".into(),
            selected_tab: MatterTab::Fields,
            pending_intake: Some("n2".into()),
            answers: vec![
                answer("n1", "Your name", "first-answer"),
                answer("n1", "Your phone", "555-0100"),
                answer("n2", "Spouse", "second-answer"),
            ],
            ..ProjectDetailView::default()
        });
        assert!(html.contains("<h2>Answers</h2>"), "{html}");
        assert!(
            html.contains(r#"href="/portal/projects/acme/intake/n2""#),
            "{html}"
        );
        assert_eq!(html.matches("<table").count(), 1, "one table: {html}");
        assert!(html.contains(">Notation</th>"), "{html}");
        for notation in ["n1 questionnaire", "n2 questionnaire"] {
            assert!(html.contains(&format!("<td>{notation}</td>")), "{html}");
        }
        assert!(html.contains("first-answer") && html.contains("second-answer"));
        assert!(!html.contains("Shared with you"), "{html}");

        let empty = render_page(ProjectDetailView {
            selected_tab: MatterTab::Fields,
            ..ProjectDetailView::default()
        });
        assert!(empty.contains("No answers recorded yet."), "{empty}");
        assert!(!empty.contains("Continue intake"), "{empty}");
    }

    #[test]
    fn the_clients_next_steps_precede_what_they_only_read() {
        let html = render_page(ProjectDetailView {
            code: "acme".into(),
            name: "Sample Matter".into(),
            pending_intake: Some("n1".into()),
            ..ProjectDetailView::default()
        });
        let intake = html.find("Continue intake").expect("intake action");
        let documents = html.find("Shared with you").expect("documents");
        assert!(intake < documents, "{html}");
        assert!(
            html.contains("The firm has not shared any documents with you yet."),
            "{html}"
        );
    }

    /// The prototype's portal: a main column for where things stand and what the client is asked to do, and a side
    /// column for money and records. Every panel is a card.
    #[test]
    fn the_overview_is_the_prototypes_two_columns() {
        let html = render_page(ProjectDetailView {
            code: "acme".into(),
            name: "Sample Matter".into(),
            lawyers: vec!["Nicholas Shook".into()],
            pending_intake: Some("n1".into()),
            invoices: vec![InvoiceView {
                amount: "$10.00".into(),
                status: "Due".into(),
                ..InvoiceView::default()
            }],
            ..ProjectDetailView::default()
        });
        let two = html.find(r#"<div class="two">"#).expect("two columns");
        let stands = html
            .find("<h2>Where things stand</h2>")
            .expect("where things stand");
        let questionnaire = html.find("<h2>Questionnaire</h2>").expect("questionnaire");
        let side = html.rfind(r#"<div class="stack">"#).expect("side column");
        let invoices = html.find("<h2>Invoices</h2>").expect("invoices");
        let documents = html.find("<h2>Documents</h2>").expect("documents");
        assert!(
            two < stands && stands < questionnaire && questionnaire < side,
            "{html}"
        );
        assert!(side < invoices && invoices < documents, "{html}");
        assert!(
            html.contains("<dt>Your lawyer</dt><dd>Nicholas Shook</dd>"),
            "{html}"
        );
        assert!(html.contains(r#"<section class="card"#), "{html}");
    }

    #[test]
    fn overview_shows_the_documents_panel() {
        let html = render_page(ProjectDetailView {
            code: "acme".into(),
            name: "Sample Matter".into(),
            can_edit_testimonial: true,
            selected_tab: MatterTab::Overview,
            documents: vec!["retainer.pdf".into()],
            ..ProjectDetailView::default()
        });
        assert!(html.contains("Shared with you"), "{html}");
        assert!(html.contains("retainer.pdf"), "{html}");
        assert!(!html.contains("nav-form-card"), "{html}");
    }

    #[test]
    fn a_client_without_testimonial_access_sees_no_testimonial_form() {
        let html = render_page(ProjectDetailView {
            code: "acme".into(),
            name: "Sample Matter".into(),
            can_edit_testimonial: false,
            selected_tab: MatterTab::Testimonial,
            documents: vec!["retainer.pdf".into()],
            ..ProjectDetailView::default()
        });
        assert!(html.contains("Shared with you"), "{html}");
        assert!(!html.contains("Share your experience"), "{html}");
    }

    #[test]
    fn client_portal_wears_the_project_brand_and_carries_no_footer() {
        let html = render_page(ProjectDetailView {
            code: "abhaya-case".into(),
            name: "Sample Matter".into(),
            brand_name: "Abhaya Immigration".into(),
            logo: Some(crate::components::AppLogo {
                src: "/public/brand/abhaya/logo.svg".into(),
                href: "/".into(),
                brand_name: "Abhaya Immigration".into(),
            }),
            ..ProjectDetailView::default()
        });
        assert!(html.contains("/public/brand/abhaya/logo.svg"), "{html}");
        assert!(!html.contains("<footer"), "{html}");
    }

    fn agreement(id: &str, title: &str, phase: AgreementPhase) -> NotationRow {
        NotationRow {
            id: id.into(),
            title: title.into(),
            status: "Signed".into(),
            phase,
            ..NotationRow::default()
        }
    }

    /// Onboarding and offboarding letters each sit under their own heading, in matter order, with any other
    /// agreement between them; a phase with no letters shows no heading.
    #[test]
    fn agreements_are_grouped_into_onboarding_and_offboarding() {
        let html = render_page(ProjectDetailView {
            notations: vec![
                agreement("n3", "Closing letter", AgreementPhase::Offboarding),
                agreement("n2", "Scope amendment", AgreementPhase::Other),
                agreement("n1", "Engagement letter", AgreementPhase::Onboarding),
            ],
            ..ProjectDetailView::default()
        });
        let at = |needle: &str| crate::test_text::position(&html, needle);
        assert!(at("<h2>Onboarding</h2>") < at("Engagement letter"));
        assert!(at("Engagement letter") < at("<h2>Other agreements</h2>"));
        assert!(at("<h2>Other agreements</h2>") < at("Scope amendment"));
        assert!(at("Scope amendment") < at("<h2>Offboarding</h2>"));
        assert!(at("<h2>Offboarding</h2>") < at("Closing letter"));

        let opening_only = render_page(ProjectDetailView {
            notations: vec![agreement(
                "n1",
                "Engagement letter",
                AgreementPhase::Onboarding,
            )],
            ..ProjectDetailView::default()
        });
        assert!(
            opening_only.contains("<h2>Onboarding</h2>"),
            "{opening_only}"
        );
        assert!(!opening_only.contains("Offboarding"), "{opening_only}");
        assert!(!opening_only.contains("Other agreements"), "{opening_only}");
    }

    /// A recorded signature whose PDF has not been filed yet reads "Signed" but offers no link that would 404.
    #[test]
    fn the_signed_copy_link_waits_for_the_filed_pdf() {
        let pending = agreement("n1", "Engagement letter", AgreementPhase::Onboarding);
        let html = render_page(ProjectDetailView {
            notations: vec![pending.clone()],
            ..ProjectDetailView::default()
        });
        assert!(html.contains("Signed"), "{html}");
        assert!(!html.contains("/documents/signed"), "{html}");

        let html = render_page(ProjectDetailView {
            notations: vec![NotationRow {
                signed_copy_ready: true,
                ..pending
            }],
            ..ProjectDetailView::default()
        });
        assert!(
            html.contains(r#"href="/portal/notations/n1/documents/signed""#),
            "{html}"
        );
    }

    #[test]
    fn obsolete_form_class_names_are_gone() {
        let source = include_str!("portal_project_detail.rs")
            .split("mod render_tests")
            .next()
            .expect("page source before tests");
        assert!(!source.contains("portal-form"));
        assert!(!source.contains("testimonial-form"));
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::{
        agreement_phase, notation_kind_visible_to_lens, notation_status_label, AgreementPhase,
        COUNTERSIGNATURE_LABEL, DECLINED_LABEL, EXPIRED_LABEL, VOIDED_LABEL,
    };

    use store::signatures::SignatureState;

    /// A partly paid invoice tells the client what is paid and what remains. A payment the lawyer kept internal
    /// withholds the figures from the client and leaves them for the lawyer.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_partly_paid_invoice_names_its_balance_unless_a_payment_is_internal() {
        use crate::people::ViewerRole;
        use store::matter_invoices::{
            record, record_payment, NewPayment, NewRecord, Source, Status,
        };
        use store::test_support::{
            seed_firm_with_new_brand, seed_project_on_firm, uninitialized_store, with_postgres,
        };

        with_postgres(async {
            let db = uninitialized_store();
            let (firm, _) = seed_firm_with_new_brand(&db, "invoice-balance").await;
            let project = seed_project_on_firm(&db, Some(firm), "Invoice balance").await;
            for (reference, payment, debit) in [
                ("untouched", None, None),
                ("partial", Some((40_000, true)), None),
                ("internal", Some((40_000, false)), None),
                ("settled", Some((111_100, true)), None),
                ("clearing", None, Some(111_100)),
                ("part clearing", Some((40_000, true)), Some(20_000)),
                ("rest clearing", Some((40_000, false)), Some(71_100)),
                ("internal part", Some((40_000, false)), Some(20_000)),
            ] {
                let input = NewRecord {
                    source: Source::Check,
                    external_id: format!("check-{reference}"),
                    amount_cents: 111_100,
                    currency: "USD".into(),
                    status: Status::Sent,
                    reference: Some(reference.into()),
                    issued_on: None,
                    due_on: None,
                    payer: None,
                    memo: None,
                    client_visible: true,
                    receipt_document_id: None,
                };
                let invoice = record(project.id, None, &input).await.unwrap();
                if let Some((amount_cents, client_visible)) = payment {
                    let payment = NewPayment {
                        amount_cents,
                        received_on: chrono::Utc::now().date_naive(),
                        source: Source::Check,
                        external_id: None,
                        payer: None,
                        memo: None,
                        client_visible,
                    };
                    record_payment(project.id, invoice.id, None, &payment)
                        .await
                        .unwrap();
                }
                if let Some(amount_cents) = debit {
                    let seen = store::invoice_debits::Observation {
                        charge_id: &format!("py_{}", reference.replace(' ', "_")),
                        amount_cents,
                        state: store::invoice_debits::DebitState::Clearing,
                        started_at: chrono::Utc::now(),
                    };
                    store::invoice_debits::observe(invoice.id, &seen)
                        .await
                        .unwrap();
                }
            }
            let shown = "$400.00 paid · $711.00 remaining";
            let rest = "$400.00 paid · $711.00 processing";
            for (role, client_lens, internal, rest) in [
                (ViewerRole::Client, true, "", "$711.00 processing"),
                (ViewerRole::Lawyer, false, shown, rest),
            ] {
                let views = crate::workspace_agenda::server_harness::serve(
                    role,
                    None,
                    "",
                    db.clone(),
                    super::invoice_views(&db, project.id, &project.code, client_lens, false),
                )
                .await
                .unwrap();
                let part = "$400.00 paid · $200.00 processing · $511.00 remaining";
                for (reference, status, balance) in [
                    ("untouched", "Due", ""),
                    ("partial", "Due", shown),
                    ("internal", "Due", internal),
                    ("settled", "Paid", ""),
                    ("clearing", "Processing", "$1,111.00 processing"),
                    ("part clearing", "Due", part),
                    ("rest clearing", "Processing", rest),
                    (
                        "internal part",
                        "Due",
                        if client_lens {
                            "$200.00 processing"
                        } else {
                            part
                        },
                    ),
                ] {
                    let view = views
                        .iter()
                        .find(|view| view.reference == reference)
                        .unwrap();
                    assert_eq!(view.status, status, "{reference}");
                    assert_eq!(
                        view.balance, balance,
                        "{reference}, client lens {client_lens}"
                    );
                }
            }
        })
        .await;
    }

    #[test]
    fn a_notation_kind_picks_its_agreement_phase() {
        assert_eq!(
            agreement_phase(Some("onboarding")),
            AgreementPhase::Onboarding
        );
        assert_eq!(
            agreement_phase(Some("offboarding")),
            AgreementPhase::Offboarding
        );
        assert_eq!(agreement_phase(Some("agreement")), AgreementPhase::Other);
        assert_eq!(agreement_phase(None), AgreementPhase::Other);
    }

    #[test]
    fn client_portal_listing_hides_trial_prep_notations() {
        assert!(!notation_kind_visible_to_lens(Some("trial_prep"), false));
        assert!(notation_kind_visible_to_lens(Some("trial_prep"), true));
        assert!(notation_kind_visible_to_lens(Some("agreement"), false));
    }

    #[test]
    fn workflow_states_use_client_facing_status_phrases() {
        assert_eq!(
            notation_status_label("lawyer_review", None, false, false, false),
            "The firm is reviewing"
        );
        assert_eq!(
            notation_status_label("END", None, false, true, false),
            "Closed"
        );
        assert_eq!(
            notation_status_label("lawyer_review__for_trustee", None, false, false, false,),
            "The firm is reviewing"
        );
        assert_eq!(
            notation_status_label("unknown__state", None, false, false, false),
            "In progress"
        );
    }

    /// Signature evidence, not workflow state, decides the label — with
    /// `state` and `rendered_ready` held fixed, only flipping evidence flips
    /// the label (ENG-421, covering test 1 & 2: an unsigned notation never
    /// gets the signed label, a signed one always does).
    #[test]
    fn signature_evidence_alone_changes_the_label() {
        let unsigned = notation_status_label(
            "sent_for_signature__pending",
            Some(SignatureState::Requested),
            false,
            true,
            false,
        );
        let signed = notation_status_label(
            "sent_for_signature__pending",
            Some(SignatureState::Completed),
            true,
            true,
            false,
        );
        assert_ne!(unsigned, signed);
    }

    /// Once there is signature evidence, the label does not depend on the
    /// workflow state or whether a rendered draft exists — evidence is the
    /// one thing that can assert execution.
    #[test]
    fn signature_evidence_produces_the_same_label_regardless_of_workflow_state() {
        let via_pending = notation_status_label(
            "sent_for_signature__pending",
            Some(SignatureState::Completed),
            true,
            true,
            false,
        );
        let via_end =
            notation_status_label("END", Some(SignatureState::Completed), true, true, false);
        let via_no_render =
            notation_status_label("BEGIN", Some(SignatureState::Completed), true, false, false);
        assert_eq!(via_pending, via_end);
        assert_eq!(via_pending, via_no_render);
    }

    /// A declined, voided, or expired envelope (which the esignature
    /// webhook leaves at the terminal `END` state without ever stamping
    /// `signed_at`) reads correctly — not merely distinctly — as told to a
    /// client: each names who ended it (the signer, the firm, or the
    /// clock) and points them to the firm, never asserting that a signing
    /// action still exists (ENG-558; ENG-421 covering test 3 for the
    /// distinctness half).
    #[test]
    fn a_dead_envelope_reads_its_own_copy_with_no_signing_action_implied() {
        let outstanding = notation_status_label(
            "sent_for_signature__pending",
            Some(SignatureState::Requested),
            false,
            true,
            false,
        );
        let signed =
            notation_status_label("END", Some(SignatureState::Completed), true, true, false);
        for (state, copy) in [
            (SignatureState::Declined, DECLINED_LABEL),
            (SignatureState::Voided, VOIDED_LABEL),
            (SignatureState::Expired, EXPIRED_LABEL),
        ] {
            let declined = notation_status_label("END", Some(state), false, true, false);
            assert_eq!(
                declined, copy,
                "{state:?} must read its own copy verbatim, not merely something distinct"
            );
            assert_ne!(outstanding, declined);
            assert_ne!(declined, signed);
        }
    }

    /// The countersignature-window copy is correct and covered directly,
    /// even though no caller can produce its precondition today — see the
    /// doc comment on `notation_status_label` for why `awaiting_countersignature`
    /// is always `false` from `notation_rows`.
    #[test]
    fn the_countersignature_window_copy_never_claims_the_client_still_owes_a_signature() {
        let label = notation_status_label(
            "sent_for_signature__pending",
            Some(SignatureState::Requested),
            false,
            true,
            true,
        );
        assert_eq!(label, COUNTERSIGNATURE_LABEL);
    }
}
