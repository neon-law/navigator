//! Signature-provider seam for the retainer-intake workflow.
//!
//! Step 3 of the workflow sends the rendered retainer out for
//! external signature. Google Workspace eSignature has no public
//! API today, so the workflow targets this small trait rather than
//! a concrete vendor.
//!
//! Which provider runs is a boot decision, not an accident of the
//! environment: [`SignatureProviderKind::from_env`] reads
//! `NAVIGATOR_SIGNATURE_PROVIDER` — `fake` or `docusign`, nothing else,
//! no implicit default. Unset or misspelled refuses to boot (naming the
//! two accepted values), and `fake` refuses to boot in a production
//! environment, so a demo can never pass for the real thing. The
//! [`FakeSignatureProvider`] is what dev and tests use — it closes the
//! whole loop locally: it records every call so tests can assert the
//! step fired with the right inputs, envelopes persist to disk, anchors
//! are validated against the prepared PDF's text, each recipient signs
//! a real local page, and completion is delivered as a
//! DocuSign-Connect-shaped HMAC-signed webhook.
//!
//! Production plugs in a real provider behind the same trait — no
//! changes to the workflow or handler. [`DocuSignSignatureProvider`] is
//! the shipped concrete impl: it POSTs an envelope-create request to
//! the DocuSign eSignature REST API and returns the `envelopeId` as the
//! [`SignatureRequestId`]. The provider's later "completed" callback is
//! received by [`crate::esignature_webhook`], which resolves the
//! envelope id back to a notation and signals `signature_received`.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use uuid::Uuid;

use async_trait::async_trait;
use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

use crate::docusign_auth::DocuSignJwtAuth;

/// The one environment value that selects the signature provider. There
/// is no default: an unset value fails boot, so no "send for signature"
/// button can look real while writing fake envelopes.
pub const SIGNATURE_PROVIDER_ENV: &str = "NAVIGATOR_SIGNATURE_PROVIDER";

/// Why a signature provider could not be selected at boot. Every
/// variant names the fix: the accepted values (and, for `fake` in
/// production, why it can never be the answer there).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SignatureProviderSelectionError {
    #[error(
        "{SIGNATURE_PROVIDER_ENV} is not set — the signature provider must be selected \
         explicitly: set `fake` for the local signature loop or `docusign` for DocuSign \
         eSignature (docs/docusign-esignature.md)"
    )]
    Unset,
    #[error(
        "{SIGNATURE_PROVIDER_ENV} must be `fake` or `docusign`, got `{0}` — there is no \
         implicit default (docs/docusign-esignature.md)"
    )]
    Unknown(String),
    #[error(
        "{SIGNATURE_PROVIDER_ENV}=fake refuses to boot in a production environment — the \
         fake provider creates envelopes with no legal weight; production must select \
         `docusign`"
    )]
    FakeInProduction,
}

/// Which [`SignatureProvider`] implementation this boot runs. Selected
/// once, at boot, from [`SIGNATURE_PROVIDER_ENV`]; there is no default
/// and no fallback — a missing or unknown value is a boot error, and the
/// fake refuses a production environment outright.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureProviderKind {
    /// The local signature loop: envelopes on disk, local sign pages,
    /// Connect-shaped HMAC webhooks. Dev and CI only — never production.
    Fake,
    /// The real DocuSign eSignature REST API.
    DocuSign,
}

impl SignatureProviderKind {
    /// Read [`SIGNATURE_PROVIDER_ENV`] from the process environment.
    ///
    /// # Errors
    ///
    /// Unset or unknown values, and `fake` under a production
    /// [`store::config::DeploymentEnvironment`], all refuse to boot.
    pub fn from_env() -> Result<Self, SignatureProviderSelectionError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Selection over an injectable lookup so tests never touch the
    /// process environment. The production-profile check mirrors
    /// `enforce_deployment_invariants` (which runs earlier in the same
    /// boot): an unset `NAVIGATOR_ENVIRONMENT` means production, so
    /// `fake` there refuses too.
    ///
    /// # Errors
    ///
    /// See [`SignatureProviderSelectionError`] — every refusal names the
    /// accepted values or the production invariant.
    pub fn from_lookup<F: Fn(&str) -> Option<String>>(
        get: F,
    ) -> Result<Self, SignatureProviderSelectionError> {
        // An empty value is as good as unset — a blank line in an env
        // file must not masquerade as a selection.
        let Some(value) = get(SIGNATURE_PROVIDER_ENV).filter(|v| !v.is_empty()) else {
            return Err(SignatureProviderSelectionError::Unset);
        };
        match value.as_str() {
            "fake" => {
                let environment = store::config::DeploymentEnvironment::from_lookup(get)
                    .map_err(|_| SignatureProviderSelectionError::FakeInProduction)?;
                if environment == store::config::DeploymentEnvironment::Production {
                    return Err(SignatureProviderSelectionError::FakeInProduction);
                }
                Ok(Self::Fake)
            }
            "docusign" => Ok(Self::DocuSign),
            other => Err(SignatureProviderSelectionError::Unknown(other.to_string())),
        }
    }
}

/// Opaque identifier returned by the signature provider for a sent
/// document. Used to correlate webhook callbacks later.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureRequestId(pub String);

/// The executed document set for a completed signature request: the
/// signed PDF (all signatures applied) and the Certificate of
/// Completion — the ESIGN evidentiary record of who signed, when, and
/// from where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedDocuments {
    pub signed_pdf: Vec<u8>,
    pub certificate_pdf: Vec<u8>,
}

/// One captured `send_for_signature` invocation. Tests assert on
/// the contents of [`FakeSignatureProvider::calls`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignatureCall {
    pub notation_id: Uuid,
    pub pdf_bytes_len: usize,
    /// The manifest the step asked us to place — so tests can assert
    /// the right anchors/recipients threaded through.
    pub manifest: SignatureManifest,
    /// The mode the call arrived with — a draft prepare and a send are
    /// distinguishable after the fact.
    pub mode: SendMode,
}

/// How the envelope is created: dispatched to the signers now, or held
/// as a draft the provider promotes on a later send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendMode {
    /// Create and dispatch the envelope — the signers are notified.
    Send,
    /// Create the envelope as a draft without dispatching it. Validation
    /// runs identically on both modes — a draft with a missing anchor is
    /// refused before anything is written — and a later
    /// [`SendMode::Send`] promotes the prepared envelope instead of
    /// creating a second one.
    Prepare,
}

/// The kind of signature field an anchor expands into — each maps to a
/// distinct DocuSign tab collection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SignatureFieldKind {
    Signature,
    Initials,
    Date,
}

impl SignatureFieldKind {
    /// Every recognized field kind, in placement order.
    pub const ALL: [SignatureFieldKind; 3] = [
        SignatureFieldKind::Signature,
        SignatureFieldKind::Initials,
        SignatureFieldKind::Date,
    ];

    /// DocuSign's tab-collection key for this kind.
    #[must_use]
    pub fn tabs_key(self) -> &'static str {
        match self {
            SignatureFieldKind::Signature => "signHereTabs",
            SignatureFieldKind::Initials => "initialHereTabs",
            SignatureFieldKind::Date => "dateSignedTabs",
        }
    }

    /// The width of the signing line the renderer draws for this kind, as
    /// a Typst length. The anchor text sits inside that line, so the tab
    /// DocuSign drops at [`ANCHOR_Y_OFFSET_PX`] lands on it.
    #[must_use]
    pub fn line_width(self) -> &'static str {
        match self {
            SignatureFieldKind::Signature => "3in",
            SignatureFieldKind::Initials => "1in",
            SignatureFieldKind::Date => "2in",
        }
    }
}

/// How far DocuSign moves a tab from its anchor's baseline, in pixels.
/// The anchor is 4pt white text inside a 1.4em signing line
/// (`signature_render`); a negative offset lifts the tab onto that line.
pub const ANCHOR_Y_OFFSET_PX: i32 = -6;

/// One anchored DocuSign tab, in the eSignature REST shape. Whole-word
/// matching keeps `…-1` from also placing a tab on `…-10`; a missing
/// anchor fails the envelope rather than silently dropping the field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnchorTab {
    pub anchor_string: String,
    pub anchor_units: String,
    pub anchor_y_offset: String,
    pub anchor_match_whole_word: String,
    pub anchor_ignore_if_not_present: String,
}

impl AnchorTab {
    /// The tab for one declared field's anchor.
    #[must_use]
    pub fn for_anchor(anchor: &str) -> Self {
        Self {
            anchor_string: anchor.to_owned(),
            anchor_units: "pixels".to_owned(),
            anchor_y_offset: ANCHOR_Y_OFFSET_PX.to_string(),
            anchor_match_whole_word: "true".to_owned(),
            anchor_ignore_if_not_present: "false".to_owned(),
        }
    }
}

/// One person who signs the document, with their routing position.
/// Identities are resolved by the caller (the respondent Person, the
/// attorney of record, or `person__<role>` for any other declared
/// signer) — the provider never hardcodes who a role is. `routing_order`
/// is load-bearing: recipients sign in the template's `signers:`
/// declaration order (default client then firm).
///
/// `client_user_id`, when set, makes the recipient **captive** (embedded):
/// DocuSign does NOT email them a signing link; instead the app requests
/// a short-lived signing URL via [`SignatureProvider::create_recipient_view`]
/// and shows it inside Neon Law Navigator. The same id must be replayed on the
/// recipient-view request, so it is the caller's stable handle for this
/// signer (we key it on the notation). `None` keeps the recipient
/// non-captive — DocuSign emails them the usual link (the firm
/// countersignature path).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureRecipient {
    pub role: String,
    pub email: String,
    pub name: String,
    pub routing_order: u32,
    #[serde(default)]
    pub client_user_id: Option<String>,
}

/// One typed field anchored into the document text, bound to the role
/// that fills it. `anchor` is the exact string the renderer emitted as
/// invisible text in the PDF (see `signature_render`, added in step 2b).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureField {
    pub recipient_role: String,
    pub kind: SignatureFieldKind,
    pub anchor: String,
}

/// The full placement plan for one envelope: who signs (recipients) and
/// what typed fields anchor onto the document (fields). Empty means
/// "no anchored signing plan" — the provider falls back to its single
/// configured recipient with no tabs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignatureManifest {
    pub recipients: Vec<SignatureRecipient>,
    pub fields: Vec<SignatureField>,
}

impl SignatureManifest {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.recipients.is_empty()
    }
}

/// The inputs for an embedded-signing URL request. The
/// `email`/`name`/`client_user_id` triple must exactly match a captive
/// recipient created on the envelope (see [`SignatureRecipient::client_user_id`]) —
/// DocuSign resolves the recipient from those, then issues a one-shot
/// URL that redirects the browser to `return_url` once signing finishes
/// (or is declined / times out).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecipientView {
    pub return_url: String,
    pub email: String,
    pub name: String,
    pub client_user_id: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SignatureError {
    #[error("Verify the client's personal email on their Person record and in the document before preparing the envelope.")]
    ClientIdentity,
    #[error("provider error: {0}")]
    Provider(String),
    #[error("Firm DocuSign connection unavailable: {0}")]
    Connection(String),
    #[error("DocuSign authentication failed: {0}")]
    Authentication(String),
    #[error("The DocuSign endpoint could not be reached.")]
    Unreachable,
    /// A missing `nlsig-` anchor, or an unreadable prepared PDF. Refused
    /// before anything is sent or persisted — a document that goes out
    /// without its declared fields is a silently unsigned page.
    #[error("anchor validation failed: {0}")]
    AnchorValidation(String),
    /// A declared field no declared recipient signs. Refused at prepare,
    /// like a missing anchor: an anchor present in the PDF's text that
    /// binds to no recipient's tabs is a silently unsigned field — every
    /// provider would send it and no signer would place it.
    #[error("tab preparation failed: {0}")]
    TabValidation(String),
    #[error("The Firm signer must match the Project’s lawyer DRI or the configured signing lawyer when no DRI is assigned.")]
    FirmSigner,
    #[error("The onboarding draft does not have the required client message.")]
    OnboardingMessage,
}

pub(crate) const ONBOARDING_EMAIL_BLURB: &str =
    "Please sign the onboarding retainer in order for us to represent you.";
const ONBOARDING_EMAIL_SUBJECT: &str = "Onboarding retainer for signature";

pub use store::project_envelopes::{ExternalEnvelope, ExternalSigner};

pub struct SenderEnvelopeStatus {
    pub state: String,
    pub sent_at: Option<String>,
    pub signers: Vec<ExternalSigner>,
}

#[async_trait]
pub trait SignatureProvider: Send + Sync {
    /// Resolve a real provider before making any requests for a Project.
    /// Local providers already operate inside an isolated test environment.
    async fn for_project(
        &self,
        _db: &store::application_store::ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Option<DocuSignSignatureProvider>, SignatureError> {
        Ok(None)
    }

    /// Resolve a configured Firm account for account-level reconciliation.
    async fn for_firm(
        &self,
        _db: &store::application_store::ApplicationStore,
        _firm: Uuid,
    ) -> Result<Option<DocuSignSignatureProvider>, SignatureError> {
        Ok(None)
    }

    /// Verify the raw Connect delivery and return the bound account.
    async fn verify_firm_connect(
        &self,
        _db: &store::application_store::ApplicationStore,
        _firm: Uuid,
        _signature: &str,
        _body: &[u8],
    ) -> Option<Uuid> {
        None
    }

    fn supports_firm_connect(&self) -> bool {
        false
    }

    /// The Firm account used by this resolved provider for envelope operations.
    fn account_uuid(&self) -> Option<Uuid> {
        None
    }

    /// Whether signature requests leave the test or demo provider.
    fn delivers_live_signatures(&self) -> bool {
        false
    }

    /// Read an existing envelope without modifying it at the provider.
    async fn read_external_envelope(&self, _id: Uuid) -> Result<ExternalEnvelope, SignatureError> {
        Err(SignatureError::Provider(
            "DocuSign envelope adoption is unavailable".into(),
        ))
    }

    /// Read the delivery state of the recorded envelope after a sender view returns.
    async fn sender_envelope_status(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<SenderEnvelopeStatus, SignatureError> {
        let id = Uuid::parse_str(&request_id.0)
            .map_err(|_| SignatureError::Provider("Invalid DocuSign envelope ID".into()))?;
        let envelope = self.read_external_envelope(id).await?;
        Ok(SenderEnvelopeStatus {
            state: envelope.status,
            sent_at: envelope.sent_date_time.map(|sent| sent.to_rfc3339()),
            signers: envelope.signers,
        })
    }

    /// Submit the rendered retainer PDF for the given notation, placing
    /// the fields described by `manifest`. Returns a provider-issued id
    /// correlating future events. `mode` decides what the provider does
    /// with the accepted envelope: [`SendMode::Send`] dispatches it to the
    /// signers; [`SendMode::Prepare`] holds it as a draft the provider can
    /// promote later — a re-send with [`SendMode::Send`] dispatches the
    /// prepared envelope instead of creating a second one.
    async fn send_for_signature(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        manifest: &SignatureManifest,
        mode: SendMode,
    ) -> Result<SignatureRequestId, SignatureError>;

    fn configured_signer(&self) -> Option<(&str, &str)> {
        None
    }

    async fn prepare_onboarding(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        manifest: &SignatureManifest,
    ) -> Result<SignatureRequestId, SignatureError> {
        self.send_for_signature(notation_id, pdf, manifest, SendMode::Prepare)
            .await
    }

    async fn verify_notation_draft(
        &self,
        _request_id: &SignatureRequestId,
        firm: Option<&SignatureRecipient>,
        onboarding: bool,
    ) -> Result<(), SignatureError> {
        match (firm, onboarding) {
            (_, true) => Err(SignatureError::OnboardingMessage),
            (Some(_), false) => Err(SignatureError::FirmSigner),
            (None, false) => Ok(()),
        }
    }

    async fn dispatch_notation_draft(
        &self,
        request_id: &SignatureRequestId,
        firm: Option<&SignatureRecipient>,
        onboarding: bool,
    ) -> Result<(), SignatureError> {
        self.verify_notation_draft(request_id, firm, onboarding)
            .await?;
        self.dispatch_prepared(request_id).await
    }

    async fn notation_signers(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<Vec<ExternalSigner>, SignatureError> {
        let id = Uuid::parse_str(&request_id.0)
            .map_err(|_| SignatureError::Provider("Invalid DocuSign envelope ID".into()))?;
        Ok(self.read_external_envelope(id).await?.signers)
    }

    /// Dispatch a recorded draft, or confirm it has already been sent.
    async fn dispatch_prepared(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<(), SignatureError>;

    /// Request a short-lived, single-use **recipient-view URL** for a captive
    /// recipient of an already-created envelope. DocuSign suppresses the
    /// signing email for a captive recipient, so this URL is the only way in:
    /// Navigator redirects the signer to it and the ceremony happens on the
    /// provider's own site. Only valid for recipients sent with a
    /// `client_user_id`; the URL expires in minutes.
    async fn create_recipient_view(
        &self,
        request_id: &SignatureRequestId,
        view: &RecipientView,
    ) -> Result<String, SignatureError>;

    /// Request the **sender-view URL** for an already-created envelope: the
    /// page where the *sender* watches the envelope — its status, every
    /// recipient's signing state, and (for the fake provider) what the
    /// webhook delivery did. The sender-side observability seam: without
    /// it the sender learns an envelope's state only from the completion
    /// webhook, or not at all. Unlike the recipient view this is not tied
    /// to a captive recipient — any sent envelope has a sender view.
    async fn create_sender_view(
        &self,
        request_id: &SignatureRequestId,
        return_url: &str,
    ) -> Result<String, SignatureError>;

    /// Fetch the executed document set for a completed request — the
    /// signed PDF and the Certificate of Completion. Called on the
    /// completion webhook so the ESIGN record is archived to storage.
    async fn fetch_completed_documents(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<CompletedDocuments, SignatureError>;
}

/// Lifecycle of one fake envelope. The JSON on disk is the envelope's
/// last true state: every state transition rewrites it, so a test that
/// kills the loop mid-way can assert on exactly what happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EnvelopeStatus {
    /// Held as a draft: accepted and persisted, never shown to a signer.
    /// A later send with [`SendMode::Send`] promotes it.
    Prepared,
    /// `send_for_signature` dispatched it. Anchors validated, PDF stored.
    Sent,
    /// Every recipient signed; completed documents exist on disk.
    Completed,
}

impl std::fmt::Display for EnvelopeStatus {
    /// The wire label the Connect payload and error messages carry —
    /// identical to the serde kebab-case representation.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Prepared => "prepared",
            Self::Sent => "sent",
            Self::Completed => "completed",
        })
    }
}

/// One persisted fake envelope — the durable record of a
/// `send_for_signature` call. Serialized as JSON at
/// `<root>/<envelope id>.json` under the provider's root directory, so
/// the loop's later steps (sign page, webhook, filed documents) read the
/// exact bytes the sender approved rather than anything held in memory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FakeEnvelope {
    pub id: String,
    pub notation_id: Uuid,
    pub status: EnvelopeStatus,
    pub recipients: Vec<SignatureRecipient>,
    pub fields: Vec<SignatureField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email_blurb: Option<String>,
    /// The prepared PDF, base64-encoded. Anchors were validated against
    /// this text before the envelope was accepted.
    pub pdf_base64: String,
    /// RFC 3339 timestamp when the provider created the envelope.
    pub created_at: String,
    /// RFC 3339 timestamp when the provider dispatched the envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_at: Option<String>,
    /// Recipients who have signed, in signing order. A recipient appears
    /// at most once — `sign` is idempotent per email.
    #[serde(default)]
    pub signed: Vec<SignedBy>,
    /// Outcome of the last webhook delivery attempt: `None` when no
    /// delivery is configured or none has run yet, otherwise
    /// `delivered` or `failed: <why>`. A failed delivery never rolls the
    /// envelope back — it stays in its last true state.
    #[serde(default)]
    pub webhook_status: Option<String>,
}

/// One recipient's signature on a fake envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignedBy {
    /// The signer's email, as the manifest declared it.
    pub email: String,
    /// RFC 3339 timestamp of the signature.
    pub at: String,
}

impl FakeEnvelope {
    /// The prepared PDF, decoded.
    ///
    /// # Errors
    ///
    /// [`SignatureError::Provider`] when the stored base64 does not
    /// decode — a corrupted store, not a corrupt envelope.
    pub fn pdf_bytes(&self) -> Result<Vec<u8>, SignatureError> {
        Engine::decode(&base64::engine::general_purpose::STANDARD, &self.pdf_base64)
            .map_err(|e| SignatureError::Provider(format!("stored pdf does not decode: {e}")))
    }
}

/// The prepared PDF's anchors must be exactly the declared fields' anchors,
/// each once. The renderer expands placeholders to invisible white
/// `nlsig-…` words (`signature_render::anchor_string`), so:
///
/// - a declared anchor absent from the text layer is a field no signer
///   would see — a silently unsigned page;
/// - an anchor printed twice gets two tabs;
/// - an `nlsig-` word no field declares means the PDF was rendered from a
///   different body than the manifest, so every tab position is suspect.
///
/// Each is a hard error, before anything is sent or persisted. Words are
/// read whole through [`pdf::passage::tokens`], so `…-1` never counts
/// inside `…-10`; it reads each font's `/ToUnicode` CMap, since Typst's
/// subset fonts carry glyph ids a naive extractor sees as mojibake.
///
/// # Errors
///
/// [`SignatureError::AnchorValidation`] when the PDF's text layer
/// cannot be read or the anchors differ from the declared fields.
pub fn validate_anchors(pdf_bytes: &[u8], fields: &[SignatureField]) -> Result<(), SignatureError> {
    // No declared field places no tab, so nothing on the page can be misplaced.
    if fields.is_empty() {
        return Ok(());
    }
    let printed =
        pdf::passage::tokens(pdf_bytes, word::paper::SIGNATURE_ANCHOR_PREFIX).map_err(|e| {
            SignatureError::AnchorValidation(format!("reading the prepared PDF's text: {e}"))
        })?;
    let mut counts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for token in &printed {
        *counts.entry(token.text.as_str()).or_default() += 1;
    }
    let mut problems: Vec<String> = Vec::new();
    for field in fields {
        match counts.remove(field.anchor.as_str()).unwrap_or(0) {
            1 => {}
            n => problems.push(format!("{} (found {n} occurrences)", field.anchor)),
        }
    }
    problems.extend(
        counts
            .keys()
            .map(|anchor| format!("{anchor} (printed but declared by no field)")),
    );
    if problems.is_empty() {
        return Ok(());
    }
    Err(SignatureError::AnchorValidation(format!(
        "the prepared PDF's anchors do not match the declared fields: {}",
        problems.join(", ")
    )))
}

/// One signer's prepared tabs: the recipient exactly as the manifest
/// declared them, plus the DocuSign `tabs` object their anchored fields
/// group into (`None` when the recipient anchors no fields — the signer
/// JSON then simply omits `tabs`).
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedSigner {
    pub recipient: SignatureRecipient,
    pub tabs: Option<serde_json::Value>,
}

/// The prepare-time, per-signer tab plan: every declared field bound to
/// the recipient that signs it, recipients in routing order. Both
/// providers build their envelope from this — the fake's sign pages and
/// DocuSign's signer JSON are two projections of one plan, so a field
/// can bind on one path and vanish on the other.
#[derive(Debug, Clone, PartialEq)]
pub struct PreparedTabs {
    pub signers: Vec<PreparedSigner>,
}

impl PreparedTabs {
    /// True when the manifest declared no recipients — the single
    /// configured-signer fallback (no anchored signing plan).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.signers.is_empty()
    }
}

/// Bind every declared field to a declared recipient and group the
/// fields per signer under their [`SignatureFieldKind::tabs_key`] tab
/// collection, recipients in routing order, kinds in placement order.
///
/// A field whose `recipient_role` names no recipient is a hard error —
/// the anchor would pass text validation and still be placed by no one.
///
/// # Errors
///
/// [`SignatureError::TabValidation`] when a declared field binds to no
/// declared recipient; the error names every orphaned anchor and role.
pub fn prepare_tabs(manifest: &SignatureManifest) -> Result<PreparedTabs, SignatureError> {
    let orphans: Vec<String> = manifest
        .fields
        .iter()
        .filter(|f| {
            !manifest
                .recipients
                .iter()
                .any(|r| r.role == f.recipient_role)
        })
        .map(|f| format!("{} (role `{}`)", f.anchor, f.recipient_role))
        .collect();
    if !orphans.is_empty() {
        return Err(SignatureError::TabValidation(format!(
            "declared fields name no declared recipient — no signer would place them: {}",
            orphans.join(", ")
        )));
    }
    let signers = manifest
        .recipients
        .iter()
        .map(|r| PreparedSigner {
            recipient: r.clone(),
            tabs: tabs_object(&r.role, &manifest.fields),
        })
        .collect();
    Ok(PreparedTabs { signers })
}

/// The full prepare both providers run before an envelope is accepted:
/// every declared anchor must be present in the prepared PDF's text
/// ([`validate_anchors`]) and every declared field must bind to a
/// declared recipient ([`prepare_tabs`]). Either failure refuses the
/// send before anything is persisted or POSTed.
///
/// # Errors
///
/// [`SignatureError::AnchorValidation`] or [`SignatureError::TabValidation`].
pub fn prepare_envelope(
    pdf_bytes: &[u8],
    manifest: &SignatureManifest,
) -> Result<PreparedTabs, SignatureError> {
    validate_anchors(pdf_bytes, &manifest.fields)?;
    prepare_tabs(manifest)
}

/// The DocuSign `tabs` object for one recipient `role`: every anchored
/// field of that role, grouped under its tab-collection key. `None`
/// when the role anchors no fields, so the signer JSON simply omits
/// `tabs`.
fn tabs_object(role: &str, fields: &[SignatureField]) -> Option<serde_json::Value> {
    let mut tabs = serde_json::Map::new();
    for kind in SignatureFieldKind::ALL {
        let placed: Vec<serde_json::Value> = fields
            .iter()
            .filter(|f| f.recipient_role == role && f.kind == kind)
            .map(|f| serde_json::json!(AnchorTab::for_anchor(&f.anchor)))
            .collect();
        if !placed.is_empty() {
            tabs.insert(
                kind.tabs_key().to_string(),
                serde_json::Value::Array(placed),
            );
        }
    }
    (!tabs.is_empty()).then_some(serde_json::Value::Object(tabs))
}

/// The fake provider — what dev, KIND, and tests run. It closes the
/// whole loop locally without any DocuSign account:
///
/// - envelopes persist as durable JSON under its root directory
///   (`FakeSignatureProvider::from_dev_dir` → `~/.navigator/fake-signature`,
///   overridable with `NAVIGATOR_FAKE_SIGNATURE_DIR`),
/// - anchors are validated against the prepared PDF's text before an
///   envelope is accepted ([`validate_anchors`]),
/// - each recipient gets a real local sign page, and completion is
///   delivered as a DocuSign-Connect-shaped HMAC-signed webhook.
///
/// Tests construct it directly — `new()` for an isolated throwaway root,
/// `new_in` to name one — never through the environment.
pub struct FakeSignatureProvider {
    calls: Mutex<Vec<SignatureCall>>,
    recipient_views: Mutex<Vec<RecipientView>>,
    root: PathBuf,
    /// Where completion webhooks go, when configured. Tests and the local
    /// loop point this at the portal's own esignature webhook route; the
    /// delivery is HMAC-signed with the same scheme
    /// [`crate::esignature_webhook`] verifies fail-closed.
    webhook: Option<WebhookTarget>,
    /// The base URL the dev server serves this fake's sign pages from
    /// (`http://127.0.0.1:{port}/fake-signature`, wired by `hosting`).
    /// Set, `create_recipient_view` hands back a URL a browser can open;
    /// unset — direct construction in tests — it hands back the page's
    /// `file://` path.
    signing_base_url: Option<String>,
    /// Failures this fake produces on purpose, before any incidental
    /// network error could. Default: none armed.
    faults: Faults,
}

/// Where and how the fake delivers DocuSign-Connect-shaped webhooks.
#[derive(Debug, Clone)]
pub struct WebhookTarget {
    /// Full URL of the receiver, path secret included.
    pub url: String,
    /// HMAC-SHA256 key; the receiver's `esignature_hmac_key`.
    pub hmac_key: Vec<u8>,
}

/// A failure the fake is told to produce on purpose, so tests assert the
/// recovery paths, not just the sunny one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// `send_for_signature` refuses before anything is validated, written,
    /// or recorded — nothing half-sent exists to resume from.
    Send,
    /// `create_recipient_view` refuses; the envelope on disk is untouched.
    View,
    /// Completion webhook delivery fails after the durable write: the
    /// envelope is `completed` on disk with the delivery failure recorded,
    /// and the loop recovers by reading completion from the provider.
    Webhook,
}

/// The set of [`Fault`]s a fake carries. Default: none armed.
#[derive(Debug, Clone, Copy, Default)]
pub struct Faults {
    send: bool,
    view: bool,
    webhook: bool,
}

impl Faults {
    /// Arm exactly the faults in `faults`.
    #[must_use]
    pub fn inject(faults: &[Fault]) -> Self {
        let mut armed = Self::default();
        for fault in faults {
            match fault {
                Fault::Send => armed.send = true,
                Fault::View => armed.view = true,
                Fault::Webhook => armed.webhook = true,
            }
        }
        armed
    }

    fn armed(self, fault: Fault) -> bool {
        match fault {
            Fault::Send => self.send,
            Fault::View => self.view,
            Fault::Webhook => self.webhook,
        }
    }
}

/// A path- and URL-safe slug for a recipient's sign page: every
/// non-alphanumeric byte collapses to `-`, so the page's file name can
/// never traverse out of the fake's directory and the URL the signer
/// opens maps one-to-one onto the file. Idempotent, so the dev sign-page
/// route can slug an incoming segment again and land on the same file.
pub(crate) fn recipient_slug(email: &str) -> String {
    email
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// Escape a dynamic value into the fake provider's HTML pages. The sign
/// and sender pages interpolate names, emails, and return URLs that came
/// from records and request parameters, so every value goes through this
/// before it touches markup.
pub(crate) fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

impl FakeSignatureProvider {
    /// A fake whose envelopes persist under a fresh throwaway directory.
    /// For tests that do not care where envelopes land.
    #[must_use]
    pub fn new() -> Self {
        Self::new_in(
            std::env::temp_dir().join(format!("navigator-fake-signature-{}", Uuid::new_v4())),
        )
    }

    /// A fake persisting under `root` — the explicit constructor.
    #[must_use]
    pub fn new_in(root: impl Into<PathBuf>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            recipient_views: Mutex::new(Vec::new()),
            root: root.into(),
            webhook: None,
            signing_base_url: None,
            faults: Faults::default(),
        }
    }

    /// Deliver DocuSign-Connect-shaped webhooks to `url`, HMAC-signed
    /// with `hmac_key`. Without this the fake completes envelopes on
    /// disk but notifies nobody — the loop then reads completion
    /// directly from the provider.
    #[must_use]
    pub fn with_webhook(mut self, target: WebhookTarget) -> Self {
        self.webhook = Some(target);
        self
    }

    /// Serve this fake's sign pages from `base` — the dev server's own
    /// loopback route (`hosting` wires this), so the URL the signer is
    /// redirected to is one a browser can actually open.
    #[must_use]
    pub fn with_signing_base_url(mut self, base: String) -> Self {
        self.signing_base_url = Some(base);
        self
    }

    /// Arm [`Fault`]s: failures this fake produces on purpose. An armed
    /// fault fires before any incidental network error could, so tests
    /// assert the recovery paths deterministically.
    #[must_use]
    pub fn with_faults(mut self, faults: Faults) -> Self {
        self.faults = faults;
        self
    }

    /// The fake a dev boot runs: `NAVIGATOR_FAKE_SIGNATURE_DIR` when set,
    /// else `$HOME/.navigator/fake-signature`. No silent fallback — a
    /// boot that cannot name a home directory has no place to persist
    /// envelopes and says so.
    ///
    /// # Errors
    ///
    /// When neither `NAVIGATOR_FAKE_SIGNATURE_DIR` nor `$HOME` is set.
    pub fn from_dev_dir() -> Result<Self, std::env::VarError> {
        if let Ok(dir) = std::env::var("NAVIGATOR_FAKE_SIGNATURE_DIR") {
            if !dir.is_empty() {
                return Ok(Self::new_in(dir));
            }
        }
        let home = std::env::var("HOME")?;
        Ok(Self::new_in(
            Path::new(&home).join(".navigator").join("fake-signature"),
        ))
    }

    /// Directory envelopes persist under, created on first send.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Snapshot of every call so far. Cheap clone — callers can
    /// hold onto it across `await` points.
    #[must_use]
    pub fn calls(&self) -> Vec<SignatureCall> {
        self.calls.lock().expect("fake provider lock").clone()
    }

    /// Snapshot of every [`RecipientView`] requested so far.
    ///
    /// The synthetic signing URL the fake returns is built from the request
    /// id and the `clientUserId` alone, so without this the `return_url` and
    /// the `email`/`userName` legs would leave no trace and a test could not
    /// tell an absolute return URL from a relative one — which is exactly how
    /// a relative one reached the wire unnoticed (ENG-557).
    #[must_use]
    pub fn recipient_views(&self) -> Vec<RecipientView> {
        self.recipient_views
            .lock()
            .expect("fake provider lock")
            .clone()
    }

    /// The persisted envelope for `request_id`, read back from disk.
    ///
    /// # Errors
    ///
    /// [`SignatureError::Provider`] when the envelope file exists but
    /// does not parse — a corrupted store is surfaced, never swallowed.
    pub fn envelope(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<Option<FakeEnvelope>, SignatureError> {
        let path = self.envelope_path(&request_id.0);
        let Ok(json) = std::fs::read(&path) else {
            return Ok(None);
        };
        serde_json::from_slice(&json).map(Some).map_err(|e| {
            SignatureError::Provider(format!("envelope {} does not parse: {e}", path.display()))
        })
    }

    /// Every persisted envelope, newest last. Envelopes whose files do
    /// not parse are surfaced, not skipped.
    ///
    /// # Errors
    ///
    /// [`SignatureError::Provider`] when the root cannot be read or any
    /// envelope file does not parse.
    pub fn envelopes(&self) -> Result<Vec<FakeEnvelope>, SignatureError> {
        let mut envelopes = Vec::new();
        // A store that has never been written is empty, not broken — the
        // same honesty `envelope`'s `Ok(None)` has for a missing file.
        if !self.root.exists() {
            return Ok(envelopes);
        }
        let entries = std::fs::read_dir(&self.root).map_err(|e| {
            SignatureError::Provider(format!("reading {}: {e}", self.root.display()))
        })?;
        for entry in entries {
            let path = entry
                .map_err(|e| {
                    SignatureError::Provider(format!("reading {}: {e}", self.root.display()))
                })?
                .path();
            if path.extension().is_some_and(|ext| ext == "json") {
                let json = std::fs::read(&path).map_err(|e| {
                    SignatureError::Provider(format!("reading {}: {e}", path.display()))
                })?;
                let envelope: FakeEnvelope = serde_json::from_slice(&json).map_err(|e| {
                    SignatureError::Provider(format!(
                        "envelope {} does not parse: {e}",
                        path.display()
                    ))
                })?;
                envelopes.push(envelope);
            }
        }
        envelopes.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        Ok(envelopes)
    }

    /// Durable write: the JSON on disk is the envelope's last true state.
    fn persist(&self, envelope: &FakeEnvelope) -> Result<(), SignatureError> {
        std::fs::create_dir_all(&self.root).map_err(|e| {
            SignatureError::Provider(format!("creating {}: {e}", self.root.display()))
        })?;
        let json = serde_json::to_vec_pretty(envelope)
            .map_err(|e| SignatureError::Provider(format!("serializing envelope: {e}")))?;
        let path = self.envelope_path(&envelope.id);
        std::fs::write(&path, json)
            .map_err(|e| SignatureError::Provider(format!("writing {}: {e}", path.display())))
    }

    fn envelope_path(&self, id: &str) -> PathBuf {
        self.root.join(format!("{id}.json"))
    }

    /// Record `email`'s signature on the envelope. Idempotent per email.
    /// The last signature completes the envelope: status flips to
    /// `Completed` on disk, and — when a webhook target is configured —
    /// a DocuSign-Connect-shaped, HMAC-signed callback is POSTed,
    /// exactly the shape [`crate::esignature_webhook`] verifies
    /// fail-closed. Intermediate signatures emit a `recipient-completed`
    /// event naming the signer's routing order, like the real provider.
    ///
    /// The durable envelope never rolls back: a failed webhook delivery
    /// is recorded on the envelope (`webhook_status`) and logged, and
    /// `sign` still reports the envelope's true status.
    ///
    /// # Errors
    ///
    /// [`SignatureError::Provider`] when the envelope does not exist,
    /// does not parse, or names no recipient with that email.
    pub async fn sign(
        &self,
        request_id: &SignatureRequestId,
        email: &str,
    ) -> Result<EnvelopeStatus, SignatureError> {
        let mut envelope = self.envelope(request_id)?.ok_or_else(|| {
            SignatureError::Provider(format!("no such envelope {}", request_id.0))
        })?;
        let already = envelope.signed.iter().any(|s| s.email == email);
        if !already {
            let signer = envelope
                .recipients
                .iter()
                .find(|r| r.email == email)
                .ok_or_else(|| {
                    SignatureError::Provider(format!("{} names no recipient {email}", request_id.0))
                })?;
            envelope.signed.push(SignedBy {
                email: signer.email.clone(),
                at: chrono::Utc::now().to_rfc3339(),
            });
            if envelope.signed.len() == envelope.recipients.len() {
                envelope.status = EnvelopeStatus::Completed;
            }
            self.persist(&envelope)?;
        }

        // Event delivery mirrors DocuSign Connect: one
        // `recipient-completed` per signature, `envelope-completed` when
        // the last signer finishes. Both are HMAC-signed over the exact
        // bytes POSTed.
        if !already {
            let recipient_id = envelope
                .recipients
                .iter()
                .find(|r| r.email == email)
                .map(|r| r.routing_order.to_string());
            self.deliver_webhook(&envelope, "recipient-completed", recipient_id.as_deref())
                .await;
        }
        if envelope.status == EnvelopeStatus::Completed {
            self.deliver_webhook(&envelope, "envelope-completed", None)
                .await;
        }
        Ok(envelope.status)
    }

    /// Build, sign, and POST one Connect-shaped callback; record the
    /// outcome on the envelope. A failed or unconfigured delivery is
    /// never fatal — the envelope's on-disk state is already true.
    async fn deliver_webhook(
        &self,
        envelope: &FakeEnvelope,
        event: &str,
        recipient_id: Option<&str>,
    ) {
        let Some(target) = &self.webhook else {
            return;
        };
        let body = serde_json::json!({
            "event": event,
            "data": {
                "envelopeId": envelope.id,
                "recipientId": recipient_id,
                "envelopeSummary": { "status": format!("{}", envelope.status) },
            },
        });
        let body = body.to_string().into_bytes();
        let status = if self.faults.armed(Fault::Webhook) {
            // Injected after the durable write: the envelope on disk is
            // already true (completed), the delivery fails on purpose,
            // and the failure is recorded — the loop recovers by reading
            // completion from the provider.
            "failed: injected webhook fault".to_string()
        } else {
            let signature = crate::webhook_auth::sign_hmac_sha256_b64(&target.hmac_key, &body);
            let outcome = reqwest::Client::new()
                .post(&target.url)
                .header("x-docusign-signature-1", signature)
                .header("content-type", "application/json")
                .body(body)
                .timeout(std::time::Duration::from_secs(10))
                .send()
                .await;
            match outcome {
                Ok(response) if response.status().is_success() => "delivered".to_string(),
                Ok(response) => format!("failed: receiver answered {}", response.status()),
                Err(e) => format!("failed: {e}"),
            }
        };
        if !status.starts_with("delivered") {
            tracing::warn!(envelope_id = %envelope.id, event, %status, "fake signature webhook delivery failed");
        }
        // Record the outcome on a fresh read: the envelope on disk may
        // have changed since `sign` persisted it (it has not — sign is
        // the only writer here — but the re-read keeps the record honest).
        if let Some(mut latest) = self
            .envelope(&SignatureRequestId(envelope.id.clone()))
            .expect("reading back a just-persisted envelope")
        {
            latest.webhook_status = Some(status.clone());
            if let Err(e) = self.persist(&latest) {
                tracing::warn!(envelope_id = %envelope.id, error = %e, "could not record the webhook outcome on the envelope");
            }
        }
    }

    /// The local sign page for one recipient, as `create_recipient_view`
    /// hands it out: a real file at a real path, so the URL the signer
    /// opens exists.
    fn signing_page_path(&self, envelope_id: &str, email: &str) -> PathBuf {
        self.root
            .join("signing")
            .join(envelope_id)
            .join(format!("{}.html", recipient_slug(email)))
    }

    /// Write the per-recipient sign page and a copy of the document it
    /// references. The page is plain HTML naming the envelope, the
    /// signer, and every field they sign; the document link points at
    /// the PDF stored beside it.
    fn write_signing_page(
        &self,
        envelope: &FakeEnvelope,
        email: &str,
    ) -> Result<PathBuf, SignatureError> {
        let path = self.signing_page_path(&envelope.id, email);
        std::fs::create_dir_all(path.parent().expect("signing page has a parent")).map_err(
            |e| {
                SignatureError::Provider(format!(
                    "creating {}: {e}",
                    path.parent().expect("signing page has a parent").display()
                ))
            },
        )?;
        let signer = envelope
            .recipients
            .iter()
            .find(|r| r.email == email)
            .ok_or_else(|| SignatureError::Provider(format!("no recipient {email}")))?;
        let mut field_rows = String::new();
        for field in &envelope.fields {
            if field.recipient_role == signer.role {
                // Infallible: writing to a String never errors.
                let _ = write!(
                    field_rows,
                    "<tr><td><code>{}</code></td><td>{:?}</td></tr>",
                    field.anchor, field.kind
                );
            }
        }
        let page = format!(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Sign here — {}</title>\
<style>body{{font-family:system-ui,sans-serif;max-width:40rem;margin:3rem auto;padding:0 1rem;color:#1a1a2e}}\
table{{border-collapse:collapse;width:100%}}td,th{{border:1px solid #ddd;padding:.4rem;text-align:left}}\
code{{background:#f4f4f6;padding:.1rem .3rem}}</style></head><body>\
<h1>Sign here</h1>\
<p><strong>{}</strong> ({}), reviewing envelope <code>{}</code>.</p>\
<p>The prepared document is available as <a href=\"document.pdf\">document.pdf</a>.</p>\
<h2>Fields you sign</h2>\
<table><tr><th>Anchor</th><th>Kind</th></tr>{field_rows}</table>\
<p>This is Navigator's local signature page: signing is driven by the \
local loop (<code>navigator dev</code> tooling or the running workflow), \
which records your signature with the fake signature provider.</p>\
</body></html>\n",
            html_escape(&signer.name),
            html_escape(&signer.name),
            html_escape(&signer.email),
            html_escape(&envelope.id),
        );
        std::fs::write(&path, page)
            .map_err(|e| SignatureError::Provider(format!("writing {}: {e}", path.display())))?;
        // The document the page links to, stored beside it.
        let document = path
            .parent()
            .expect("signing page has a parent")
            .join("document.pdf");
        if !document.exists() {
            let pdf = envelope.pdf_bytes()?;
            std::fs::write(&document, pdf).map_err(|e| {
                SignatureError::Provider(format!("writing {}: {e}", document.display()))
            })?;
        }
        Ok(path)
    }

    /// The local sender page for an envelope, as `create_sender_view`
    /// hands it out: the envelope's status, every recipient with their
    /// signing state, and the webhook delivery outcome. Regenerated at
    /// every mint — the page is a view over the durable envelope, never
    /// a state of its own.
    fn write_sender_page(
        &self,
        envelope: &FakeEnvelope,
        return_url: &str,
    ) -> Result<PathBuf, SignatureError> {
        let path = self
            .root
            .join("signing")
            .join(&envelope.id)
            .join("sender.html");
        std::fs::create_dir_all(path.parent().expect("sender page has a parent")).map_err(|e| {
            SignatureError::Provider(format!(
                "creating {}: {e}",
                path.parent().expect("sender page has a parent").display()
            ))
        })?;
        let mut recipient_rows = String::new();
        for recipient in &envelope.recipients {
            let signed_at = envelope
                .signed
                .iter()
                .find(|s| s.email == recipient.email)
                .map_or_else(|| "not yet".to_string(), |s| s.at.clone());
            // Infallible: writing to a String never errors.
            let _ = write!(
                recipient_rows,
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&recipient.name),
                html_escape(&recipient.email),
                recipient.role,
                html_escape(&signed_at),
            );
        }
        let webhook = envelope.webhook_status.as_deref().map_or_else(
            || "no delivery configured — the loop reads completion directly".to_string(),
            str::to_string,
        );
        let delivery = match envelope.status {
            EnvelopeStatus::Prepared => "Draft: not sent".to_owned(),
            _ => format!(
                "{} (sent {})",
                envelope.status,
                envelope.sent_at.as_deref().unwrap_or(&envelope.created_at)
            ),
        };
        let page = format!(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
<title>Signature envelope {0}</title>\
<style>body{{font-family:system-ui,sans-serif;max-width:40rem;margin:3rem auto;padding:0 1rem;color:#1a1a2e}}\
table{{border-collapse:collapse;width:100%}}td,th{{border:1px solid #ddd;padding:.4rem;text-align:left}}\
code{{background:#f4f4f6;padding:.1rem .3rem}}</style></head><body>\
<h1>Signature envelope</h1>\
<p>Envelope <code>{0}</code> · <strong>{1}</strong></p>\
<p><a href=\"document.pdf\">document.pdf</a> is the prepared document; \
<a href=\"{2}\">Continue to Navigator</a>.</p>\
<h2>Recipients</h2>\
<table><tr><th>Name</th><th>Email</th><th>Role</th><th>Signed</th></tr>{3}</table>\
<h2>Webhook delivery</h2>\
<p>{4}</p>\
</body></html>\n",
            html_escape(&envelope.id),
            html_escape(&delivery),
            html_escape(return_url),
            recipient_rows,
            html_escape(&webhook),
        );
        std::fs::write(&path, page)
            .map_err(|e| SignatureError::Provider(format!("writing {}: {e}", path.display())))?;
        Ok(path)
    }

    /// Render the certificate of completion that accompanies the filed
    /// PDF: who signed, when, on which envelope. Every caller-supplied
    /// value is escaped into a Typst string literal, never markup.
    ///
    /// # Errors
    ///
    /// [`SignatureError::Provider`] when the Typst engine fails — an
    /// internal regression, not an envelope problem.
    fn certificate_of_completion(envelope: &FakeEnvelope) -> Result<Vec<u8>, SignatureError> {
        use pdf::escape_typst_markup as esc;
        // Signer rows are pre-built in Rust with every value passed
        // through the markup escape — this Typst build has no
        // `json.decode`, and dynamic list markup in-template leaves a
        // parse trap (`\` continuing into the closing bracket).
        let mut signer_rows = String::new();
        for signed in &envelope.signed {
            let signer = envelope
                .recipients
                .iter()
                .find(|r| r.email == signed.email)
                .map_or_else(|| signed.email.clone(), |r| r.name.clone());
            // Infallible: writing to a String never errors.
            let _ = writeln!(
                signer_rows,
                "- {} — signed {} (_{}_) \\",
                esc(&signer),
                esc(&signed.at),
                esc(&signed.email),
            );
        }
        let source = format!(
            "#set page(width: 8.5in, height: 11in, margin: 1in)\n\
#set text(font: \"Noto Serif\", size: 11pt)\n\
= Certificate of completion\n\n\
Envelope *{}* completed on {}.\n\n\
Rendered by Navigator's fake signature provider: every signature was \
recorded locally, with no DocuSign account involved.\n\n\
== Signers\n\n{signer_rows}\n\
== Document\n\n\
Notation {}.\n\n\
The filed document is the exact PDF the sender approved; its declared \
signature anchors were validated against the document's text layer \
before the envelope was accepted.\n",
            esc(&envelope.id),
            esc(&envelope.created_at),
            esc(&envelope.notation_id.to_string()),
        );
        pdf::render(&source)
            .map_err(|e| SignatureError::Provider(format!("rendering the certificate: {e}")))
    }
}

impl Default for FakeSignatureProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeSignatureProvider {
    fn submit(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        manifest: &SignatureManifest,
        mode: SendMode,
        onboarding: bool,
    ) -> Result<SignatureRequestId, SignatureError> {
        // Nothing is sent unsigned: validate every anchor against the
        // prepared PDF's text first, and refuse the whole envelope on a
        // miss — before anything is persisted or recorded. Prepare runs
        // the same validation: a draft with a missing anchor is refused
        // before it exists, not at dispatch time.
        if self.faults.armed(Fault::Send) {
            // The injected failure fires before validation, before any
            // write, before any call record: the disk's state — no
            // envelope — stays true, and re-running the loop resumes
            // rather than duplicates.
            return Err(SignatureError::Provider(
                "injected send failure".to_string(),
            ));
        }
        // Prepare fails closed before any write: every declared anchor
        // must be present in the prepared PDF's text, and every declared
        // field must bind to a declared recipient. Nothing is persisted
        // or recorded otherwise — the disk's state stays true.
        prepare_envelope(pdf, manifest)?;

        let mut calls = self.calls.lock().expect("fake provider lock");
        let seq = calls.len() + 1;

        // One envelope per notation, whatever the mode: a send promotes an
        // existing prepared envelope instead of creating a second one, a
        // re-prepare reuses the draft, and a re-send of a dispatched
        // envelope is a no-op. A mode with no envelope on disk creates one
        // in that mode's state — a draft is persisted `Prepared`, with no
        // sign pages and no webhook traffic until a send promotes it.
        let existing = self
            .envelopes()?
            .into_iter()
            .find(|envelope| envelope.notation_id == notation_id);
        let id = match (mode, existing) {
            (SendMode::Prepare, Some(envelope)) if envelope.status == EnvelopeStatus::Prepared => {
                envelope.id
            }
            (SendMode::Send, Some(mut envelope)) => {
                if envelope.status == EnvelopeStatus::Prepared {
                    // The deliberate dispatch: the draft leaves `Prepared`,
                    // and only now do the signers' pages exist to open.
                    envelope.status = EnvelopeStatus::Sent;
                    envelope.sent_at = Some(chrono::Utc::now().to_rfc3339());
                    self.persist(&envelope)?;
                    for recipient in &envelope.recipients {
                        self.write_signing_page(&envelope, &recipient.email)?;
                    }
                }
                envelope.id
            }
            (mode, None) => {
                let id = format!("fake-{notation_id}-{seq}");
                let created_at = chrono::Utc::now().to_rfc3339();
                let envelope = FakeEnvelope {
                    id: id.clone(),
                    notation_id,
                    status: match mode {
                        SendMode::Prepare => EnvelopeStatus::Prepared,
                        SendMode::Send => EnvelopeStatus::Sent,
                    },
                    recipients: manifest.recipients.clone(),
                    fields: manifest.fields.clone(),
                    email_subject: onboarding.then(|| ONBOARDING_EMAIL_SUBJECT.to_owned()),
                    email_blurb: onboarding.then(|| ONBOARDING_EMAIL_BLURB.to_owned()),
                    pdf_base64: Engine::encode(&base64::engine::general_purpose::STANDARD, pdf),
                    sent_at: (mode == SendMode::Send).then(|| created_at.clone()),
                    created_at,
                    signed: Vec::new(),
                    webhook_status: None,
                };
                self.persist(&envelope)?;
                if envelope.status == EnvelopeStatus::Sent {
                    // Every recipient's sign page exists the moment the
                    // envelope is dispatched — the signer opens a URL that
                    // resolves, not a stub string. A draft writes none:
                    // nobody signs an envelope that has not been sent.
                    for recipient in &envelope.recipients {
                        self.write_signing_page(&envelope, &recipient.email)?;
                    }
                }
                id
            }
            // A re-prepare of a dispatched envelope, or a re-send of one
            // already dispatched (or completed): the envelope keeps its
            // last true state and its id.
            (_, Some(envelope)) => envelope.id,
        };
        calls.push(SignatureCall {
            notation_id,
            pdf_bytes_len: pdf.len(),
            manifest: manifest.clone(),
            mode,
        });
        Ok(SignatureRequestId(id))
    }
}

#[async_trait]
impl SignatureProvider for FakeSignatureProvider {
    fn configured_signer(&self) -> Option<(&str, &str)> {
        Some(("Example Signing Lawyer", "firm-signer@example.com"))
    }

    async fn sender_envelope_status(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<SenderEnvelopeStatus, SignatureError> {
        let envelope = self
            .envelope(request_id)?
            .ok_or_else(|| SignatureError::Provider("Unknown fake envelope".into()))?;
        let draft = envelope.status == EnvelopeStatus::Prepared;
        Ok(SenderEnvelopeStatus {
            state: if draft {
                "created".into()
            } else {
                envelope.status.to_string()
            },
            sent_at: (!draft).then(|| envelope.sent_at.unwrap_or(envelope.created_at)),
            signers: self.notation_signers(request_id).await?,
        })
    }

    async fn notation_signers(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<Vec<ExternalSigner>, SignatureError> {
        Ok(self
            .envelope(request_id)?
            .into_iter()
            .flat_map(|envelope| envelope.recipients)
            .map(|recipient| ExternalSigner {
                name: recipient.name,
                email: recipient.email,
                status: String::new(),
                signed_date_time: None,
                routing_order: Some(recipient.routing_order.to_string()),
                declined_date_time: None,
                declined_reason: None,
            })
            .collect())
    }

    async fn verify_notation_draft(
        &self,
        request_id: &SignatureRequestId,
        firm: Option<&SignatureRecipient>,
        onboarding: bool,
    ) -> Result<(), SignatureError> {
        let envelope = self
            .envelope(request_id)?
            .ok_or_else(|| SignatureError::Provider("Unknown fake envelope".into()))?;
        if envelope.status == EnvelopeStatus::Prepared {
            if firm.is_some_and(|firm| !envelope.recipients.contains(firm)) {
                return Err(SignatureError::FirmSigner);
            }
            if onboarding
                && (envelope.email_subject.as_deref() != Some(ONBOARDING_EMAIL_SUBJECT)
                    || envelope.email_blurb.as_deref() != Some(ONBOARDING_EMAIL_BLURB))
            {
                return Err(SignatureError::OnboardingMessage);
            }
        }
        Ok(())
    }

    async fn prepare_onboarding(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        manifest: &SignatureManifest,
    ) -> Result<SignatureRequestId, SignatureError> {
        self.submit(notation_id, pdf, manifest, SendMode::Prepare, true)
    }

    async fn send_for_signature(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        manifest: &SignatureManifest,
        mode: SendMode,
    ) -> Result<SignatureRequestId, SignatureError> {
        self.submit(notation_id, pdf, manifest, mode, false)
    }
    async fn dispatch_prepared(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<(), SignatureError> {
        let _guard = self.calls.lock().expect("fake provider lock");
        let mut envelope = self
            .envelope(request_id)?
            .ok_or_else(|| SignatureError::Provider("draft envelope is missing".into()))?;
        if envelope.status == EnvelopeStatus::Prepared {
            if self.faults.armed(Fault::Send) {
                return Err(SignatureError::Provider("injected send failure".into()));
            }
            for recipient in &envelope.recipients {
                self.write_signing_page(&envelope, &recipient.email)?;
            }
            envelope.status = EnvelopeStatus::Sent;
            envelope.sent_at = Some(chrono::Utc::now().to_rfc3339());
            self.persist(&envelope)?;
        }
        Ok(())
    }

    async fn create_recipient_view(
        &self,
        request_id: &SignatureRequestId,
        view: &RecipientView,
    ) -> Result<String, SignatureError> {
        if self.faults.armed(Fault::View) {
            // Injected before the view is recorded or any page is
            // rewritten: the durable envelope keeps its last true state.
            return Err(SignatureError::Provider(
                "injected view failure".to_string(),
            ));
        }
        self.recipient_views
            .lock()
            .expect("fake provider lock")
            .push(view.clone());
        // A real local sign page for this recipient — the URL the
        // signer opens exists on disk.
        let page = self.signing_page_path(&request_id.0, &view.email);
        if !page.exists() {
            let envelope = self.envelope(request_id)?.ok_or_else(|| {
                SignatureError::Provider(format!("no such envelope {}", request_id.0))
            })?;
            self.write_signing_page(&envelope, &view.email)?;
        }
        match &self.signing_base_url {
            // When the dev server serves the fake's pages, the redirect
            // target is a URL on this server — a browser can open it.
            // Direct construction (tests, the loop harness) hands back
            // the on-disk page path instead: the caller opens it directly.
            Some(base) => Ok(format!(
                "{base}/{}/{}",
                request_id.0,
                recipient_slug(&view.email)
            )),
            None => Ok(format!("file://{}", page.display())),
        }
    }

    async fn create_sender_view(
        &self,
        request_id: &SignatureRequestId,
        return_url: &str,
    ) -> Result<String, SignatureError> {
        let envelope = self.envelope(request_id)?.ok_or_else(|| {
            SignatureError::Provider(format!("no such envelope {}", request_id.0))
        })?;
        // (Re)generated at every mint so the page always shows the
        // envelope's *current* state — status, who has signed, what the
        // webhook delivery did — never a stale snapshot.
        let page = self.write_sender_page(&envelope, return_url)?;
        match &self.signing_base_url {
            // Same dual-mode rule as the recipient view: a URL on the dev
            // server when it serves the fake's pages, the on-disk page
            // path under direct construction.
            Some(base) => Ok(format!("{base}/{}/sender", request_id.0)),
            None => Ok(format!("file://{}", page.display())),
        }
    }

    async fn fetch_completed_documents(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<CompletedDocuments, SignatureError> {
        // The real documents, read back from the durable envelope: the
        // signed PDF is exactly the bytes the sender approved, and the
        // certificate of completion accompanies it. Only a completed
        // envelope hands out documents — a pending one has none.
        let envelope = self.envelope(request_id)?.ok_or_else(|| {
            SignatureError::Provider(format!("no such envelope {}", request_id.0))
        })?;
        if envelope.status != EnvelopeStatus::Completed {
            return Err(SignatureError::Provider(format!(
                "envelope {} is {:?} — no completed documents until every recipient signs",
                request_id.0, envelope.status
            )));
        }
        let certificate = Self::certificate_of_completion(&envelope)?;
        Ok(CompletedDocuments {
            signed_pdf: envelope.pdf_bytes()?,
            certificate_pdf: certificate,
        })
    }
}

/// Re-mint a JWT-grant token this many seconds before DocuSign's stated
/// expiry, so an in-flight request never carries a token that lapses
/// mid-call.
const TOKEN_REFRESH_LEAD_SECS: u64 = 300;

/// Current unix time in seconds. The JWT assertion builder takes `now`
/// as a parameter for determinism; the provider's runtime token cache
/// reads the real clock here.
fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A minted JWT-grant token and the unix second at/after which it must
/// be re-minted (DocuSign's stated expiry, less [`TOKEN_REFRESH_LEAD_SECS`]).
#[derive(Clone)]
struct CachedToken {
    token: String,
    refresh_at: u64,
}

impl CachedToken {
    /// The token if it is still fresh at `now` (strictly before
    /// `refresh_at`); `None` means the caller must re-mint.
    fn fresh_at(&self, now: u64) -> Option<&str> {
        (now < self.refresh_at).then_some(self.token.as_str())
    }
}

/// How [`DocuSignSignatureProvider`] obtains the OAuth bearer for each
/// REST call. `Static` is the simple local/demo path (a `DOCUSIGN_ACCESS_TOKEN`
/// that DocuSign expires in ~8h); `Jwt` is the durable production path
/// that mints + caches short-lived tokens via [`DocuSignJwtAuth`],
/// re-minting before expiry. The cache is shared across clones of the
/// provider so a cloned handle reuses a token already minted elsewhere.
#[derive(Clone)]
enum TokenSource {
    Static(String),
    Jwt {
        auth: Arc<DocuSignJwtAuth>,
        cached: Arc<AsyncMutex<Option<CachedToken>>>,
    },
}

/// Production [`SignatureProvider`] backed by the DocuSign eSignature
/// REST API. Creates one envelope per notation (the rendered retainer
/// PDF, sent to the client for signature) and returns DocuSign's
/// `envelopeId` as the [`SignatureRequestId`].
///
/// Config is `.env`-driven so OSS forks plug in their own DocuSign
/// account (or swap the whole impl): `base_url` is the account's
/// eSignature base path (e.g. `https://demo.docusign.net/restapi` for
/// the developer sandbox), `account_id` the API account GUID, and
/// `access_token` an OAuth bearer token. We hit the REST surface
/// directly with `reqwest` rather than pulling a DocuSign SDK.
///
/// Explicit Notation recipients take precedence over the configured signer.
#[derive(Clone)]
pub struct DocuSignSignatureProvider {
    http: reqwest::Client,
    base_url: String,
    account_id: String,
    token: TokenSource,
    signer_email: String,
    signer_name: String,
    pub(crate) connect_configuration_id: Option<u64>,
    pub(crate) connect_ops_channel_id: Option<String>,
}

impl DocuSignSignatureProvider {
    /// The eSignature API request URL. DocuSign endpoints are HTTPS; a
    /// plain-HTTP base is refused unless its host is loopback, which is
    /// how tests point the provider at a local mock server — the same
    /// https-unless-loopback rule the CLI applies to authenticated
    /// deployment transfers. Account and envelope ids never travel in
    /// cleartext to a non-loopback host.
    fn request_url(&self, path: &str) -> Result<reqwest::Url, SignatureError> {
        let url = reqwest::Url::parse(&format!(
            "{}/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        ))
        .map_err(|_| {
            SignatureError::Provider(format!("docusign base URL is not a valid URL: {path}"))
        })?;
        let loopback = url
            .host_str()
            .is_some_and(|host| matches!(host, "localhost" | "127.0.0.1" | "::1"));
        if url.scheme() != "https" && !loopback {
            return Err(SignatureError::Provider(
                "docusign base URL must be HTTPS".to_string(),
            ));
        }
        Ok(url)
    }

    /// Build a provider that authenticates with a static OAuth bearer
    /// (`DOCUSIGN_ACCESS_TOKEN`). The simple local/demo path; the token
    /// expires in ~8h and is not refreshed.
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        account_id: impl Into<String>,
        access_token: impl Into<String>,
        signer_email: impl Into<String>,
        signer_name: impl Into<String>,
    ) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into(),
            account_id: account_id.into(),
            token: TokenSource::Static(access_token.into()),
            signer_email: signer_email.into(),
            signer_name: signer_name.into(),
            connect_configuration_id: None,
            connect_ops_channel_id: None,
        }
    }

    /// Build a provider that authenticates via JWT grant — minting and
    /// caching short-lived tokens from `auth`, re-minting before expiry.
    /// The durable production token path.
    #[must_use]
    pub fn with_jwt_auth(
        base_url: impl Into<String>,
        account_id: impl Into<String>,
        auth: DocuSignJwtAuth,
        signer_email: impl Into<String>,
        signer_name: impl Into<String>,
    ) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into(),
            account_id: account_id.into(),
            token: TokenSource::Jwt {
                auth: Arc::new(auth),
                cached: Arc::new(AsyncMutex::new(None)),
            },
            signer_email: signer_email.into(),
            signer_name: signer_name.into(),
            connect_configuration_id: None,
            connect_ops_channel_id: None,
        }
    }

    /// Build from the environment, returning `None` when the required
    /// vars are absent (dev / KIND, where the stub is used instead).
    ///
    /// Required: `DOCUSIGN_BASE_URL`, `DOCUSIGN_ACCOUNT_ID`. Optional:
    /// `DOCUSIGN_SIGNER_EMAIL` / `DOCUSIGN_SIGNER_NAME` name the Firm's
    /// configured signing lawyer when a Project has no lawyer DRI.
    ///
    /// Prefers JWT grant when [`DocuSignJwtAuth::from_env`] is satisfied
    /// (integration key + impersonated user + RSA key present) — the
    /// self-refreshing production path — and otherwise falls back to a
    /// static `DOCUSIGN_ACCESS_TOKEN` for a quick local/demo smoke test.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        let get = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty());
        let base_url = get("DOCUSIGN_BASE_URL")?;
        let account_id = get("DOCUSIGN_ACCOUNT_ID")?;
        let signer_email = get("DOCUSIGN_SIGNER_EMAIL").unwrap_or_default();
        let signer_name = get("DOCUSIGN_SIGNER_NAME").unwrap_or_default();
        if let Some(auth) = DocuSignJwtAuth::from_env() {
            Some(Self::with_jwt_auth(
                base_url,
                account_id,
                auth,
                signer_email,
                signer_name,
            ))
        } else {
            Some(Self::new(
                base_url,
                account_id,
                get("DOCUSIGN_ACCESS_TOKEN")?,
                signer_email,
                signer_name,
            ))
        }
    }

    /// The OAuth bearer for the next REST call. `Static` sources return
    /// the configured token; `Jwt` sources return a cached token,
    /// minting a fresh one when none is cached or the current one is
    /// within [`TOKEN_REFRESH_LEAD_SECS`] of expiry.
    async fn bearer_token(&self) -> Result<String, SignatureError> {
        match &self.token {
            TokenSource::Static(t) => Ok(t.clone()),
            TokenSource::Jwt { auth, cached } => {
                let now = now_unix();
                let mut guard = cached.lock().await;
                if let Some(token) = guard.as_ref().and_then(|c| c.fresh_at(now)) {
                    return Ok(token.to_string());
                }
                let minted = auth.mint(now).await?;
                *guard = Some(CachedToken {
                    token: minted.access_token.clone(),
                    refresh_at: now + minted.expires_in.saturating_sub(TOKEN_REFRESH_LEAD_SECS),
                });
                Ok(minted.access_token)
            }
        }
    }

    /// Build the DocuSign envelope-create JSON body from the prepared
    /// tab plan. Pure — exposed for unit-testing the request shape
    /// without an HTTP round-trip. Call [`prepare_envelope`] first: it
    /// validates the manifest this body projects.
    ///
    /// When the plan carries recipients, each becomes a signer with its
    /// anchored `tabs` and routing order. When it's empty, we fall back
    /// to the single configured recipient with no tabs (the pre-anchor
    /// behavior) — a deliberate transitional state until the caller
    /// supplies a real manifest.
    #[must_use]
    /// The envelope JSON body. `status` is DocuSign's envelope lifecycle
    /// verb: `"sent"` dispatches the envelope to its signers, `"created"`
    /// holds it as a draft ([`SendMode::Prepare`]) that a later PUT with
    /// `"sent"` dispatches.
    pub fn build_envelope_body(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        prepared: &PreparedTabs,
        status: &str,
    ) -> serde_json::Value {
        let document_b64 = base64::engine::general_purpose::STANDARD.encode(pdf);
        let signers: Vec<serde_json::Value> = if prepared.is_empty() {
            vec![serde_json::json!({
                "email": self.signer_email,
                "name": self.signer_name,
                "recipientId": "1",
                "routingOrder": "1",
            })]
        } else {
            prepared
                .signers
                .iter()
                .map(|s| {
                    let r = &s.recipient;
                    let mut signer = serde_json::json!({
                        "email": r.email,
                        "name": r.name,
                        "recipientId": r.routing_order.to_string(),
                        "routingOrder": r.routing_order.to_string(),
                    });
                    // A captive recipient carries `clientUserId`: DocuSign
                    // then suppresses the email and the signer must be
                    // driven through an embedded recipient view.
                    if let Some(client_user_id) = &r.client_user_id {
                        signer["clientUserId"] = serde_json::Value::String(client_user_id.clone());
                    }
                    if let Some(tabs) = &s.tabs {
                        signer["tabs"] = tabs.clone();
                    }
                    signer
                })
                .collect()
        };
        let mut body = serde_json::json!({
            "emailSubject": format!("Document for signature ({notation_id})"),
            "status": status,
            "documents": [{
                "documentBase64": document_b64,
                "name": "Document",
                "fileExtension": "pdf",
                "documentId": "1",
            }],
            "recipients": { "signers": signers },
        });
        if prepared
            .signers
            .iter()
            .any(|signer| signer.recipient.role == "firm")
        {
            body["recipientsLock"] = "true".into();
        }
        body
    }

    fn onboarding_envelope_body(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        prepared: &PreparedTabs,
    ) -> serde_json::Value {
        let mut body = self.build_envelope_body(notation_id, pdf, prepared, "created");
        body["emailSubject"] = ONBOARDING_EMAIL_SUBJECT.into();
        body["emailBlurb"] = ONBOARDING_EMAIL_BLURB.into();
        body["messageLock"] = "true".into();
        body
    }

    async fn notation_envelope_json(
        &self,
        request_id: &SignatureRequestId,
        suffix: &str,
    ) -> Result<serde_json::Value, SignatureError> {
        let url = self.request_url(&format!(
            "v2.1/accounts/{}/envelopes/{}{suffix}",
            self.account_id, request_id.0
        ))?;
        self.http
            .get(url)
            .bearer_auth(self.bearer_token().await?)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| SignatureError::Provider("DocuSign envelope lookup failed".into()))?
            .json()
            .await
            .map_err(|_| SignatureError::Provider("Invalid DocuSign envelope response".into()))
    }

    pub async fn notation_tab_placements(
        &self,
        request_id: &SignatureRequestId,
        roles: &std::collections::BTreeMap<u32, String>,
    ) -> Result<Vec<store::documents::ProviderSignaturePlacement>, SignatureError> {
        use store::documents::ProviderSignaturePlacement;

        let response = self
            .notation_envelope_json(
                request_id,
                "/recipients?include_tabs=true&include_anchor_tab_locations=true",
            )
            .await?;
        let signers = response["signers"]
            .as_array()
            .ok_or_else(|| SignatureError::Provider("Invalid DocuSign signers response".into()))?;
        let number =
            |value: &serde_json::Value| value.as_i64().or_else(|| value.as_str()?.parse().ok());
        let order = |signer: &serde_json::Value| {
            number(&signer["routingOrder"]).and_then(|value| u32::try_from(value).ok())
        };
        let mut fields = Vec::new();
        for signer in signers {
            let role = order(signer)
                .filter(|n| {
                    signers
                        .iter()
                        .filter(|other| order(other) == Some(*n))
                        .count()
                        == 1
                })
                .and_then(|n| roles.get(&n));
            for (field, key) in [
                ("signature", "signHereTabs"),
                ("initials", "initialHereTabs"),
                ("date", "dateSignedTabs"),
            ] {
                if let Some(tabs) = signer["tabs"][key].as_array() {
                    fields.extend(tabs.iter().map(|tab| {
                        ProviderSignaturePlacement {
                            role: role.cloned(),
                            field: field.to_owned(),
                            anchor: tab["anchorString"]
                                .as_str()
                                .filter(|anchor| {
                                    anchor.starts_with(word::paper::SIGNATURE_ANCHOR_PREFIX)
                                })
                                .map(str::to_owned),
                            document_id: tab["documentId"].as_str().map(str::to_owned),
                            page: number(&tab["pageNumber"])
                                .and_then(|value| u32::try_from(value).ok()),
                            x: number(&tab["xPosition"]),
                            y: number(&tab["yPosition"]),
                        }
                    }));
                }
            }
        }
        Ok(fields)
    }

    async fn post_envelope(
        &self,
        notation_id: Uuid,
        body: &serde_json::Value,
    ) -> Result<EnvelopeSummary, SignatureError> {
        let url = self.request_url(&format!("v2.1/accounts/{}/envelopes", self.account_id))?;
        let response = self
            .http
            .post(url)
            .header("X-DocuSign-Idempotency-Key", notation_id.to_string())
            .bearer_auth(self.bearer_token().await?)
            .json(body)
            .send()
            .await
            .map_err(|_| SignatureError::Unreachable)?;
        let status = response.status();
        if matches!(status.as_u16(), 401 | 403) {
            return Err(SignatureError::Authentication(format!(
                "envelope request refused with HTTP {status}"
            )));
        }
        if !status.is_success() {
            return Err(SignatureError::Provider(format!(
                "docusign responded {status}"
            )));
        }
        response
            .json()
            .await
            .map_err(|error| SignatureError::Provider(error.to_string()))
    }

    /// GET one envelope document as raw bytes. `which` is the DocuSign
    /// document selector — `combined` (all signed docs merged) or
    /// `certificate` (the Certificate of Completion).
    async fn get_envelope_document(
        &self,
        envelope_id: &str,
        which: &str,
    ) -> Result<Vec<u8>, SignatureError> {
        let mut url = self.request_url(&format!(
            "v2.1/accounts/{}/envelopes/{}/documents/{which}",
            self.account_id, envelope_id
        ))?;
        if which == "combined" {
            url.query_pairs_mut().append_pair("certificate", "false");
        }
        let resp = self
            .http
            .get(url)
            .bearer_auth(self.bearer_token().await?)
            .send()
            .await
            .map_err(|e| SignatureError::Provider(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(SignatureError::Provider(format!(
                "docusign document {which} responded {status}"
            )));
        }
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| SignatureError::Provider(e.to_string()))?;
        Ok(bytes.to_vec())
    }
}

fn validate_draft(
    envelope: &serde_json::Value,
    recipients: &serde_json::Value,
    firm: Option<&SignatureRecipient>,
    onboarding: bool,
) -> Result<(), SignatureError> {
    if onboarding
        && (envelope["emailSubject"].as_str() != Some(ONBOARDING_EMAIL_SUBJECT)
            || envelope["emailBlurb"].as_str() != Some(ONBOARDING_EMAIL_BLURB))
    {
        return Err(SignatureError::OnboardingMessage);
    }
    if let Some(firm) = firm {
        let order = firm.routing_order.to_string();
        let mut matches = recipients["signers"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|signer| signer["recipientId"].as_str() == Some(&order));
        if !matches.next().is_some_and(|signer| {
            signer["routingOrder"].as_str() == Some(&order)
                && signer["name"].as_str() == Some(&firm.name)
                && signer["email"]
                    .as_str()
                    .is_some_and(|email| email.eq_ignore_ascii_case(&firm.email))
                && signer["clientUserId"].as_str().is_none_or(str::is_empty)
        }) || matches.next().is_some()
        {
            return Err(SignatureError::FirmSigner);
        }
    }
    if onboarding
        && !recipients["signers"].as_array().is_some_and(|signers| {
            !signers.is_empty()
                && recipients.as_object().is_some_and(|groups| {
                    groups
                        .values()
                        .filter_map(serde_json::Value::as_array)
                        .flatten()
                        .all(|recipient| {
                            recipient["emailNotification"]["emailSubject"].is_null()
                                && recipient["emailNotification"]["emailBody"].is_null()
                        })
                })
        })
    {
        return Err(SignatureError::OnboardingMessage);
    }
    Ok(())
}

/// DocuSign's envelope-create response. We need only the id.
#[derive(Deserialize)]
struct EnvelopeSummary {
    #[serde(rename = "envelopeId")]
    envelope_id: String,
    /// The envelope's status as DocuSign created it. A send that dedupes
    /// onto a previously prepared draft comes back `created` — the signal
    /// to dispatch it with the PUT below.
    #[serde(default)]
    status: Option<String>,
}

/// DocuSign's `views/recipient` response. We need only the signing URL.
#[derive(Deserialize)]
struct RecipientViewResponse {
    url: String,
}

async fn connect_report<T: serde::de::DeserializeOwned>(
    request: reqwest::RequestBuilder,
) -> Result<T, SignatureError> {
    request
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| SignatureError::Unreachable)?
        .error_for_status()
        .map_err(|_| SignatureError::Provider("DocuSign refused the Connect health read".into()))?
        .json()
        .await
        .map_err(|_| {
            SignatureError::Provider("DocuSign returned an invalid Connect health response".into())
        })
}

#[derive(serde::Serialize)]
pub(crate) struct ConnectHealth {
    pub active: Option<bool>,
    pub require_acknowledgement: bool,
    pub logging_enabled: bool,
    pub recent_failures: usize,
}

fn packet_placements_match(expected: &serde_json::Value, actual: &serde_json::Value) -> bool {
    let (Some(expected), Some(actual)) = (expected.as_array(), actual.as_array()) else {
        return false;
    };
    expected.len() == actual.len()
        && expected.iter().all(|signer| {
            let Some(recorded) = actual.iter().find(|candidate| {
                candidate["recipientId"] == signer["recipientId"]
                    && signer["email"].as_str().is_none_or(|email| {
                        candidate["email"]
                            .as_str()
                            .is_some_and(|recorded| email.eq_ignore_ascii_case(recorded))
                    })
            }) else {
                return false;
            };
            let (Some(planned), Some(placed)) =
                (signer["tabs"].as_object(), recorded["tabs"].as_object())
            else {
                return false;
            };
            let count = |tabs: &serde_json::Map<String, serde_json::Value>| {
                tabs.values()
                    .filter_map(serde_json::Value::as_array)
                    .map(Vec::len)
                    .sum::<usize>()
            };
            if count(planned) != count(placed) {
                return false;
            }
            planned.iter().all(|(kind, tabs)| {
                let (Some(tabs), Some(found)) = (
                    tabs.as_array(),
                    placed.get(kind).and_then(serde_json::Value::as_array),
                ) else {
                    return false;
                };
                tabs.len() == found.len()
                    && tabs.iter().all(|tab| {
                        found
                            .iter()
                            .any(|observed| packet_tab_matches(kind, tab, observed))
                    })
            })
        })
}

fn packet_tab_matches(
    kind: &str,
    expected: &serde_json::Value,
    actual: &serde_json::Value,
) -> bool {
    let number =
        |value: &serde_json::Value| value.as_u64().or_else(|| value.as_str()?.parse().ok());
    let boolean =
        |value: &serde_json::Value| value.as_bool().or_else(|| value.as_str()?.parse().ok());
    let flags = |left: &serde_json::Value, right: &serde_json::Value| {
        ["required", "locked"].iter().all(|field| {
            left.get(*field)
                .is_none_or(|value| boolean(value) == boolean(&right[*field]))
        })
    };
    let position = |left: &serde_json::Value, right: &serde_json::Value| {
        ["pageNumber", "xPosition", "yPosition", "width"]
            .iter()
            .all(|field| {
                left.get(*field)
                    .is_none_or(|value| number(value) == number(&right[*field]))
            })
    };
    if kind == "radioGroupTabs" {
        let (Some(choices), Some(placed)) =
            (expected["radios"].as_array(), actual["radios"].as_array())
        else {
            return false;
        };
        expected["groupName"] == actual["groupName"]
            && choices.len() == placed.len()
            && choices.iter().all(|choice| {
                placed.iter().any(|option| {
                    choice["value"] == option["value"]
                        && position(choice, option)
                        && flags(choice, option)
                })
            })
    } else {
        let entered_value_is_blank = !matches!(kind, "dateTabs" | "numberTabs" | "textTabs")
            || actual
                .get("value")
                .is_none_or(|value| value.is_null() || value.as_str().is_some_and(str::is_empty));
        [
            "tabLabel",
            "documentId",
            "conditionalParentLabel",
            "conditionalParentValue",
        ]
        .iter()
        .all(|field| {
            expected
                .get(*field)
                .is_none_or(|value| value == &actual[*field])
        }) && position(expected, actual)
            && flags(expected, actual)
            && entered_value_is_blank
    }
}

impl DocuSignSignatureProvider {
    /// Open DocuSign's sender view on envelope `id`.
    async fn sender_view(
        &self,
        id: &str,
        body: &serde_json::Value,
    ) -> Result<String, SignatureError> {
        let url = self.request_url(&format!(
            "v2.1/accounts/{}/envelopes/{id}/views/sender",
            self.account_id
        ))?;
        let resp = self
            .http
            .post(url)
            .bearer_auth(self.bearer_token().await?)
            .json(body)
            .send()
            .await
            .map_err(|e| SignatureError::Provider(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(SignatureError::Provider(format!(
                "docusign sender view responded {status}"
            )));
        }
        let view: RecipientViewResponse = resp
            .json()
            .await
            .map_err(|e| SignatureError::Provider(e.to_string()))?;
        Ok(view.url)
    }

    /// Create an unsent PDF draft before requesting the review view.
    pub(crate) async fn create_packet_draft(
        &self,
        body: &serde_json::Value,
    ) -> Result<Uuid, SignatureError> {
        let summary = self.post_envelope(Uuid::now_v7(), body).await?;
        if summary.status.as_deref() != Some("created") {
            return Err(SignatureError::Provider(
                "DocuSign did not return an unsent draft".into(),
            ));
        }
        summary.envelope_id.parse().map_err(|_| {
            SignatureError::Provider("DocuSign returned an invalid envelope ID".into())
        })
    }

    /// Read the draft's tabs from the same authenticated provider account.
    pub(crate) async fn verify_packet_placements(
        &self,
        envelope_id: Uuid,
        body: &serde_json::Value,
    ) -> Result<bool, SignatureError> {
        let actual = self
            .notation_envelope_json(
                &SignatureRequestId(envelope_id.to_string()),
                "/recipients?include_tabs=true",
            )
            .await?;
        let expected = &body["recipients"]["signers"];
        Ok(packet_placements_match(expected, &actual["signers"]))
    }

    async fn service_proof_request(
        &self,
        method: reqwest::Method,
        envelope: Uuid,
        suffix: &str,
    ) -> Result<reqwest::RequestBuilder, SignatureError> {
        let url = self.request_url(&format!(
            "v2.1/accounts/{}/envelopes/{envelope}{suffix}",
            self.account_id
        ))?;
        Ok(self
            .http
            .request(method, url)
            .timeout(std::time::Duration::from_secs(15))
            .bearer_auth(self.bearer_token().await?))
    }

    pub(crate) async fn lock_service_proof(
        &self,
        envelope: Uuid,
    ) -> Result<String, SignatureError> {
        let response: serde_json::Value = self
            .service_proof_request(reqwest::Method::POST, envelope, "/lock")
            .await?
            .json(&serde_json::json!({
                "lockType": "edit", "lockedByApp": "Navigator", "lockDurationInSeconds": "300"
            }))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| SignatureError::Unreachable)?
            .json()
            .await
            .map_err(|_| SignatureError::Unreachable)?;
        let token = response["lockToken"]
            .as_str()
            .filter(|token| !token.is_empty())
            .ok_or(SignatureError::Unreachable)?;
        Ok(serde_json::json!({"lockToken": token}).to_string())
    }

    pub(crate) async fn unlock_service_proof(&self, envelope: Uuid, lock: &str) {
        if let Ok(request) = self
            .service_proof_request(reqwest::Method::DELETE, envelope, "/lock")
            .await
        {
            // The provider also expires the lock if this response is lost.
            let _ = request.header("X-DocuSign-Edit", lock).send().await;
        }
    }

    pub(crate) async fn dispatch_locked_service_proof(
        &self,
        envelope: Uuid,
        lock: &str,
    ) -> Result<(), SignatureError> {
        let response: serde_json::Value = self
            .service_proof_request(reqwest::Method::PUT, envelope, "")
            .await?
            .header("X-DocuSign-Edit", lock)
            .json(&serde_json::json!({"status": "sent"}))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| SignatureError::Unreachable)?
            .json()
            .await
            .map_err(|_| SignatureError::Unreachable)?;
        if response["envelopeId"] == serde_json::json!(envelope)
            && response["errorDetails"]["errorCode"]
                .as_str()
                .is_none_or(str::is_empty)
        {
            Ok(())
        } else {
            Err(SignatureError::Unreachable)
        }
    }

    pub(crate) async fn verify_service_proof(
        &self,
        envelope_id: Uuid,
        review: &store::project_envelopes::service_proof::Review,
    ) -> Result<bool, SignatureError> {
        let id = SignatureRequestId(envelope_id.to_string());
        let actual = self
            .notation_envelope_json(&id, "/recipients?include_tabs=true")
            .await?;
        let Some(groups) = actual.as_object() else {
            return Ok(false);
        };
        let expected = &review.recipients["signers"];
        if groups.iter().any(|(key, recipients)| {
            key != "signers"
                && recipients
                    .as_array()
                    .is_some_and(|entries| !entries.is_empty())
        }) || !packet_placements_match(expected, &actual["signers"])
            || expected[0]["name"] != actual["signers"][0]["name"]
            || expected[0]["routingOrder"] != actual["signers"][0]["routingOrder"]
        {
            return Ok(false);
        }
        let pdf = self.get_envelope_document(&id.0, "1").await?;
        Ok(store::documents::sha256_hex(&pdf) == review.pdf_sha256)
    }

    pub(crate) async fn packet_sender_view(
        &self,
        envelope_id: Uuid,
        return_url: &str,
    ) -> Result<String, SignatureError> {
        let view = serde_json::json!({
            "returnUrl": return_url,
            "viewAccess": "envelope",
            "settings": { "startingScreen": "Tagger" }
        });
        self.sender_view(&envelope_id.to_string(), &view).await
    }

    pub(crate) fn account_id(&self) -> &str {
        &self.account_id
    }

    pub(crate) async fn connect_health(
        &self,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<ConnectHealth, SignatureError> {
        #[derive(Deserialize)]
        struct Configurations {
            #[serde(default)]
            configurations: Vec<Configuration>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Configuration {
            connect_id: String,
            allow_envelope_publish: Option<String>,
            requires_acknowledgement: Option<String>,
            enable_log: Option<String>,
        }

        #[derive(Deserialize)]
        struct Failures {
            #[serde(default)]
            failures: Vec<Failure>,
        }

        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Failure {
            connect_id: String,
        }

        let id = self
            .connect_configuration_id
            .ok_or_else(|| {
                SignatureError::Connection(
                    "set connect_configuration_id on the Firm connection".into(),
                )
            })?
            .to_string();
        let path = format!("v2.1/accounts/{}/connect", self.account_id);
        let token = self.bearer_token().await?;
        let configurations = self.http.get(self.request_url(&path)?).bearer_auth(&token);
        let failures = self
            .http
            .get(self.request_url(&format!("{path}/failures"))?)
            .bearer_auth(&token)
            .query(&[
                ("from_date", (now - chrono::Duration::days(1)).to_rfc3339()),
                ("to_date", now.to_rfc3339()),
            ]);
        let (configs, failures) = tokio::try_join!(
            connect_report::<Configurations>(configurations),
            connect_report::<Failures>(failures),
        )?;
        let selected = configs
            .configurations
            .iter()
            .find(|config| config.connect_id == id);
        Ok(ConnectHealth {
            active: selected
                .and_then(|config| config.allow_envelope_publish.as_deref()?.parse().ok()),
            require_acknowledgement: selected
                .is_some_and(|config| config.requires_acknowledgement.as_deref() == Some("true")),
            logging_enabled: selected
                .is_some_and(|config| config.enable_log.as_deref() == Some("true")),
            recent_failures: failures
                .failures
                .iter()
                .filter(|failure| failure.connect_id == id)
                .count(),
        })
    }

    /// List a bounded time slice, following DocuSign pagination on this
    /// same account and origin. The caller checkpoints only a complete slice.
    pub(crate) async fn completed_envelopes(
        &self,
        from: chrono::DateTime<chrono::Utc>,
        through: chrono::DateTime<chrono::Utc>,
    ) -> Result<Vec<Uuid>, SignatureError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            #[serde(default)]
            envelopes: Vec<Envelope>,
            #[serde(default)]
            next_uri: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Envelope {
            envelope_id: Uuid,
            status: String,
        }

        let path = format!("v2.1/accounts/{}/envelopes", self.account_id);
        let mut url = self.request_url(&path)?;
        let first_page_path = url.path().to_owned();
        url.query_pairs_mut()
            .append_pair("from_date", &from.to_rfc3339())
            .append_pair("to_date", &through.to_rfc3339())
            .append_pair("from_to_status", "completed")
            .append_pair("status", "completed")
            .append_pair("count", "100");
        let token = self.bearer_token().await?;
        let mut ids = Vec::new();
        for _ in 0..100 {
            let page: Page = self
                .http
                .get(url.clone())
                .timeout(std::time::Duration::from_secs(10))
                .bearer_auth(&token)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|_| SignatureError::Provider("DocuSign completion listing failed".into()))?
                .json()
                .await
                .map_err(|_| {
                    SignatureError::Provider("Invalid DocuSign completion listing".into())
                })?;
            ids.extend(
                page.envelopes
                    .into_iter()
                    .filter(|env| env.status == "completed")
                    .map(|env| env.envelope_id),
            );
            if page.next_uri.is_empty() {
                return Ok(ids);
            }
            let next = url
                .join(&page.next_uri)
                .map_err(|_| SignatureError::Provider("Invalid DocuSign pagination link".into()))?;
            if next.origin() != url.origin() || next.path() != first_page_path || next == url {
                return Err(SignatureError::Provider(
                    "Invalid DocuSign pagination link".into(),
                ));
            }
            url = next;
        }
        Err(SignatureError::Provider(
            "DocuSign completion listing exceeded its page limit".into(),
        ))
    }

    pub(crate) async fn envelope_project_hints(
        &self,
        id: Uuid,
    ) -> Result<(Vec<String>, Vec<String>), SignatureError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Fields {
            #[serde(default)]
            text_custom_fields: Vec<Field>,
        }
        #[derive(Deserialize)]
        struct Field {
            name: String,
            value: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Documents {
            #[serde(default)]
            envelope_documents: Vec<Document>,
        }
        #[derive(Deserialize)]
        struct Document {
            name: String,
        }
        let path = format!("v2.1/accounts/{}/envelopes/{id}", self.account_id);
        let token = self.bearer_token().await?;
        let get = |resource: &str| {
            self.request_url(&format!("{path}/{resource}"))
                .map(|url| self.http.get(url).bearer_auth(&token))
        };
        let (fields, documents) =
            tokio::try_join!(get("custom_fields")?.send(), get("documents")?.send(),).map_err(
                |_| SignatureError::Provider("DocuSign envelope metadata unavailable".into()),
            )?;
        let error = |_| SignatureError::Provider("DocuSign envelope metadata unavailable".into());
        let fields: Fields = fields
            .error_for_status()
            .map_err(error)?
            .json()
            .await
            .map_err(error)?;
        let documents: Documents = documents
            .error_for_status()
            .map_err(error)?
            .json()
            .await
            .map_err(error)?;
        let project_fields = fields
            .text_custom_fields
            .into_iter()
            .filter(|field| field.name.eq_ignore_ascii_case("project_code"))
            .map(|field| field.value)
            .collect();
        Ok((
            project_fields,
            documents
                .envelope_documents
                .into_iter()
                .map(|doc| doc.name)
                .collect(),
        ))
    }

    /// Void an envelope out for signature. DocuSign emails each recipient
    /// the reason.
    pub async fn void_envelope(&self, id: Uuid, reason: &str) -> Result<(), SignatureError> {
        let url = self.request_url(&format!("v2.1/accounts/{}/envelopes/{id}", self.account_id))?;
        let body = serde_json::json!({ "status": "voided", "voidedReason": reason });
        self.put_ok(url, &body, "void").await
    }

    /// Move a held draft to the recycle bin. DocuSign voids only sent
    /// envelopes; a draft was never shown to anyone, so it is deleted.
    pub async fn delete_draft(&self, id: Uuid) -> Result<(), SignatureError> {
        let url = self.request_url(&format!(
            "v2.1/accounts/{}/folders/recyclebin",
            self.account_id
        ))?;
        let body = serde_json::json!({ "envelopeIds": [id] });
        self.put_ok(url, &body, "draft delete").await
    }

    async fn put_ok(
        &self,
        url: reqwest::Url,
        body: &serde_json::Value,
        what: &str,
    ) -> Result<(), SignatureError> {
        let response = self
            .http
            .put(url)
            .bearer_auth(self.bearer_token().await?)
            .json(body)
            .send()
            .await
            .map_err(|error| SignatureError::Provider(error.to_string()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(());
        }
        let detail = response.text().await.unwrap_or_default();
        Err(SignatureError::Provider(format!(
            "docusign envelope {what} responded {status}: {detail}"
        )))
    }

    /// PUT an existing envelope's status to `sent` — the dispatch of a
    /// draft a previous prepare created.
    async fn dispatch_envelope(&self, envelope_id: &str) -> Result<(), SignatureError> {
        let url = self.request_url(&format!(
            "v2.1/accounts/{}/envelopes/{}",
            self.account_id, envelope_id
        ))?;
        let resp = self
            .http
            .put(url)
            .bearer_auth(self.bearer_token().await?)
            .json(&serde_json::json!({ "status": "sent" }))
            .send()
            .await
            .map_err(|e| SignatureError::Provider(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(SignatureError::Provider(format!(
                "docusign envelope dispatch responded {status}"
            )));
        }
        Ok(())
    }
}

#[async_trait]
impl SignatureProvider for DocuSignSignatureProvider {
    fn account_uuid(&self) -> Option<Uuid> {
        self.account_id().parse().ok()
    }

    fn delivers_live_signatures(&self) -> bool {
        self.request_url("").is_ok_and(|url| {
            url.host_str()
                .is_some_and(|host| host.ends_with(".docusign.net") && host != "demo.docusign.net")
        })
    }

    fn configured_signer(&self) -> Option<(&str, &str)> {
        Some((&self.signer_name, &self.signer_email))
    }

    async fn prepare_onboarding(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        manifest: &SignatureManifest,
    ) -> Result<SignatureRequestId, SignatureError> {
        let body =
            self.onboarding_envelope_body(notation_id, pdf, &prepare_envelope(pdf, manifest)?);
        validate_draft(&body, &body["recipients"], None, true)?;
        let summary = self.post_envelope(notation_id, &body).await?;
        Ok(SignatureRequestId(summary.envelope_id))
    }

    async fn verify_notation_draft(
        &self,
        request_id: &SignatureRequestId,
        firm: Option<&SignatureRecipient>,
        onboarding: bool,
    ) -> Result<(), SignatureError> {
        if firm.is_none() && !onboarding {
            return Ok(());
        }
        let envelope = self.notation_envelope_json(request_id, "").await?;
        match envelope["status"].as_str() {
            Some("created") => {
                if envelope["envelopeId"].as_str() != Some(&request_id.0) {
                    return Err(SignatureError::Provider(
                        "DocuSign returned a different envelope".into(),
                    ));
                }
                let recipients = self
                    .notation_envelope_json(request_id, "/recipients?include_extended=true")
                    .await?;
                validate_draft(&envelope, &recipients, firm, onboarding)
            }
            Some("sent" | "delivered" | "signed" | "completed" | "declined" | "voided") => Ok(()),
            _ => Err(SignatureError::Provider(
                "DocuSign has not confirmed the envelope's dispatch state".into(),
            )),
        }
    }

    async fn notation_signers(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<Vec<ExternalSigner>, SignatureError> {
        let mut recipients = self
            .notation_envelope_json(request_id, "/recipients")
            .await?;
        serde_json::from_value(recipients["signers"].take())
            .map_err(|_| SignatureError::Provider("Invalid DocuSign signers response".into()))
    }

    async fn read_external_envelope(&self, id: Uuid) -> Result<ExternalEnvelope, SignatureError> {
        #[derive(Deserialize)]
        struct Recipients {
            #[serde(default)]
            signers: Vec<ExternalSigner>,
        }

        let path = format!("v2.1/accounts/{}/envelopes/{id}", self.account_id);
        let token = self.bearer_token().await?;
        let get = |path: &str| {
            self.request_url(path)
                .map(|url| self.http.get(url).bearer_auth(&token))
        };
        let (envelope, recipients) = tokio::try_join!(
            get(&path)?.query(&[("include", "documents")]).send(),
            get(&format!("{path}/recipients"))?.send(),
        )
        .map_err(|error| SignatureError::Provider(error.to_string()))?;
        let mut envelope: ExternalEnvelope = envelope
            .error_for_status()
            .map_err(|error| SignatureError::Provider(error.to_string()))?
            .json()
            .await
            .map_err(|error| SignatureError::Provider(error.to_string()))?;
        if envelope.envelope_id != id {
            return Err(SignatureError::Provider(
                "DocuSign returned a different envelope".into(),
            ));
        }
        let recipients: Recipients = recipients
            .error_for_status()
            .map_err(|error| SignatureError::Provider(error.to_string()))?
            .json()
            .await
            .map_err(|error| SignatureError::Provider(error.to_string()))?;
        envelope.signers = recipients.signers;
        envelope.signers.sort_by_key(|signer| {
            signer
                .routing_order
                .as_deref()
                .and_then(|order| order.parse::<u32>().ok())
                .unwrap_or(u32::MAX)
        });
        Ok(envelope)
    }

    async fn send_for_signature(
        &self,
        notation_id: Uuid,
        pdf: &[u8],
        manifest: &SignatureManifest,
        mode: SendMode,
    ) -> Result<SignatureRequestId, SignatureError> {
        // `sent` dispatches; `created` holds the envelope as a draft. The
        // idempotency key is the same either way: a send that arrives after
        // a prepare dedupes onto the prepared envelope rather than creating
        // a second one.
        let status = match mode {
            SendMode::Send => "sent",
            SendMode::Prepare => "created",
        };
        let body =
            self.build_envelope_body(notation_id, pdf, &prepare_envelope(pdf, manifest)?, status);
        let summary = self.post_envelope(notation_id, &body).await?;
        // A send whose POST deduped onto a prepared draft — DocuSign
        // answered `created` — dispatches it now with the status PUT. A
        // POST that answered `sent` (fresh or already dispatched) is done.
        if mode == SendMode::Send && summary.status.as_deref() == Some("created") {
            self.dispatch_envelope(&summary.envelope_id).await?;
        }
        Ok(SignatureRequestId(summary.envelope_id))
    }

    async fn dispatch_prepared(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<(), SignatureError> {
        let url = self.request_url(&format!(
            "v2.1/accounts/{}/envelopes/{}",
            self.account_id, request_id.0
        ))?;
        let summary = self
            .http
            .get(url)
            .bearer_auth(self.bearer_token().await?)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|error| SignatureError::Provider(error.to_string()))?
            .json::<EnvelopeSummary>()
            .await
            .map_err(|error| SignatureError::Provider(error.to_string()))?;
        match summary.status.as_deref() {
            Some("created") => self.dispatch_envelope(&request_id.0).await,
            Some("sent" | "delivered" | "signed" | "completed" | "declined" | "voided") => Ok(()),
            _ => Err(SignatureError::Provider(
                "DocuSign has not confirmed the envelope's dispatch state".into(),
            )),
        }
    }

    async fn create_recipient_view(
        &self,
        request_id: &SignatureRequestId,
        view: &RecipientView,
    ) -> Result<String, SignatureError> {
        let url = self.request_url(&format!(
            "v2.1/accounts/{}/envelopes/{}/views/recipient",
            self.account_id, request_id.0
        ))?;
        // `authenticationMethod` is the audit label DocuSign records for
        // how the signer was authenticated upstream; "none" means the app
        // (Neon Law Navigator, behind its own OIDC login) vouched for them. The
        // email/userName/clientUserId triple resolves the captive
        // recipient created at envelope time.
        let body = serde_json::json!({
            "returnUrl": view.return_url,
            "authenticationMethod": "none",
            "email": view.email,
            "userName": view.name,
            "clientUserId": view.client_user_id,
        });
        let resp = self
            .http
            .post(url)
            .bearer_auth(self.bearer_token().await?)
            .json(&body)
            .send()
            .await
            .map_err(|e| SignatureError::Provider(e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(SignatureError::Provider(format!(
                "docusign recipient view responded {status}"
            )));
        }
        let view: RecipientViewResponse = resp
            .json()
            .await
            .map_err(|e| SignatureError::Provider(e.to_string()))?;
        Ok(view.url)
    }

    async fn create_sender_view(
        &self,
        request_id: &SignatureRequestId,
        return_url: &str,
    ) -> Result<String, SignatureError> {
        // Keep dispatch in Navigator so the notation enters its signing
        // state before any signer can complete the envelope.
        let body = serde_json::json!({
            "returnUrl": return_url,
            "viewAccess": "envelope",
            "settings": {
                "startingScreen": "Tagger",
                "sendButtonAction": "redirect",
                "showBackButton": "false",
                "showDiscardAction": "false",
                "showSignNow": "false",
                "recipientSettings": { "showEditRecipients": "false" },
                "documentSettings": {
                    "showEditDocuments": "false",
                    "showEditPages": "false"
                }
            }
        });
        self.sender_view(&request_id.0, &body).await
    }

    async fn fetch_completed_documents(
        &self,
        request_id: &SignatureRequestId,
    ) -> Result<CompletedDocuments, SignatureError> {
        // `combined` is every signed document merged into one PDF;
        // `certificate` is the Certificate of Completion.
        let signed_pdf = self
            .get_envelope_document(&request_id.0, "combined")
            .await?;
        let certificate_pdf = self
            .get_envelope_document(&request_id.0, "certificate")
            .await?;
        Ok(CompletedDocuments {
            signed_pdf,
            certificate_pdf,
        })
    }
}

/// DocuSign sends `null` for absent fields, including `nextUri` on the last page.
fn null_as_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocuSignContactErrorDetails {
    #[serde(default, deserialize_with = "null_as_default")]
    error_code: String,
    #[serde(default, deserialize_with = "null_as_default")]
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocuSignContactItem {
    #[serde(default, deserialize_with = "null_as_default")]
    contact_id: String,
    #[serde(default, deserialize_with = "null_as_default")]
    name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    emails: Vec<String>,
    #[serde(default)]
    error_details: Option<DocuSignContactErrorDetails>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocuSignContactListResponse {
    #[serde(default, deserialize_with = "null_as_default")]
    contacts: Vec<DocuSignContactItem>,
    #[serde(default, deserialize_with = "null_as_default")]
    next_uri: String,
}

/// A contact sync holds a database lock across these calls, so each has a deadline.
const CONTACT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

fn validate_contact_item(
    item: &DocuSignContactItem,
    require_id: bool,
) -> Result<(), store::docusign_contacts::DocuSignContactsError> {
    use store::docusign_contacts::DocuSignContactsError;
    if let Some(err) = &item.error_details {
        let code = err.error_code.trim();
        let message = err.message.trim();
        if (!code.is_empty() && !code.eq_ignore_ascii_case("SUCCESS"))
            || (code.is_empty() && !message.is_empty())
        {
            return Err(DocuSignContactsError::Provider(format!(
                "docusign contact error {code}: {message}"
            )));
        }
    }
    if require_id && item.contact_id.trim().is_empty() {
        return Err(DocuSignContactsError::Provider(
            "docusign contact response omitted contactId".into(),
        ));
    }
    Ok(())
}

impl From<DocuSignContactItem> for store::docusign_contacts::DocuSignContact {
    fn from(item: DocuSignContactItem) -> Self {
        Self {
            contact_id: item.contact_id,
            name: item.name,
            emails: item.emails,
        }
    }
}

#[async_trait]
impl store::docusign_contacts::DocuSignAddressBook for DocuSignSignatureProvider {
    async fn list_contacts(
        &self,
    ) -> Result<
        Vec<store::docusign_contacts::DocuSignContact>,
        store::docusign_contacts::DocuSignContactsError,
    > {
        use std::collections::BTreeSet;
        use store::docusign_contacts::DocuSignContactsError;

        let path = format!("v2.1/accounts/{}/contacts", self.account_id);
        let mut url = self
            .request_url(&path)
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let contacts_suffix = format!("/accounts/{}/contacts", self.account_id);
        let token = self
            .bearer_token()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;

        let mut contacts = Vec::new();
        let mut seen = BTreeSet::new();
        for _ in 0..100 {
            if !seen.insert(url.as_str().to_owned()) {
                return Err(DocuSignContactsError::Provider(
                    "docusign contacts pagination stalled".into(),
                ));
            }
            let response = self
                .http
                .get(url.clone())
                .timeout(CONTACT_REQUEST_TIMEOUT)
                .bearer_auth(&token)
                .send()
                .await
                .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
            if !response.status().is_success() {
                let status = response.status();
                let body = response.text().await.unwrap_or_default();
                return Err(DocuSignContactsError::Provider(format!(
                    "list contacts HTTP {status}: {body}"
                )));
            }
            let payload: DocuSignContactListResponse = response
                .json()
                .await
                .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
            for item in payload.contacts {
                validate_contact_item(&item, false)?;
                contacts.push(item.into());
            }
            let next_uri = payload.next_uri.trim();
            if next_uri.is_empty() {
                return Ok(contacts);
            }
            let next = url.join(next_uri).map_err(|_| {
                DocuSignContactsError::Provider("invalid docusign contacts pagination link".into())
            })?;
            // DocuSign may omit the `/restapi/v2.1` prefix, so only the query is taken from the link.
            if next.origin() != url.origin()
                || !next.path().ends_with(&contacts_suffix)
                || next.query().is_none()
            {
                return Err(DocuSignContactsError::Provider(
                    "invalid docusign contacts pagination link".into(),
                ));
            }
            url.set_query(next.query());
        }
        Err(DocuSignContactsError::Provider(
            "docusign contacts listing exceeded page limit".into(),
        ))
    }

    async fn create_contact(
        &self,
        name: &str,
        emails: &[String],
    ) -> Result<
        store::docusign_contacts::DocuSignContact,
        store::docusign_contacts::DocuSignContactsError,
    > {
        use store::docusign_contacts::DocuSignContactsError;
        let path = format!("v2.1/accounts/{}/contacts", self.account_id);
        let url = self
            .request_url(&path)
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let token = self
            .bearer_token()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let response = self
            .http
            .post(url)
            .timeout(CONTACT_REQUEST_TIMEOUT)
            .bearer_auth(token)
            .json(&serde_json::json!({
                "contactList": [{
                    "name": name,
                    "emails": emails,
                }]
            }))
            .send()
            .await
            .map_err(|e| DocuSignContactsError::ReplyLost(e.to_string()))?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(DocuSignContactsError::Provider(format!(
                "create contact HTTP {status}: {body}"
            )));
        }
        let payload: DocuSignContactListResponse = response
            .json()
            .await
            .map_err(|e| DocuSignContactsError::ReplyLost(e.to_string()))?;
        let item = payload.contacts.into_iter().next().ok_or_else(|| {
            DocuSignContactsError::Provider("create contact returned empty list".into())
        })?;
        validate_contact_item(&item, true)?;
        Ok(item.into())
    }

    async fn update_contact(
        &self,
        contact_id: &str,
        name: &str,
        emails: &[String],
    ) -> Result<
        store::docusign_contacts::DocuSignContact,
        store::docusign_contacts::DocuSignContactsError,
    > {
        use store::docusign_contacts::DocuSignContactsError;
        let path = format!("v2.1/accounts/{}/contacts", self.account_id);
        let url = self
            .request_url(&path)
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let token = self
            .bearer_token()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let response = self
            .http
            .put(url)
            .timeout(CONTACT_REQUEST_TIMEOUT)
            .bearer_auth(token)
            .json(&serde_json::json!({
                "contactList": [{
                    "contactId": contact_id,
                    "name": name,
                    "emails": emails,
                }]
            }))
            .send()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().await.unwrap_or_default();
            return Err(DocuSignContactsError::Provider(format!(
                "update contact HTTP {status}: {body}"
            )));
        }
        let payload: DocuSignContactListResponse = response
            .json()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        if let Some(item) = payload.contacts.into_iter().next() {
            validate_contact_item(&item, true)?;
            Ok(item.into())
        } else {
            Ok(store::docusign_contacts::DocuSignContact {
                contact_id: contact_id.to_owned(),
                name: name.to_owned(),
                emails: emails.to_vec(),
            })
        }
    }

    async fn delete_contact(
        &self,
        contact_id: &str,
    ) -> Result<(), store::docusign_contacts::DocuSignContactsError> {
        use store::docusign_contacts::DocuSignContactsError;
        let path = format!("v2.1/accounts/{}/contacts/{contact_id}", self.account_id);
        let url = self
            .request_url(&path)
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let token = self
            .bearer_token()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let response = self
            .http
            .delete(url)
            .timeout(CONTACT_REQUEST_TIMEOUT)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(());
        }
        let body = response
            .text()
            .await
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        if !status.is_success() {
            return Err(DocuSignContactsError::Provider(format!(
                "delete contact HTTP {status}: {body}"
            )));
        }
        if body.trim().is_empty() {
            return Ok(());
        }
        let payload: DocuSignContactListResponse = serde_json::from_str(&body)
            .map_err(|e| DocuSignContactsError::Provider(e.to_string()))?;
        payload
            .contacts
            .iter()
            .try_for_each(|item| validate_contact_item(item, false))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        prepare_envelope, prepare_tabs, tabs_object, validate_anchors, CachedToken,
        DocuSignSignatureProvider, EnvelopeStatus, FakeSignatureProvider, Fault, Faults,
        RecipientView, SendMode, SignatureError, SignatureField, SignatureFieldKind,
        SignatureManifest, SignatureProvider, SignatureProviderKind,
        SignatureProviderSelectionError, SignatureRecipient, SignatureRequestId, WebhookTarget,
        SIGNATURE_PROVIDER_ENV,
    };
    use crate::docusign_auth::{test_priv_pem, DocuSignJwtAuth};
    use crate::signature_render::expand_signatures;
    use base64::Engine;
    use uuid::Uuid;
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const ID1: Uuid = Uuid::from_u128(1);
    const ID2: Uuid = Uuid::from_u128(2);
    const ID42: Uuid = Uuid::from_u128(42);
    const ID43: Uuid = Uuid::from_u128(43);

    /// Empty manifest — the pre-anchor fallback path.
    fn no_manifest() -> SignatureManifest {
        SignatureManifest::default()
    }

    /// A real Typst-rendered PDF whose text layer carries every anchor of
    /// [`retainer_manifest`] — the same invisible-white-text expansion the
    /// retainer walk produces (`signature_render::anchor_string`), so the
    /// fake's anchor validation sees exactly what production sees.
    fn rendered_anchor_pdf() -> Vec<u8> {
        let anchors = retainer_manifest()
            .fields
            .iter()
            .map(|f| f.anchor.as_str())
            .collect::<Vec<_>>()
            .join(" \\ ");
        pdf::render(&format!(
            "= Test retainer\n\n#text(fill: white, size: 4pt)[{anchors}]\n"
        ))
        .expect("anchor PDF renders")
    }

    /// A two-party retainer manifest: the client (routing 1) signs and
    /// dates; the firm (routing 2) countersigns.
    fn retainer_manifest() -> SignatureManifest {
        SignatureManifest {
            recipients: vec![
                SignatureRecipient {
                    role: "client".into(),
                    email: "libra@example.com".into(),
                    name: "Libra".into(),
                    routing_order: 1,
                    // The client signs embedded (in-portal), so they are
                    // captive — keyed on a stable per-notation handle.
                    client_user_id: Some("notation-client".into()),
                },
                SignatureRecipient {
                    role: "firm".into(),
                    email: "attorney@neonlaw.com".into(),
                    name: "Attorney".into(),
                    routing_order: 2,
                    // The firm countersigns from its inbox (emailed).
                    client_user_id: None,
                },
            ],
            fields: vec![
                SignatureField {
                    recipient_role: "client".into(),
                    kind: SignatureFieldKind::Signature,
                    anchor: "nlsig-client-signature-1".into(),
                },
                SignatureField {
                    recipient_role: "client".into(),
                    kind: SignatureFieldKind::Date,
                    anchor: "nlsig-client-date-1".into(),
                },
                SignatureField {
                    recipient_role: "firm".into(),
                    kind: SignatureFieldKind::Signature,
                    anchor: "nlsig-firm-signature-1".into(),
                },
            ],
        }
    }

    // --- Explicit, fail-closed selection ---------------------------------
    //
    // The trap these tests pin shut: a "send for signature" button that
    // quietly wrote fake envelopes. Selection must be an explicit boot
    // decision with no default, and the fake must refuse production.

    fn selection(
        get: &[(&str, &str)],
    ) -> Result<SignatureProviderKind, SignatureProviderSelectionError> {
        let owned: Vec<(String, String)> = get
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        SignatureProviderKind::from_lookup(move |name| {
            owned
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        })
    }

    #[test]
    fn an_unset_provider_refuses_to_boot_naming_the_accepted_values() {
        let err = selection(&[]).unwrap_err();
        assert_eq!(err, SignatureProviderSelectionError::Unset);
        assert!(err.to_string().contains(SIGNATURE_PROVIDER_ENV));
        assert!(err.to_string().contains("`fake`"));
        assert!(err.to_string().contains("`docusign`"));
    }

    #[test]
    fn an_empty_provider_value_is_as_good_as_unset() {
        assert_eq!(
            selection(&[(SIGNATURE_PROVIDER_ENV, "")]).unwrap_err(),
            SignatureProviderSelectionError::Unset
        );
    }

    #[test]
    fn an_unknown_provider_value_refuses_to_boot_naming_what_arrived() {
        let err = selection(&[(SIGNATURE_PROVIDER_ENV, "stub")]).unwrap_err();
        assert_eq!(
            err,
            SignatureProviderSelectionError::Unknown("stub".to_string())
        );
        assert!(err.to_string().contains("stub"));
        assert!(err.to_string().contains("no implicit default"));
    }

    #[test]
    fn the_fake_refuses_a_production_environment() {
        // An unset NAVIGATOR_ENVIRONMENT IS the production profile, so
        // the fake refuses there too — no dev-only var gets a default.
        assert_eq!(
            selection(&[(SIGNATURE_PROVIDER_ENV, "fake")]).unwrap_err(),
            SignatureProviderSelectionError::FakeInProduction
        );
        assert_eq!(
            selection(&[
                (SIGNATURE_PROVIDER_ENV, "fake"),
                ("NAVIGATOR_ENVIRONMENT", "production"),
            ])
            .unwrap_err(),
            SignatureProviderSelectionError::FakeInProduction
        );
    }

    #[test]
    fn the_fake_selects_in_a_dev_environment() {
        assert_eq!(
            selection(&[
                (SIGNATURE_PROVIDER_ENV, "fake"),
                ("NAVIGATOR_ENVIRONMENT", "dev"),
            ])
            .unwrap(),
            SignatureProviderKind::Fake
        );
    }

    #[test]
    fn docusign_selects_without_checking_the_environment_profile() {
        // The real provider is valid in every profile, production
        // included — selection for it never inspects NAVIGATOR_ENVIRONMENT.
        assert_eq!(
            selection(&[(SIGNATURE_PROVIDER_ENV, "docusign")]).unwrap(),
            SignatureProviderKind::DocuSign
        );
        assert_eq!(
            selection(&[
                (SIGNATURE_PROVIDER_ENV, "docusign"),
                ("NAVIGATOR_ENVIRONMENT", "production"),
            ])
            .unwrap(),
            SignatureProviderKind::DocuSign
        );
    }

    #[tokio::test]
    async fn docusign_reads_anchored_tabs_from_the_authenticated_draft() {
        use wiremock::{
            matchers::{header, method, path, query_param},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let provider = docusign(server.uri());
        let envelope = uuid::Uuid::now_v7().to_string();
        Mock::given(method("GET"))
            .and(path(format!(
                "/v2.1/accounts/{}/envelopes/{envelope}/recipients",
                provider.account_id()
            )))
            .and(header("authorization", "Bearer TOKEN"))
            .and(query_param("include_tabs", "true"))
            .and(query_param("include_anchor_tab_locations", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "signers": [
                    {"routingOrder": "1", "tabs": {
                        "signHereTabs": [{
                            "anchorString": "nlsig-client-signature-1",
                            "pageNumber": "1", "documentId": "1",
                            "xPosition": "80", "yPosition": "180", "value": "private"
                        }],
                        "dateSignedTabs": [{
                            "anchorString": "nlsig-client-date-1",
                            "pageNumber": "1", "documentId": "1",
                            "xPosition": "190", "yPosition": "180"
                        }]
                    }},
                    {"routingOrder": "2", "tabs": {
                        "signHereTabs": [{"anchorString": "nlsig-firm-signature-1","pageNumber": "2","documentId": "1"}],
                        "dateSignedTabs": [{"anchorString": "nlsig-firm-date-1","pageNumber": "2","documentId": "1"}]
                    }}
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let roles = [(1, "client".into()), (2, "firm".into())].into();
        let fields = provider
            .notation_tab_placements(&super::SignatureRequestId(envelope), &roles)
            .await
            .unwrap();
        assert_eq!(fields.len(), 4);
        assert_eq!(fields[0].role.as_deref(), Some("client"));
        assert_eq!(
            (fields[0].page, fields[0].x, fields[0].y),
            (Some(1), Some(80), Some(180))
        );
        assert_eq!(fields[2].role.as_deref(), Some("firm"));
        assert_eq!(fields[2].page, Some(2));
        assert!(!serde_json::to_string(&fields).unwrap().contains("private"));
    }

    #[tokio::test]
    async fn docusign_packet_verifies_the_unsent_drafts_absolute_input_fields() {
        use model::project_envelope_fields::FieldSpec;
        use serde_json::json;
        use wiremock::{
            matchers::{body_partial_json, header, method, path, query_param},
            Mock, MockServer, ResponseTemplate,
        };

        let fields: FieldSpec = serde_json::from_value(json!({
            "fields": [
                {"role":"signer-1","kind":"text","label":"one","position":{"page":1,"x":30,"y":80},"width":100},
                {"role":"signer-1","kind":"text","label":"two","position":{"page":1,"x":30,"y":110}},
                {"role":"signer-1","kind":"text","label":"three","position":{"page":2,"x":30,"y":160},
                 "when":{"group":"group_a","value":"accepted"}},
                {"role":"signer-1","kind":"date_signed","label":"signed","position":{"page":2,"x":300,"y":450}},
                {"role":"signer-1","kind":"date","label":"mailing_date","position":{"page":2,"x":100,"y":400}},
                {"role":"signer-1","kind":"phone","label":"callback","position":{"page":1,"x":30,"y":140}},
                {"role":"signer-1","kind":"radio","label":"group_a","choices":[
                    {"value":"accepted","position":{"page":2,"x":30,"y":90}},
                    {"value":"declined","position":{"page":2,"x":30,"y":110}}
                ]},
                {"role":"signer-1","kind":"radio","label":"group_b","choices":[
                    {"value":"first","position":{"page":2,"x":200,"y":80}},
                    {"value":"second","position":{"page":2,"x":200,"y":110}}
                ]}
            ]
        })).unwrap();
        model::project_envelope_fields::validate(&fields.fields, 2, |role| role == "signer-1")
            .unwrap();
        let mut tabs = json!({"signHereTabs": [{
            "tabLabel":"signature", "pageNumber":"2", "documentId":"1", "xPosition":"100", "yPosition":"450"
        }]});
        for field in fields.fields {
            let collection = field.kind.docusign_collection();
            if tabs[collection].is_null() {
                tabs[collection] = json!([]);
            }
            tabs[collection]
                .as_array_mut()
                .unwrap()
                .push(field.docusign());
        }
        let signers = json!([{"recipientId": "1", "email":"declarant@example.test", "tabs": tabs}]);
        let body = json!({"status": "created", "recipients": {"signers": signers}});
        let server = MockServer::start().await;
        let provider = docusign(server.uri());
        let envelope = uuid::Uuid::from_u128(1);
        let collection = format!("/v2.1/accounts/{}/envelopes", provider.account_id());
        Mock::given(method("POST"))
            .and(path(collection.clone()))
            .and(header("authorization", "Bearer TOKEN"))
            .and(body_partial_json(body.clone()))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(json!({"envelopeId": envelope, "status":"created"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{collection}/{envelope}/recipients")))
            .and(header("authorization", "Bearer TOKEN"))
            .and(query_param("include_tabs", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"signers": signers})))
            .expect(1)
            .mount(&server)
            .await;
        let draft = provider.create_packet_draft(&body).await.unwrap();
        assert!(provider
            .verify_packet_placements(draft, &body)
            .await
            .unwrap());
        let mut moved = signers.clone();
        moved[0]["tabs"]["textTabs"][0]["xPosition"] = json!("31");
        assert!(!super::packet_placements_match(&signers, &moved));
        for (key, value) in [
            ("value", json!("2026-12-12")),
            ("locked", json!(true)),
            ("required", json!(false)),
        ] {
            let mut changed = signers.clone();
            changed[0]["tabs"]["dateTabs"][0][key] = value;
            assert!(!super::packet_placements_match(&signers, &changed));
        }
        let mut changed = signers.clone();
        changed[0]["email"] = json!("other@example.test");
        assert!(!super::packet_placements_match(&signers, &changed));
    }

    #[tokio::test]
    async fn connect_health_counts_only_failures_for_the_selected_configuration() {
        use wiremock::{
            matchers::{method, path, query_param},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let mut provider = docusign(server.uri());
        provider.connect_configuration_id = Some(42);
        let account = provider.account_id();
        Mock::given(method("GET"))
            .and(path(format!("/v2.1/accounts/{account}/connect")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "configurations": [
                    {"connectId": "41", "allowEnvelopePublish": "true"},
                    {"connectId": "42", "allowEnvelopePublish": "false"}
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;
        let now = chrono::Utc::now();
        Mock::given(method("GET"))
            .and(path(format!("/v2.1/accounts/{account}/connect/failures")))
            .and(query_param("to_date", now.to_rfc3339()))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "failures": [
                    {"connectId": "42"}, {"connectId": "42"}, {"connectId": "42"},
                    {"connectId": "41", "subject": "example-envelope"}
                ]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let health = provider.connect_health(now).await.unwrap();
        assert_eq!(health.active, Some(false));
        assert_eq!(health.recent_failures, 3);
    }

    #[tokio::test]
    async fn account_completion_listing_follows_only_same_account_pages() {
        use wiremock::{
            matchers::{header, method, path, query_param},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let provider = super::DocuSignSignatureProvider::new(
            server.uri(),
            "example-account",
            "example-token",
            "signer@example.com",
            "Example Signer",
        );
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let route = "/v2.1/accounts/example-account/envelopes";
        Mock::given(method("GET"))
            .and(path(route))
            .and(header("authorization", "Bearer example-token"))
            .and(query_param("from_to_status", "completed"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelopes": [{"envelopeId": first, "status": "completed"}],
                "nextUri": format!("{route}?start_position=1"),
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route))
            .and(query_param("start_position", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelopes": [{"envelopeId": second, "status": "completed"}],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let through = chrono::Utc::now();
        assert_eq!(
            provider
                .completed_envelopes(through - chrono::Duration::minutes(10), through)
                .await
                .unwrap(),
            vec![first, second]
        );
    }

    #[tokio::test]
    async fn fake_records_each_call_with_notation_id_and_pdf_len() {
        let fake = FakeSignatureProvider::new();
        let pdf = rendered_anchor_pdf();
        let id1 = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect("validated anchors pass");
        let id2 = fake
            .send_for_signature(
                ID43,
                b"<longer pdf bytes here>",
                &no_manifest(),
                SendMode::Send,
            )
            .await
            .unwrap();

        assert_ne!(id1, id2, "each call gets a distinct id");
        assert_eq!(id1.0, format!("fake-{ID42}-1"));
        assert_eq!(id2.0, format!("fake-{ID43}-2"));

        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].notation_id, ID42);
        assert_eq!(calls[0].pdf_bytes_len, pdf.len());
        // The manifest threads through verbatim so the step can assert it.
        assert_eq!(calls[0].manifest, retainer_manifest());
        assert_eq!(calls[1].notation_id, ID43);
        assert_eq!(calls[1].pdf_bytes_len, b"<longer pdf bytes here>".len());
        assert!(calls[1].manifest.is_empty());
    }

    #[tokio::test]
    async fn fake_persists_the_envelope_and_reads_it_back() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        let pdf = rendered_anchor_pdf();
        let id = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect("send succeeds");

        // The envelope is durable JSON under the root, not just a call
        // record: read it back from a fresh provider over the same root.
        let reread = FakeSignatureProvider::new_in(temp.path())
            .envelope(&id)
            .expect("envelope parses")
            .expect("envelope exists on disk");
        assert_eq!(reread.id, id.0);
        assert_eq!(reread.notation_id, ID42);
        assert_eq!(reread.status, EnvelopeStatus::Sent);
        assert_eq!(reread.recipients, retainer_manifest().recipients);
        assert_eq!(reread.fields, retainer_manifest().fields);
        assert_eq!(
            reread.pdf_bytes().expect("decodes"),
            pdf,
            "the exact bytes the sender approved are stored"
        );

        // And the listing sees it too, newest last.
        let all = FakeSignatureProvider::new_in(temp.path())
            .envelopes()
            .expect("listing reads");
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].id, id.0);
    }

    #[tokio::test]
    async fn a_missing_anchor_refuses_the_send_and_persists_nothing() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        // A real PDF whose text layer does NOT carry the manifest's
        // anchors — exactly the silently-unsigned-document shape the
        // validation exists to refuse.
        let pdf = pdf::render("= No anchors here\n").expect("renders");

        let err = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect_err("missing anchors are a hard error");
        let missing = match err {
            SignatureError::AnchorValidation(message) => message,
            other => {
                panic!("expected AnchorValidation, got {other:?}")
            }
        };
        assert!(missing.contains("nlsig-client-signature-1"), "{missing}");
        assert!(missing.contains("nlsig-firm-signature-1"), "{missing}");

        // Nothing was sent unsigned: no envelope on disk, no call record.
        assert!(
            fake.envelope(&SignatureRequestId(format!("fake-{ID42}-1")))
                .expect("read succeeds")
                .is_none(),
            "no envelope may exist for a refused send"
        );
        assert!(fake.envelopes().expect("listing reads").is_empty());
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn anchor_validation_passes_on_the_rendered_retainer() {
        // The same expansion the retainer walk ships: every declared
        // anchor is present in the rendered document's text layer.
        let pdf = rendered_anchor_pdf();
        validate_anchors(&pdf, &retainer_manifest().fields).expect("all anchors present");
    }

    #[test]
    fn a_tenth_anchor_does_not_count_as_the_first() {
        // Ten initials print `…-1` and `…-10`: a substring count reads `…-1`
        // twice. Each is one whole word, so the PDF validates, and every tab
        // asks DocuSign to match the whole word too.
        let body = "{{client.initials}} ".repeat(10);
        let (typst, fields) = expand_signatures(&body);
        let pdf = pdf::render(&typst).expect("renders");
        validate_anchors(&pdf, &fields).expect("each anchor is printed once");
        let tabs = tabs_object("client", &fields).expect("the client initials");
        let placed = tabs[SignatureFieldKind::Initials.tabs_key()]
            .as_array()
            .expect("initials tabs");
        assert_eq!(placed.len(), 10);
        assert_eq!(
            placed[0],
            serde_json::json!({
                "anchorString": "nlsig-client-initials-1",
                "anchorUnits": "pixels",
                "anchorYOffset": "-6",
                "anchorMatchWholeWord": "true",
                "anchorIgnoreIfNotPresent": "false",
            })
        );
    }

    #[test]
    fn a_pdf_printing_anchors_the_manifest_does_not_declare_is_refused() {
        // Rendered from a body with a second client signature, but the
        // manifest names one: the PDF and the manifest came from different
        // bodies, so no tab position can be trusted.
        let (typst, _) =
            expand_signatures("{{client.signature}} {{client.signature}} {{client.date}}");
        let pdf = pdf::render(&typst).expect("renders");
        let (_, declared) = expand_signatures("{{client.signature}} {{client.date}}");
        let err = validate_anchors(&pdf, &declared).expect_err("an undeclared anchor refuses");
        let SignatureError::AnchorValidation(message) = err else {
            panic!("expected AnchorValidation, got {err:?}")
        };
        assert!(
            message.contains("nlsig-client-signature-2 (printed but declared by no field)"),
            "{message}"
        );
    }

    #[test]
    fn an_anchor_printed_twice_is_refused() {
        let (once, fields) = expand_signatures("{{client.signature}}");
        let pdf = pdf::render(&format!("{once}\n\n{once}")).expect("renders");
        let err = validate_anchors(&pdf, &fields).expect_err("a doubled anchor refuses");
        assert!(
            err.to_string()
                .contains("nlsig-client-signature-1 (found 2 occurrences)"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn fake_calls_snapshot_is_shareable_after_more_calls() {
        let stub = FakeSignatureProvider::new();
        stub.send_for_signature(ID1, b"a", &no_manifest(), SendMode::Send)
            .await
            .unwrap();
        let snap = stub.calls();
        stub.send_for_signature(ID2, b"b", &no_manifest(), SendMode::Send)
            .await
            .unwrap();
        assert_eq!(snap.len(), 1, "snapshot doesn't see later calls");
        assert_eq!(stub.calls().len(), 2);
    }

    // --- LAW-270: prepare holds a draft; send dispatches it ---------------

    #[tokio::test]
    async fn fake_prepare_persists_a_draft_that_has_never_been_dispatched() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        let pdf = rendered_anchor_pdf();

        let id = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Prepare)
            .await
            .expect("validated draft prepares");

        // The envelope exists — durable JSON, same shape as a sent one —
        // but its status says it was never dispatched.
        let envelope = fake
            .envelope(&id)
            .expect("envelope parses")
            .expect("prepared envelope exists on disk");
        assert_eq!(envelope.status, EnvelopeStatus::Prepared);
        assert!(envelope.webhook_status.is_none());

        // Nothing was sent: no sign page exists for any recipient to open.
        for recipient in &retainer_manifest().recipients {
            assert!(
                !fake.signing_page_path(&id.0, &recipient.email).exists(),
                "a draft must not mint signer pages"
            );
        }
    }

    #[tokio::test]
    async fn fake_reprepare_reuses_the_draft_and_creates_no_second_envelope() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        let pdf = rendered_anchor_pdf();

        let first = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Prepare)
            .await
            .unwrap();
        let second = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Prepare)
            .await
            .unwrap();

        assert_eq!(first, second, "a re-prepare reuses the draft");
        assert_eq!(fake.envelopes().expect("listing reads").len(), 1);
    }

    #[tokio::test]
    async fn fake_send_promotes_the_prepared_draft_instead_of_creating_a_second_envelope() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        let pdf = rendered_anchor_pdf();

        let prepared = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Prepare)
            .await
            .unwrap();
        let sent = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .unwrap();

        // Same envelope, promoted — not a second one with a new id.
        assert_eq!(prepared, sent);
        let all = fake.envelopes().expect("listing reads");
        assert_eq!(
            all.len(),
            1,
            "one envelope per notation across prepare→send"
        );
        assert_eq!(all[0].status, EnvelopeStatus::Sent);

        // The dispatch is what mints the signers' pages.
        for recipient in &retainer_manifest().recipients {
            assert!(fake.signing_page_path(&sent.0, &recipient.email).exists());
        }

        // Both calls are recorded with the mode that arrived.
        let calls = fake.calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].mode, SendMode::Prepare);
        assert_eq!(calls[1].mode, SendMode::Send);
    }

    #[tokio::test]
    async fn fake_prepare_runs_the_same_anchor_validation_and_persists_nothing() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        // A real PDF whose text layer does NOT carry the manifest's
        // anchors — a draft is refused exactly like a send.
        let pdf = pdf::render("= No anchors here\n").expect("renders");

        let err = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Prepare)
            .await
            .expect_err("missing anchors refuse the draft");
        assert!(
            matches!(err, SignatureError::AnchorValidation(_)),
            "expected AnchorValidation, got {err:?}"
        );

        // Nothing was written: no envelope, no call record.
        assert!(fake.envelopes().expect("listing reads").is_empty());
        assert!(fake.calls().is_empty());
    }

    fn docusign(base_url: String) -> DocuSignSignatureProvider {
        DocuSignSignatureProvider::new(
            base_url,
            "acct-guid",
            "TOKEN",
            "signer@example.com",
            "Signer",
        )
    }

    #[test]
    fn client_mailbox_policy_distinguishes_live_and_demo_delivery() {
        for (endpoint, live) in [
            ("https://na2.docusign.net/restapi", true),
            ("https://demo.docusign.net/restapi", false),
            ("http://127.0.0.1:8080/restapi", false),
        ] {
            assert_eq!(docusign(endpoint.into()).delivers_live_signatures(), live);
        }
    }

    #[tokio::test]
    async fn plain_http_base_is_refused_outside_loopback() {
        // The provider transmits account and envelope ids in the request
        // URL; a plain-HTTP base must fail the call rather than send them
        // in cleartext. Loopback bases keep the wiremock tests working.
        let ds = docusign("http://demo.docusign.net/restapi".into());
        let err = ds
            .create_sender_view(
                &SignatureRequestId("env-1".into()),
                "https://app.example/return",
            )
            .await
            .expect_err("plain-http base must be refused");
        assert!(err.to_string().contains("must be HTTPS"));
    }

    #[test]
    fn cached_token_is_fresh_strictly_before_refresh_at() {
        let ct = CachedToken {
            token: "tok".into(),
            refresh_at: 100,
        };
        assert_eq!(ct.fresh_at(99), Some("tok"), "fresh before refresh_at");
        assert_eq!(ct.fresh_at(100), None, "must re-mint at the boundary");
        assert_eq!(ct.fresh_at(101), None, "must re-mint past expiry");
    }

    #[tokio::test]
    async fn jwt_backed_provider_mints_once_then_serves_from_cache() {
        let server = MockServer::start().await;
        // The OAuth token endpoint is hit exactly once across both sends:
        // the second send must reuse the cached, still-fresh token.
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token": "minted-abc",
                "token_type": "Bearer",
                "expires_in": 3600,
            })))
            .expect(1)
            .mount(&server)
            .await;
        // Every envelope POST must carry the minted token as its bearer.
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/acct-guid/envelopes"))
            .and(header("authorization", "Bearer minted-abc"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "envelopeId": "env-1",
            })))
            .mount(&server)
            .await;

        let auth = DocuSignJwtAuth::new("ik", "user", server.uri(), test_priv_pem().into_bytes())
            .expect("loopback mock server uri is allowed");
        let provider = DocuSignSignatureProvider::with_jwt_auth(
            server.uri(),
            "acct-guid",
            auth,
            "signer@example.com",
            "Signer",
        );

        let id1 = provider
            .send_for_signature(ID1, b"%PDF-1.7 fake", &no_manifest(), SendMode::Send)
            .await
            .expect("first send mints a token and creates the envelope");
        let id2 = provider
            .send_for_signature(ID2, b"%PDF-1.7 fake", &no_manifest(), SendMode::Send)
            .await
            .expect("second send reuses the cached token");
        assert_eq!(id1, SignatureRequestId("env-1".into()));
        assert_eq!(id2, SignatureRequestId("env-1".into()));
        // The `.expect(1)` on the oauth mock, verified on server drop,
        // proves exactly one mint backed both sends.
    }

    #[test]
    fn docusign_envelope_body_base64s_the_pdf_and_falls_back_to_single_signer() {
        // Empty manifest → the pre-anchor behavior: one configured
        // signer, no tabs.
        let ds = docusign("https://demo.docusign.net/restapi".into());
        let prepared = prepare_tabs(&no_manifest()).expect("an empty manifest prepares");
        let body = ds.build_envelope_body(ID42, b"%PDF-1.7 fake", &prepared, "sent");
        assert_eq!(body["status"], "sent");
        let signers = body["recipients"]["signers"].as_array().unwrap();
        assert_eq!(signers.len(), 1);
        assert_eq!(signers[0]["email"], "signer@example.com");
        assert!(signers[0]["tabs"].is_null(), "no tabs without a manifest");
        let doc_b64 = body["documents"][0]["documentBase64"].as_str().unwrap();
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(doc_b64)
            .unwrap();
        assert_eq!(decoded, b"%PDF-1.7 fake");
    }

    #[test]
    fn docusign_envelope_body_emits_anchored_tabs_and_routing_from_manifest() {
        let ds = docusign("https://demo.docusign.net/restapi".into());
        let prepared = prepare_tabs(&retainer_manifest()).expect("a bound manifest prepares");
        let body = ds.build_envelope_body(ID42, b"%PDF", &prepared, "sent");
        let signers = body["recipients"]["signers"].as_array().unwrap();
        assert_eq!(signers.len(), 2, "one signer per manifest recipient");

        // Client signs first (routingOrder 1) with a signHere + dateSigned tab.
        let client = &signers[0];
        assert_eq!(client["email"], "libra@example.com");
        assert_eq!(client["routingOrder"], "1");
        // Captive: the client signs embedded, so DocuSign gets a
        // clientUserId and suppresses their email.
        assert_eq!(client["clientUserId"], "notation-client");
        assert_eq!(
            client["tabs"]["signHereTabs"][0]["anchorString"],
            "nlsig-client-signature-1"
        );
        assert_eq!(
            client["tabs"]["dateSignedTabs"][0]["anchorString"],
            "nlsig-client-date-1"
        );
        assert!(
            client["tabs"]["initialHereTabs"].is_null(),
            "client placed no initials"
        );

        // Firm countersigns second (routingOrder 2) — engagement forms here.
        // Non-captive: no clientUserId, so DocuSign emails the firm a link.
        let firm = &signers[1];
        assert_eq!(firm["email"], "attorney@neonlaw.com");
        assert_eq!(firm["routingOrder"], "2");
        assert!(
            firm.get("clientUserId").is_none(),
            "the firm signer is emailed, not captive"
        );
        assert_eq!(
            firm["tabs"]["signHereTabs"][0]["anchorString"],
            "nlsig-firm-signature-1"
        );
    }

    #[test]
    fn docusign_envelope_body_emails_the_client_for_remote_signing() {
        let ds = docusign("https://demo.docusign.net/restapi".into());
        let mut manifest = retainer_manifest();
        manifest.recipients[0].client_user_id = None;
        let prepared = prepare_tabs(&manifest).expect("a bound manifest prepares");
        let body = ds.build_envelope_body(ID42, b"%PDF", &prepared, "sent");
        let client = &body["recipients"]["signers"][0];

        assert_eq!(body["status"], "sent");
        assert_eq!(client["email"], "libra@example.com");
        assert_eq!(client["routingOrder"], "1");
        assert!(client.get("clientUserId").is_none());
    }

    #[tokio::test]
    async fn docusign_create_recipient_view_returns_the_signing_url() {
        // The embedded-signing path: POST views/recipient with the
        // captive recipient's identifying triple, get back a one-shot URL.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(
                "/v2.1/accounts/acct-guid/envelopes/env-1/views/recipient",
            ))
            .and(header("authorization", "Bearer TOKEN"))
            .and(body_string_contains("notation-client"))
            .and(body_string_contains("https://app.example/return"))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "url": "https://demo.docusign.net/signing/abc123",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let url = ds
            .create_recipient_view(
                &SignatureRequestId("env-1".into()),
                &RecipientView {
                    return_url: "https://app.example/return".into(),
                    email: "libra@example.com".into(),
                    name: "Libra".into(),
                    client_user_id: "notation-client".into(),
                },
            )
            .await
            .expect("recipient view succeeds");
        assert_eq!(url, "https://demo.docusign.net/signing/abc123");
    }

    #[tokio::test]
    async fn docusign_sender_view_returns_to_navigator_for_dispatch() {
        let server = MockServer::start().await;
        let return_url = "https://navigator.example/app/lawyer/notations/example/step";
        Mock::given(method("POST"))
            .and(path(
                "/v2.1/accounts/acct-guid/envelopes/env-1/views/sender",
            ))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "returnUrl": return_url,
                "viewAccess": "envelope",
                "settings": {
                    "startingScreen": "Tagger",
                    "sendButtonAction": "redirect",
                    "recipientSettings": { "showEditRecipients": "false" },
                    "documentSettings": { "showEditDocuments": "false" }
                }
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "url": "https://docusign.example/sender"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let view = docusign(server.uri())
            .create_sender_view(&SignatureRequestId("env-1".into()), return_url)
            .await
            .unwrap();
        assert_eq!(view, "https://docusign.example/sender");
    }

    #[tokio::test]
    async fn onboarding_draft_uses_exact_copy_and_refuses_edits_before_dispatch() {
        use super::{validate_draft, ONBOARDING_EMAIL_BLURB};

        let provider = docusign("https://docusign.example".into());
        let manifest = retainer_manifest();
        let prepared = prepare_tabs(&manifest).unwrap();
        let body = provider.onboarding_envelope_body(ID42, b"pdf", &prepared);
        assert_eq!(
            body["emailBlurb"].as_str().unwrap().as_bytes(),
            ONBOARDING_EMAIL_BLURB.as_bytes()
        );
        assert_eq!(
            ONBOARDING_EMAIL_BLURB,
            "Please sign the onboarding retainer in order for us to represent you."
        );
        assert!(!body.to_string().contains(&ID42.to_string()));
        let firm = manifest
            .recipients
            .iter()
            .find(|recipient| recipient.role == "firm")
            .unwrap();
        let recipients = &body["recipients"];
        validate_draft(&body, recipients, Some(firm), true).unwrap();
        let mut changed_recipients = recipients.clone();
        let firm_index = manifest
            .recipients
            .iter()
            .position(|recipient| recipient.role == "firm")
            .unwrap();
        changed_recipients["signers"][firm_index]["name"] = "Example Law".into();
        assert!(matches!(
            validate_draft(&body, &changed_recipients, Some(firm), true),
            Err(SignatureError::FirmSigner)
        ));
        let mut changed_recipients = recipients.clone();
        changed_recipients["signers"][0]["emailNotification"] =
            serde_json::json!({"emailBody": "Override"});
        assert!(matches!(
            validate_draft(&body, &changed_recipients, Some(firm), true),
            Err(SignatureError::OnboardingMessage)
        ));

        let server = MockServer::start().await;
        let mut changed = body.clone();
        changed["envelopeId"] = "draft".into();
        changed["emailBlurb"] = "Changed".into();
        Mock::given(method("GET"))
            .and(path("/v2.1/accounts/acct-guid/envelopes/draft"))
            .respond_with(ResponseTemplate::new(200).set_body_json(changed))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v2.1/accounts/acct-guid/envelopes/draft/recipients"))
            .and(wiremock::matchers::query_param("include_extended", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(recipients))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0)
            .mount(&server)
            .await;
        assert!(matches!(
            docusign(server.uri())
                .dispatch_notation_draft(&SignatureRequestId("draft".into()), Some(firm), true)
                .await,
            Err(SignatureError::OnboardingMessage)
        ));
    }

    #[tokio::test]
    async fn docusign_prepare_posts_created_and_dispatches_nothing() {
        // A draft envelope is the same POST with `status: "created"` in
        // place of "sent" — held on DocuSign, never shown to a signer.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/acct-guid/envelopes"))
            .and(header("authorization", "Bearer TOKEN"))
            .and(body_string_contains("\"status\":\"created\""))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "envelopeId": "env-prepare-1",
                "status": "created",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let id = ds
            .send_for_signature(
                ID42,
                &rendered_anchor_pdf(),
                &retainer_manifest(),
                SendMode::Prepare,
            )
            .await
            .expect("validated draft prepares");
        assert_eq!(id.0, "env-prepare-1");

        // Exactly one request hit the provider: the envelope POST. No
        // dispatch PUT, no second call — a draft is created, never sent.
        assert_eq!(
            server
                .received_requests()
                .await
                .expect("requests are recorded")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn docusign_send_of_a_prepared_draft_dispatches_the_same_envelope() {
        // The idempotency key dedupes a send onto an earlier prepare:
        // DocuSign answers `created`, and the provider dispatches the
        // existing envelope with the status PUT instead of creating a
        // second one.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/acct-guid/envelopes"))
            .and(body_string_contains("\"status\":\"sent\""))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "envelopeId": "env-1",
                "status": "created",
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path("/v2.1/accounts/acct-guid/envelopes/env-1"))
            .and(header("authorization", "Bearer TOKEN"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "status": "sent",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let id = ds
            .send_for_signature(
                ID42,
                &rendered_anchor_pdf(),
                &retainer_manifest(),
                SendMode::Send,
            )
            .await
            .expect("the send dispatches the draft");
        assert_eq!(id.0, "env-1");
    }

    #[tokio::test]
    async fn docusign_prepare_validates_anchors_before_anything_is_created() {
        // A draft with a missing anchor is refused client-side — the same
        // fail-closed validation a send runs — so DocuSign never sees an
        // envelope Navigator could have refused itself.
        let server = MockServer::start().await;
        let ds = docusign(server.uri());
        let pdf = pdf::render("= No anchors here\n").expect("renders");

        let err = ds
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Prepare)
            .await
            .expect_err("missing anchors refuse the draft");
        assert!(
            matches!(err, SignatureError::AnchorValidation(_)),
            "expected AnchorValidation, got {err:?}"
        );
        assert!(
            server
                .received_requests()
                .await
                .expect("requests are recorded")
                .is_empty(),
            "nothing may be created at the provider for a refused draft"
        );
    }

    // --- Per-signer, per-role tabs at prepare time ------------------------
    //
    // Every declared field must bind, at prepare, to the recipient that
    // signs it, under the right tab kind — and a field no recipient
    // signs is refused, exactly like a missing anchor.

    /// A three-party retainer body, expanded by the real renderer: the
    /// client signs and dates, the firm countersigns, and a confirming
    /// assignor initials — the multi-recipient routing shape.
    fn three_party_body() -> &'static str {
        "Assignment terms above.\n\n\
         {{client.signature}}\n\n{{client.date}}\n\n\
         {{firm.signature}}\n\n\
         Initial here: {{confirming_assignor.initials}}\n"
    }

    /// The manifest a three-party render produces, with recipients in
    /// the template's declaration order (client, firm, confirming
    /// assignor) and routing orders 1, 2, 3.
    fn three_party() -> (Vec<u8>, SignatureManifest) {
        let (typst, fields) = expand_signatures(three_party_body());
        assert_eq!(fields.len(), 4, "three signers place four fields");
        let pdf = pdf::render(&typst).expect("three-party body renders");
        let recipient = |role: &str, email: &str| SignatureRecipient {
            role: role.to_string(),
            email: email.to_string(),
            name: role.to_string(),
            routing_order: 0,
            client_user_id: None,
        };
        let mut manifest = SignatureManifest {
            recipients: vec![
                recipient("client", "libra@example.com"),
                recipient("firm", "attorney@neonlaw.com"),
                recipient("confirming_assignor", "assignor@example.com"),
            ],
            fields,
        };
        for (r, routing) in manifest.recipients.iter_mut().zip(1u32..) {
            r.routing_order = routing;
        }
        (pdf, manifest)
    }

    #[test]
    fn prepare_maps_every_declared_anchor_to_its_signer_and_tab_kind() {
        // Over rendered PDF text: every declared field's anchor is
        // present exactly once, and the prepared plan binds it to the
        // right recipient under the right tab kind.
        let (pdf, manifest) = three_party();
        for field in &manifest.fields {
            let count = pdf::passage::occurrence_count(&pdf, &field.anchor)
                .expect("the PDF text layer reads");
            assert_eq!(count, 1, "anchor {} is placed once", field.anchor);
        }

        let prepared =
            prepare_envelope(&pdf, &manifest).expect("a bound three-party manifest prepares");
        assert_eq!(prepared.signers.len(), 3, "one plan per signer");
        for (signer, routing) in prepared.signers.iter().zip(1u32..) {
            assert_eq!(
                signer.recipient.routing_order, routing,
                "routing follows the template's declaration order"
            );
        }

        let client = &prepared.signers[0];
        assert_eq!(client.recipient.role, "client");
        let client_tabs = client.tabs.as_ref().expect("the client anchors fields");
        assert_eq!(
            client_tabs[SignatureFieldKind::Signature.tabs_key()][0]["anchorString"],
            "nlsig-client-signature-1"
        );
        assert_eq!(
            client_tabs[SignatureFieldKind::Date.tabs_key()][0]["anchorString"],
            "nlsig-client-date-1"
        );

        let firm = &prepared.signers[1];
        assert_eq!(firm.recipient.role, "firm");
        assert_eq!(
            firm.tabs.as_ref().expect("the firm anchors fields")
                [SignatureFieldKind::Signature.tabs_key()][0]["anchorString"],
            "nlsig-firm-signature-1"
        );

        let assignor = &prepared.signers[2];
        assert_eq!(assignor.recipient.role, "confirming_assignor");
        assert_eq!(
            assignor.tabs.as_ref().expect("the assignor anchors fields")
                [SignatureFieldKind::Initials.tabs_key()][0]["anchorString"],
            "nlsig-confirming_assignor-initials-1"
        );
    }

    #[test]
    fn a_field_no_recipient_signs_refuses_prepare() {
        // The assignor's initials anchor sits in the PDF's text layer —
        // anchor validation alone would pass — but no recipient is
        // declared for the role. Prepare must refuse it: every provider
        // would send the document and no signer would place the field.
        let (pdf, mut manifest) = three_party();
        let orphan = manifest
            .fields
            .last()
            .expect("the assignor anchors a field")
            .clone();
        manifest.recipients.pop();

        let err = prepare_envelope(&pdf, &manifest).expect_err("an unbound field refuses prepare");
        match err {
            SignatureError::TabValidation(message) => {
                assert!(
                    message.contains(&orphan.anchor),
                    "names the orphaned anchor: {message}"
                );
                assert!(
                    message.contains("confirming_assignor"),
                    "names the unbound role: {message}"
                );
            }
            other => {
                panic!("expected TabValidation, got {other:?}")
            }
        }
    }

    #[tokio::test]
    async fn the_fake_refuses_an_unbound_field_and_persists_nothing() {
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        let (pdf, mut manifest) = three_party();
        let orphan = manifest
            .fields
            .last()
            .expect("the assignor anchors a field")
            .clone();
        manifest.recipients.pop();

        let err = fake
            .send_for_signature(ID42, &pdf, &manifest, SendMode::Send)
            .await
            .expect_err("an unbound field refuses the send");
        assert!(
            matches!(err, SignatureError::TabValidation(ref m) if m.contains(&orphan.anchor)),
            "expected TabValidation naming the anchor, got {err:?}"
        );

        // Nothing was sent half-bound: no envelope on disk, no call record.
        assert!(
            fake.envelope(&SignatureRequestId(format!("fake-{ID42}-1")))
                .expect("read succeeds")
                .is_none(),
            "no envelope may exist for a refused send"
        );
        assert!(fake.calls().is_empty());
    }

    #[tokio::test]
    async fn the_three_party_loop_signs_each_recipient_in_routing_order() {
        // Per-signer routing through the fake: each sign page carries
        // only that signer's fields, and the envelope completes when the
        // last signer in the routing order signs.
        let temp = tempfile::TempDir::new().expect("temp dir");
        let fake = FakeSignatureProvider::new_in(temp.path());
        let (pdf, manifest) = three_party();
        let id = fake
            .send_for_signature(ID42, &pdf, &manifest, SendMode::Send)
            .await
            .expect("a prepared three-party manifest sends");

        for (n, signer) in manifest.recipients.iter().enumerate() {
            let page = std::fs::read_to_string(fake.signing_page_path(&id.0, &signer.email))
                .expect("every recipient's sign page exists the moment the envelope does");
            for field in &manifest.fields {
                let mine = field.recipient_role == signer.role;
                assert_eq!(
                    page.contains(&field.anchor),
                    mine,
                    "page for {} {} the anchor {}",
                    signer.role,
                    if mine { "carries" } else { "omits" },
                    field.anchor
                );
            }
            let status = fake
                .sign(&id, &signer.email)
                .await
                .expect("signing succeeds");
            let complete = n + 1 == manifest.recipients.len();
            assert_eq!(
                status,
                if complete {
                    EnvelopeStatus::Completed
                } else {
                    EnvelopeStatus::Sent
                },
                "the envelope completes only when the last signer signs"
            );
        }
    }

    #[tokio::test]
    async fn docusign_send_refuses_a_bad_manifest_before_any_post() {
        // Both prepare failures — an unbound field and a missing anchor —
        // refuse the send locally: DocuSign is never POSTed an envelope
        // Navigator could have refused itself.
        for (name, manifest, pdf) in [
            (
                "unbound field",
                {
                    let (_, mut manifest) = three_party();
                    manifest.recipients.pop();
                    manifest
                },
                three_party().0,
            ),
            (
                "missing anchor",
                retainer_manifest(),
                pdf::render("= No anchors here\n").expect("renders"),
            ),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v2.1/accounts/acct-guid/envelopes"))
                .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                    "envelopeId": "env-1"
                })))
                .expect(0)
                .mount(&server)
                .await;
            let provider = docusign(server.uri());

            let err = provider
                .send_for_signature(ID42, &pdf, &manifest, SendMode::Send)
                .await
                .unwrap_err();
            assert!(
                matches!(
                    err,
                    SignatureError::TabValidation(_) | SignatureError::AnchorValidation(_)
                ),
                "{name}: expected a prepare error, got {err:?}"
            );
            // The `.expect(0)` on the envelope mock, verified on server
            // drop, proves no POST fired.
        }
    }

    #[tokio::test]
    async fn docusign_recipient_view_maps_non_2xx_to_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(
                "/v2.1/accounts/acct-guid/envelopes/env-1/views/recipient",
            ))
            .respond_with(ResponseTemplate::new(400).set_body_string("UNKNOWN_RECIPIENT"))
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let err = ds
            .create_recipient_view(
                &SignatureRequestId("env-1".into()),
                &RecipientView {
                    return_url: "https://app.example/return".into(),
                    email: "libra@example.com".into(),
                    name: "Libra".into(),
                    client_user_id: "notation-client".into(),
                },
            )
            .await
            .expect_err("a 400 is a provider error");
        assert!(
            err.to_string().contains("400"),
            "error surfaces status: {err}"
        );
    }

    #[tokio::test]
    async fn a_recipient_view_is_a_local_page_that_exists() {
        let fake = FakeSignatureProvider::new();
        let id = fake
            .send_for_signature(
                ID42,
                &rendered_anchor_pdf(),
                &retainer_manifest(),
                SendMode::Send,
            )
            .await
            .expect("send succeeds");
        let url = fake
            .create_recipient_view(
                &id,
                &RecipientView {
                    return_url: "https://app.example/return".into(),
                    email: "libra@example.com".into(),
                    name: "Libra".into(),
                    client_user_id: "notation-client".into(),
                },
            )
            .await
            .expect("view succeeds");
        // The URL the signer opens resolves to a real file on disk.
        assert!(
            url.starts_with("file://"),
            "the fake hands out a local page, got: {url}"
        );
        let page = url.strip_prefix("file://").expect("file URL");
        let html = std::fs::read_to_string(page).expect("the sign page exists");
        assert!(html.contains("Sign here"));
        assert!(html.contains("libra@example.com"));
        assert!(html.contains("nlsig-client-signature-1"));
    }

    #[tokio::test]
    async fn docusign_posts_bearer_authed_envelope_and_returns_envelope_id() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/acct-guid/envelopes"))
            .and(header("authorization", "Bearer TOKEN"))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({"envelopeId": "env-789", "status": "sent"})),
            )
            .expect(1)
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let id = ds
            .send_for_signature(ID42, b"<pdf>", &no_manifest(), SendMode::Send)
            .await
            .expect("send succeeds");
        assert_eq!(id, SignatureRequestId("env-789".into()));
    }

    #[tokio::test]
    async fn docusign_posts_the_manifest_anchor_strings_to_the_wire() {
        // The contract layer: assert the anchored tab actually reaches
        // DocuSign in the POST body, not just our in-memory JSON.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/acct-guid/envelopes"))
            .and(body_string_contains("nlsig-client-signature-1"))
            .and(body_string_contains("nlsig-firm-signature-1"))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({"envelopeId": "env-anchored"})),
            )
            .expect(1)
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let pdf = rendered_anchor_pdf();
        let id = ds
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect("send succeeds");
        assert_eq!(id, SignatureRequestId("env-anchored".into()));
    }

    #[tokio::test]
    async fn docusign_retry_confirms_a_sent_draft_by_id() {
        let server = MockServer::start().await;
        let endpoint = "/v2.1/accounts/acct-guid/envelopes/env-recorded";
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelopeId": "env-recorded",
                "status": "sent",
            })))
            .expect(1)
            .mount(&server)
            .await;
        for verb in ["POST", "PUT"] {
            Mock::given(method(verb))
                .respond_with(ResponseTemplate::new(500))
                .expect(0)
                .mount(&server)
                .await;
        }
        docusign(server.uri())
            .dispatch_prepared(&SignatureRequestId("env-recorded".into()))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn docusign_sends_an_idempotency_key_keyed_on_the_notation() {
        // Provider-level guard: the envelope POST carries
        // X-DocuSign-Idempotency-Key = notation id, so a concurrent
        // double-send never creates two envelopes.
        let idem_key = ID42.to_string();
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/acct-guid/envelopes"))
            .and(header("x-docusign-idempotency-key", idem_key.as_str()))
            .respond_with(
                ResponseTemplate::new(201)
                    .set_body_json(serde_json::json!({"envelopeId": "env-idem"})),
            )
            .expect(1)
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let id = ds
            .send_for_signature(ID42, b"<pdf>", &no_manifest(), SendMode::Send)
            .await
            .expect("send succeeds");
        assert_eq!(id, SignatureRequestId("env-idem".into()));
    }

    #[tokio::test]
    async fn docusign_identifies_an_unauthorized_envelope_request() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v2.1/accounts/acct-guid/envelopes"))
            .respond_with(ResponseTemplate::new(401).set_body_string("bad token"))
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let err = ds
            .send_for_signature(ID42, b"<pdf>", &no_manifest(), SendMode::Send)
            .await
            .unwrap_err();
        match err {
            super::SignatureError::Authentication(msg) => {
                assert!(msg.contains("401"), "expected 401 in error, got: {msg}");
            }
            other => {
                panic!("expected authentication failure, got {other:?}")
            }
        }
    }

    #[tokio::test]
    async fn docusign_reads_an_external_envelope_and_its_signers() {
        let server = MockServer::start().await;
        let id = uuid::Uuid::from_u128(42);
        let endpoint = format!("/v2.1/accounts/acct-guid/envelopes/{id}");
        for (path_value, response) in [
            (
                endpoint.clone(),
                serde_json::json!({
                    "envelopeId": id, "status": "completed",
                    "completedDateTime": "2026-01-02T03:04:05Z",
                    "sentDateTime": "2026-01-01T01:00:00Z",
                    "deliveredDateTime": "2026-01-01T02:00:00Z",
                    "envelopeDocuments": [{"name":"Consent.pdf"}],
                    "statusChangedDateTime": "2026-01-02T03:04:05Z"
                }),
            ),
            (
                format!("{endpoint}/recipients"),
                serde_json::json!({
                    "signers": [{
                        "name": "Example Signer", "email": "signer@example.com",
                        "status": "completed", "signedDateTime": "2026-01-02T03:04:00Z", "routingOrder": "1"
                    }]
                }),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(path_value))
                .and(header("authorization", "Bearer TOKEN"))
                .respond_with(ResponseTemplate::new(200).set_body_json(response))
                .expect(1)
                .mount(&server)
                .await;
        }
        let envelope = docusign(server.uri())
            .read_external_envelope(id)
            .await
            .unwrap();
        assert_eq!(envelope.status, "completed");
        assert!(envelope.sent_date_time.is_some());
        assert!(envelope.delivered_date_time.is_some());
        assert!(envelope.status_changed_date_time.is_some());
        assert_eq!(envelope.envelope_documents[0].name, "Consent.pdf");
        assert!(server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .any(|request| request.url.path() == endpoint
                && request.url.query() == Some("include=documents")));
        assert_eq!(envelope.signers[0].routing_order.as_deref(), Some("1"));
        assert_eq!(
            envelope.completed_date_time.unwrap().to_rfc3339(),
            "2026-01-02T03:04:05+00:00"
        );
        assert_eq!(envelope.signers[0].email, "signer@example.com");
        assert_eq!(
            envelope.signers[0].signed_date_time.unwrap().to_rfc3339(),
            "2026-01-02T03:04:00+00:00"
        );
    }

    #[tokio::test]
    async fn docusign_fetches_signed_pdf_and_certificate() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/v2.1/accounts/acct-guid/envelopes/env-1/documents/combined",
            ))
            .and(header("authorization", "Bearer TOKEN"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"%PDF-signed".to_vec()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(
                "/v2.1/accounts/acct-guid/envelopes/env-1/documents/certificate",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"%PDF-cert".to_vec()))
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let docs = ds
            .fetch_completed_documents(&SignatureRequestId("env-1".into()))
            .await
            .expect("fetch succeeds");
        assert_eq!(docs.signed_pdf, b"%PDF-signed");
        assert_eq!(docs.certificate_pdf, b"%PDF-cert");
    }

    #[tokio::test]
    async fn docusign_document_download_maps_non_2xx_to_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/v2.1/accounts/acct-guid/envelopes/env-x/documents/combined",
            ))
            .respond_with(ResponseTemplate::new(404).set_body_string("not found"))
            .mount(&server)
            .await;

        let ds = docusign(server.uri());
        let err = ds
            .fetch_completed_documents(&SignatureRequestId("env-x".into()))
            .await
            .unwrap_err();
        match err {
            super::SignatureError::Provider(msg) => {
                assert!(msg.contains("404"), "expected 404 in error, got: {msg}");
            }
            other => {
                panic!("expected Provider, got {other:?}")
            }
        }
    }

    #[tokio::test]
    async fn signing_completes_the_envelope_and_documents_read_back() {
        let fake = FakeSignatureProvider::new();
        let pdf = rendered_anchor_pdf();
        let id = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect("send succeeds");

        // One signature leaves the envelope live with no documents.
        let status = fake
            .sign(&id, "libra@example.com")
            .await
            .expect("first signature records");
        assert_eq!(status, EnvelopeStatus::Sent);
        assert_eq!(fake.envelope(&id).expect("parses").unwrap().signed.len(), 1);

        // The last signature completes it, and the filed documents are
        // the real ones: the exact approved PDF plus a rendered
        // certificate of completion.
        let status = fake
            .sign(&id, "attorney@neonlaw.com")
            .await
            .expect("final signature records");
        assert_eq!(status, EnvelopeStatus::Completed);
        let docs = fake
            .fetch_completed_documents(&id)
            .await
            .expect("completed envelope hands out documents");
        assert_eq!(docs.signed_pdf, pdf);
        assert!(docs.certificate_pdf.starts_with(b"%PDF"));
        let certificate_text =
            pdf::passage::occurrence_count(&docs.certificate_pdf, "Certificate of completion")
                .expect("certificate parses");
        assert!(certificate_text > 0, "the certificate names itself");
        // An unsigned envelope hands out nothing.
        assert!(fake
            .fetch_completed_documents(&SignatureRequestId("fake-none".into()))
            .await
            .is_err());
    }

    #[tokio::test]
    async fn completion_delivers_hmac_signed_connect_webhooks() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let key = b"loop-hmac-key".to_vec();
        let fake = FakeSignatureProvider::new().with_webhook(WebhookTarget {
            url: server.uri(),
            hmac_key: key.clone(),
        });
        let pdf = rendered_anchor_pdf();
        let id = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect("send succeeds");
        fake.sign(&id, "libra@example.com").await.expect("signs");
        fake.sign(&id, "attorney@neonlaw.com")
            .await
            .expect("completes");

        // Three deliveries: recipient-completed for each signature,
        // envelope-completed when the last lands — every one HMAC-signed
        // over its exact body with the receiver's own key.
        let requests = server.received_requests().await.expect("requests");
        assert_eq!(requests.len(), 3);
        let mut events = Vec::new();
        for request in &requests {
            let payload: serde_json::Value = serde_json::from_slice(&request.body).expect("json");
            events.push(payload["event"].as_str().expect("event").to_string());
            let provided = request
                .headers
                .get("x-docusign-signature-1")
                .and_then(|v| v.to_str().ok())
                .expect("HMAC header present");
            assert!(
                crate::webhook_auth::verify_hmac_sha256_b64(&key, &request.body, provided),
                "the receiver must verify the delivery fail-closed"
            );
        }
        assert_eq!(
            events,
            vec![
                "recipient-completed",
                "recipient-completed",
                "envelope-completed"
            ]
        );
        // The receiver's own parser accepts the completion payload.
        let completion: serde_json::Value =
            serde_json::from_slice(&requests[2].body).expect("json");
        assert_eq!(completion["data"]["envelopeSummary"]["status"], "completed");
        assert_eq!(
            completion["data"]["envelopeId"], id.0,
            "the envelope id threads through the callback"
        );
        assert_eq!(
            fake.envelope(&id)
                .expect("parses")
                .unwrap()
                .webhook_status
                .as_deref(),
            Some("delivered")
        );
    }

    #[tokio::test]
    async fn a_failed_webhook_delivery_is_recorded_and_not_fatal() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let fake = FakeSignatureProvider::new().with_webhook(WebhookTarget {
            url: server.uri(),
            hmac_key: b"loop-hmac-key".to_vec(),
        });
        let pdf = rendered_anchor_pdf();
        let id = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect("send succeeds");

        // The delivery fails; the signature still records and the
        // envelope stays in its last true state.
        let status = fake
            .sign(&id, "libra@example.com")
            .await
            .expect("signing never depends on delivery");
        assert_eq!(status, EnvelopeStatus::Sent);
        let envelope = fake.envelope(&id).expect("parses").unwrap();
        assert_eq!(envelope.signed.len(), 1);
        assert!(
            envelope
                .webhook_status
                .as_deref()
                .unwrap_or_default()
                .starts_with("failed"),
            "the failed delivery is recorded on the envelope"
        );
    }

    // --- The local signature loop ------------------------------------------
    //
    // The headline: one continuous loop, no DocuSign credentials. Render →
    // send → sign → webhook → file. The dedicated CI job runs exactly this
    // test; green means the local story is true.

    #[tokio::test]
    async fn the_local_signature_loop_renders_sends_signs_webhooks_and_files() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let key = b"loop-hmac-key".to_vec();
        let fake = FakeSignatureProvider::new().with_webhook(WebhookTarget {
            url: server.uri(),
            hmac_key: key.clone(),
        });

        // Render: the prepared PDF carries every anchor, exactly as the
        // retainer walk produces it.
        let pdf = rendered_anchor_pdf();

        // Send: the envelope exists on disk, and every recipient's sign
        // page resolves.
        let id = fake
            .send_for_signature(ID42, &pdf, &retainer_manifest(), SendMode::Send)
            .await
            .expect("the loop sends");
        let client_view = fake
            .create_recipient_view(
                &id,
                &RecipientView {
                    return_url: "https://app.example/return".into(),
                    email: "libra@example.com".into(),
                    name: "Libra".into(),
                    client_user_id: "notation-client".into(),
                },
            )
            .await
            .expect("the client's sign page exists");
        assert!(client_view.starts_with("file://"), "a real local URL");

        // Sign: the client first (routing 1), the firm last — the last
        // signature completes the envelope and fires the completion
        // webhook.
        let after_client = fake
            .sign(&id, "libra@example.com")
            .await
            .expect("client signs");
        assert_eq!(
            after_client,
            EnvelopeStatus::Sent,
            "one signature is not completion"
        );
        let after_firm = fake
            .sign(&id, "attorney@neonlaw.com")
            .await
            .expect("firm countersigns");
        assert_eq!(after_firm, EnvelopeStatus::Completed);

        // Webhook: three Connect-shaped deliveries, every one HMAC-signed
        // over its exact body with the receiver's own key.
        let requests = server.received_requests().await.expect("requests");
        assert_eq!(requests.len(), 3);
        for request in &requests {
            let provided = request
                .headers
                .get("x-docusign-signature-1")
                .and_then(|v| v.to_str().ok())
                .expect("HMAC header present");
            assert!(
                crate::webhook_auth::verify_hmac_sha256_b64(&key, &request.body, provided),
                "the receiver must verify the delivery fail-closed"
            );
        }

        // File: the signed PDF is exactly the bytes the sender approved,
        // the certificate of completion accompanies it, and the envelope
        // on disk is true.
        let documents = fake
            .fetch_completed_documents(&id)
            .await
            .expect("the loop files the documents");
        assert_eq!(documents.signed_pdf, pdf, "the filed PDF is the sent PDF");
        assert!(
            !documents.certificate_pdf.is_empty(),
            "the certificate of completion accompanies the filed PDF"
        );
        let envelope = fake.envelope(&id).expect("parses").unwrap();
        assert_eq!(envelope.status, EnvelopeStatus::Completed);
        assert_eq!(envelope.webhook_status.as_deref(), Some("delivered"));
    }

    // --- Fault injection --------------------------------------------------
    //
    // The ugly paths as first-class outcomes: an armed fault fires on
    // purpose, deterministically, before any incidental network error
    // could — and the durable envelope keeps its last true state.

    #[tokio::test]
    async fn an_injected_send_fault_writes_nothing_and_resumes_without_duplicating() {
        let root = std::env::temp_dir().join(format!("navigator-fault-{}", Uuid::new_v4()));
        let fake = FakeSignatureProvider::new_in(&root).with_faults(Faults::inject(&[Fault::Send]));
        let err = fake
            .send_for_signature(
                ID42,
                &rendered_anchor_pdf(),
                &retainer_manifest(),
                SendMode::Send,
            )
            .await
            .expect_err("the injected send failure fires");
        assert!(err.to_string().contains("injected send failure"));
        // Nothing half-sent exists: no envelope on disk, no call recorded.
        assert!(fake.envelopes().expect("reads").is_empty());
        assert!(fake.calls().is_empty());

        // Re-running the loop without the fault resumes: exactly one
        // envelope, not a duplicate.
        let resumed = FakeSignatureProvider::new_in(&root);
        let id = resumed
            .send_for_signature(
                ID42,
                &rendered_anchor_pdf(),
                &retainer_manifest(),
                SendMode::Send,
            )
            .await
            .expect("send succeeds once the fault is gone");
        assert_eq!(
            resumed.envelopes().expect("reads").len(),
            1,
            "re-running the loop resumes rather than duplicates"
        );
        assert_eq!(id.0, "fake-00000000-0000-0000-0000-00000000002a-1");
    }

    #[tokio::test]
    async fn an_injected_view_fault_leaves_the_envelope_untouched() {
        let fake = FakeSignatureProvider::new().with_faults(Faults::inject(&[Fault::View]));
        let id = fake
            .send_for_signature(
                ID42,
                &rendered_anchor_pdf(),
                &retainer_manifest(),
                SendMode::Send,
            )
            .await
            .expect("send succeeds");
        let err = fake
            .create_recipient_view(
                &id,
                &RecipientView {
                    return_url: "https://app.example/return".into(),
                    email: "libra@example.com".into(),
                    name: "Libra".into(),
                    client_user_id: "notation-client".into(),
                },
            )
            .await
            .expect_err("the injected view failure fires");
        assert!(err.to_string().contains("injected view failure"));
        // The durable envelope keeps its last true state, and no view was
        // recorded.
        let envelope = fake.envelope(&id).expect("parses").unwrap();
        assert_eq!(envelope.status, EnvelopeStatus::Sent);
        assert!(fake.recipient_views().is_empty());
    }

    #[tokio::test]
    async fn an_injected_webhook_fault_records_failure_and_the_loop_recovers() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let fake = FakeSignatureProvider::new()
            .with_webhook(WebhookTarget {
                url: server.uri(),
                hmac_key: b"loop-hmac-key".to_vec(),
            })
            .with_faults(Faults::inject(&[Fault::Webhook]));
        let id = fake
            .send_for_signature(
                ID42,
                &rendered_anchor_pdf(),
                &retainer_manifest(),
                SendMode::Send,
            )
            .await
            .expect("send succeeds");

        // Signing to completion never depends on delivery, and the armed
        // fault fails every delivery on purpose.
        fake.sign(&id, "libra@example.com").await.expect("signs");
        let status = fake
            .sign(&id, "attorney@neonlaw.com")
            .await
            .expect("completes");
        assert_eq!(status, EnvelopeStatus::Completed);
        let requests = server.received_requests().await.expect("requests");
        assert!(
            requests.is_empty(),
            "the armed fault fails delivery before anything reaches the receiver"
        );

        // The durable envelope is true: completed on disk, the failure
        // recorded — and the loop recovers by reading completion directly
        // from the provider.
        let envelope = fake.envelope(&id).expect("parses").unwrap();
        assert_eq!(envelope.status, EnvelopeStatus::Completed);
        assert_eq!(
            envelope.webhook_status.as_deref(),
            Some("failed: injected webhook fault")
        );
        let documents = fake
            .fetch_completed_documents(&id)
            .await
            .expect("completion is recoverable from the provider");
        assert!(
            !documents.signed_pdf.is_empty() && !documents.certificate_pdf.is_empty(),
            "the loop recovers the real bytes, not just a status"
        );
    }

    #[tokio::test]
    async fn docusign_address_book_paginates_across_two_pages() {
        use store::docusign_contacts::DocuSignAddressBook;
        use wiremock::{
            matchers::{method, path, query_param, query_param_is_missing},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let provider = docusign(server.uri());
        let contacts_path = format!("/v2.1/accounts/{}/contacts", provider.account_id());

        Mock::given(method("GET"))
            .and(path(&contacts_path))
            .and(query_param_is_missing("start_position"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "contacts": [{
                    "contactId": "ds-1",
                    "name": "Synthetic Page One",
                    "emails": ["page1@example.test"]
                }],
                "endPosition": "0",
                "totalSetSize": "2",
                "nextUri": format!("/accounts/{}/contacts?start_position=1", provider.account_id())
            })))
            .expect(1)
            .mount(&server)
            .await;

        Mock::given(method("GET"))
            .and(path(&contacts_path))
            .and(query_param("start_position", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "contacts": [{
                    "contactId": "ds-page2",
                    "name": "Synthetic Page Two",
                    "emails": ["page2@example.test"]
                }],
                "endPosition": "1",
                "totalSetSize": "2",
                "nextUri": null
            })))
            .expect(1)
            .mount(&server)
            .await;

        let listed = provider.list_contacts().await.unwrap();
        assert_eq!(listed.len(), 2);
        assert_eq!(listed[0].contact_id, "ds-1");
        assert_eq!(listed[1].contact_id, "ds-page2");
    }

    #[tokio::test]
    async fn docusign_address_book_gives_up_when_docusign_stops_responding() {
        use store::docusign_contacts::DocuSignAddressBook;
        // Accepts connections and never answers.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let provider = docusign(format!("http://{}", silent.local_addr().unwrap()));
        let emails = ["signer@example.test".to_string()];
        tokio::time::pause();
        let (listed, created, updated, deleted) = tokio::join!(
            provider.list_contacts(),
            provider.create_contact("Synthetic Signer", &emails),
            provider.update_contact("ds-1", "Synthetic Signer", &emails),
            provider.delete_contact("ds-1"),
        );
        assert!(listed.is_err() && updated.is_err() && deleted.is_err());
        assert!(matches!(
            created,
            Err(store::docusign_contacts::DocuSignContactsError::ReplyLost(
                _
            ))
        ));
    }

    #[tokio::test]
    async fn docusign_address_book_creates_updates_and_deletes_contacts() {
        use store::docusign_contacts::DocuSignAddressBook;
        use wiremock::{
            matchers::{body_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let provider = docusign(server.uri());
        let contacts_path = format!("/v2.1/accounts/{}/contacts", provider.account_id());

        Mock::given(method("POST"))
            .and(path(&contacts_path))
            .and(body_json(serde_json::json!({
                "contactList": [{
                    "name": "Synthetic Signer",
                    "emails": ["primary@example.test", "alt@example.test"]
                }]
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "contacts": [{
                    "contactId": "ds-2",
                    "name": "Synthetic Signer",
                    "emails": ["primary@example.test", "alt@example.test"]
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        Mock::given(method("PUT"))
            .and(path(&contacts_path))
            .and(body_json(serde_json::json!({
                "contactList": [{
                    "contactId": "ds-2",
                    "name": "Renamed Signer",
                    "emails": ["primary@example.test"]
                }]
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "contacts": [{
                    "contactId": "ds-2",
                    "name": "Renamed Signer",
                    "emails": ["primary@example.test"]
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        Mock::given(method("DELETE"))
            .and(path(format!("{contacts_path}/ds-2")))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let created = provider
            .create_contact(
                "Synthetic Signer",
                &[
                    "primary@example.test".to_string(),
                    "alt@example.test".to_string(),
                ],
            )
            .await
            .unwrap();
        assert_eq!(created.contact_id, "ds-2");

        let updated = provider
            .update_contact(
                "ds-2",
                "Renamed Signer",
                &["primary@example.test".to_string()],
            )
            .await
            .unwrap();
        assert_eq!(updated.name, "Renamed Signer");

        provider.delete_contact("ds-2").await.unwrap();
    }

    #[tokio::test]
    async fn docusign_address_book_rejects_per_item_errors_empty_ids_and_bad_pagination() {
        use store::docusign_contacts::DocuSignAddressBook;
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let provider = docusign(server.uri());
        let account = provider.account_id();
        let contacts_path = format!("/v2.1/accounts/{account}/contacts");

        // Off-host nextUri is refused without forwarding the bearer token.
        Mock::given(method("GET"))
            .and(path(&contacts_path))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "contacts": [],
                "nextUri": "https://evil.example.test/v2.1/accounts/other/contacts"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let err = provider.list_contacts().await.unwrap_err();
        assert!(err.to_string().contains("pagination"));

        // Per-item errorDetails inside a 201 create response is treated as a provider failure.
        let server_err = MockServer::start().await;
        let provider_err = docusign(server_err.uri());
        Mock::given(method("POST"))
            .and(path(&contacts_path))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "contacts": [{
                    "contactId": "ds-bad",
                    "name": "Bad",
                    "emails": ["bad@example.test"],
                    "errorDetails": {
                        "errorCode": "INVALID_EMAIL_ADDRESS",
                        "message": "Email address is invalid"
                    }
                }]
            })))
            .expect(1)
            .mount(&server_err)
            .await;
        let item_err = provider_err
            .create_contact("Bad", &["bad@example.test".to_string()])
            .await
            .unwrap_err();
        assert!(item_err.to_string().contains("INVALID_EMAIL_ADDRESS"));

        // Empty contactId on create is rejected.
        let server_empty = MockServer::start().await;
        let provider_empty = docusign(server_empty.uri());
        Mock::given(method("POST"))
            .and(path(&contacts_path))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "contacts": [{
                    "contactId": "",
                    "name": "Empty",
                    "emails": ["empty@example.test"]
                }]
            })))
            .expect(1)
            .mount(&server_empty)
            .await;
        let empty_err = provider_empty
            .create_contact("Empty", &["empty@example.test".to_string()])
            .await
            .unwrap_err();
        assert!(empty_err.to_string().contains("contactId"));

        // A delete DocuSign reports as failed inside a 200 keeps the link for the next sync.
        Mock::given(method("DELETE"))
            .and(path(format!("{contacts_path}/ds-locked")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "contacts": [{
                    "contactId": "ds-locked",
                    "name": null,
                    "emails": null,
                    "errorDetails": {"errorCode": "USER_LACKS_PERMISSIONS", "message": null}
                }]
            })))
            .expect(1)
            .mount(&server_empty)
            .await;
        let delete_err = provider_empty
            .delete_contact("ds-locked")
            .await
            .unwrap_err();
        assert!(delete_err.to_string().contains("USER_LACKS_PERMISSIONS"));
    }
}
