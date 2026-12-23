use std::{fmt, path::Path};

use sha2::{Digest, Sha256};

/// Category of an expense supported by a receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExpenseCategory {
    CourtFilingFee,
    EFilingServiceFee,
    DepositionAndCourtReporter,
    Transcript,
    CertifiedMailAndPostage,
    ProcessService,
    Copies,
    Travel,
    Mileage,
    ExpertFees,
    /// Medical, billing or other records obtained from a custodian, often by subpoena.
    RecordsRetrieval,
    /// Model usage passed through from a [Matter Workspace](https://www.neonlaw.com/glossary/matter-workspace).
    AiModelUsage,
    Other,
}

impl ExpenseCategory {
    /// Every category, in the order the New expense drawer offers them.
    pub const ALL: [Self; 13] = [
        Self::CourtFilingFee,
        Self::EFilingServiceFee,
        Self::DepositionAndCourtReporter,
        Self::Transcript,
        Self::CertifiedMailAndPostage,
        Self::ProcessService,
        Self::Copies,
        Self::Travel,
        Self::Mileage,
        Self::ExpertFees,
        Self::RecordsRetrieval,
        Self::AiModelUsage,
        Self::Other,
    ];

    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::CourtFilingFee => "Court filing fee",
            Self::EFilingServiceFee => "E-filing service fee",
            Self::DepositionAndCourtReporter => "Deposition and court reporter",
            Self::Transcript => "Transcript",
            Self::CertifiedMailAndPostage => "Certified mail and postage",
            Self::ProcessService => "Process service",
            Self::Copies => "Copies",
            Self::Travel => "Travel",
            Self::Mileage => "Mileage",
            Self::ExpertFees => "Expert fees",
            Self::RecordsRetrieval => "Records retrieval",
            Self::AiModelUsage => "Model usage",
            Self::Other => "Other expense",
        }
    }
}

/// The amount, payee, category, and source the receipt supports.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptMetadata {
    pub amount_cents: i64,
    pub currency: String,
    pub payee: String,
    pub category: ExpenseCategory,
    /// What the charge was for, in a line read off the receipt: what the client sees on the invoice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub journal_entry_id: Option<uuid::Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transaction_id: Option<String>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReceiptMetadataError {
    #[error("receipt metadata requires kind receipt")]
    Kind,
    #[error(
        "receipt metadata must contain a positive amount and a three-letter uppercase currency"
    )]
    Amount,
    #[error("receipt metadata requires a nonempty payee")]
    Payee,
    #[error("receipt metadata takes a description of at most 2000 characters")]
    Description,
    #[error("receipt metadata accepts at most one valid journal entry ID or transaction ID")]
    Reference,
    #[error("receipt metadata has an invalid shape")]
    Shape,
}

impl ReceiptMetadata {
    /// # Errors
    /// Returns the first invalid receipt field or kind.
    pub fn validate(&self, kind: &str) -> Result<(), ReceiptMetadataError> {
        if kind != "receipt" {
            return Err(ReceiptMetadataError::Kind);
        }
        if self.amount_cents <= 0
            || self.currency.len() != 3
            || !self.currency.bytes().all(|byte| byte.is_ascii_uppercase())
        {
            return Err(ReceiptMetadataError::Amount);
        }
        if self.payee.trim().is_empty()
            || self.payee.len() > 256
            || self.payee.chars().any(char::is_control)
        {
            return Err(ReceiptMetadataError::Payee);
        }
        if self.description.as_deref().is_some_and(|description| {
            description.trim().is_empty() || description.chars().count() > 2000
        }) {
            return Err(ReceiptMetadataError::Description);
        }
        match (self.journal_entry_id, self.transaction_id.as_deref()) {
            (None, None) => Ok(()),
            (Some(id), None) if !id.is_nil() => Ok(()),
            (None, Some(id))
                if !id.trim().is_empty()
                    && id.len() <= 256
                    && !id.chars().any(char::is_control) =>
            {
                Ok(())
            }
            _ => Err(ReceiptMetadataError::Reference),
        }
    }

    /// Read and validate the receipt block from an Asset's metadata.
    ///
    /// # Errors
    /// The block has an invalid shape, kind, or field.
    pub fn from_asset_metadata(
        kind: &str,
        metadata: Option<&serde_json::Value>,
    ) -> Result<Option<Self>, ReceiptMetadataError> {
        let Some(value) = metadata.and_then(|metadata| metadata.get("receipt")) else {
            return Ok(None);
        };
        let receipt: Self =
            serde_json::from_value(value.clone()).map_err(|_| ReceiptMetadataError::Shape)?;
        receipt.validate(kind)?;
        Ok(Some(receipt))
    }
}

/// Maximum size of one document accepted by the document upload lane.
///
/// Twenty-five MiB matches the size mail systems accept for real instruments
/// while keeping the buffered REST upload bounded until the lane can stream.
/// Keep this limit here so every document-ingest caller shares one contract.
pub const MAX_DOCUMENT_UPLOAD_BYTES: usize = 25 * 1024 * 1024;

/// Maximum size of one transcript document, the kind that carries court
/// hearing audio (LAW-172).
///
/// A two-hour hearing recording docketed as a PDF wrapper runs about 60 MB, and
/// the bytes of a one-time court free look cannot be re-encoded or re-fetched.
/// One hundred MiB leaves room for longer hearings while keeping the buffered
/// base64 request bounded (about 134 MB). Larger media uploads through the
/// resumable streaming lane ([`MAX_STREAMING_UPLOAD_BYTES`]), not this door.
pub const MAX_MEDIA_DOCUMENT_UPLOAD_BYTES: usize = 100 * 1024 * 1024;

/// The document-size limit that applies to a document `kind`.
#[must_use]
pub fn max_document_upload_bytes(kind: &str) -> usize {
    if kind == "transcript" {
        MAX_MEDIA_DOCUMENT_UPLOAD_BYTES
    } else {
        MAX_DOCUMENT_UPLOAD_BYTES
    }
}

/// The largest document the streaming lane accepts.
///
/// One GiB covers court hearing audio (the LAW-172 report is ~60 MB) and
/// video exhibits while bounding the lane's one whole-object materialization:
/// `StorageService::put` writes an object from one buffer, so composing the
/// staged parts at completion holds the full file once. Above this the
/// upload is refused with [`streaming_upload_size_message`] rather than
/// half-bounded.
pub const MAX_STREAMING_UPLOAD_BYTES: usize = 1024 * 1024 * 1024;

/// Explain a refusal past the streaming lane's own cap — the one size the
/// lane itself cannot take.
#[must_use]
pub fn streaming_upload_size_message(actual: usize) -> String {
    format!(
        "Document upload exceeds the streaming lane's maximum of \
         {MAX_STREAMING_UPLOAD_BYTES} bytes; received {actual} bytes. No Navigator \
         upload path accepts more; the file must be split."
    )
}

/// Explain a document-size rejection for `kind`: the limit that applies, the
/// actual size, and where an oversized file should go instead.
#[must_use]
pub fn document_upload_size_message_for_kind(kind: &str, actual: usize) -> String {
    let max = max_document_upload_bytes(kind);
    let streaming = human_bytes(MAX_STREAMING_UPLOAD_BYTES);
    format!(
        "Document upload exceeds the maximum of {max} bytes; received {actual} bytes. Files over \
         this limit, up to {streaming}, upload through the resumable streaming lane, which \
         `navigator site document upload` and `navigator project sync` route automatically."
    )
}

/// A byte count in whole binary units (`500 MiB`, `1 GiB`), the way the
/// limits table and the refusal copy state every limit.
#[must_use]
pub fn human_bytes(bytes: usize) -> String {
    const MIB: usize = 1024 * 1024;
    const GIB: usize = 1024 * MIB;
    if bytes >= GIB && bytes.is_multiple_of(GIB) {
        format!("{} GiB", bytes / GIB)
    } else if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} bytes")
    }
}

/// The Pointer path must retain the uploaded filename's extension.
/// A slug without one cannot be represented as `blobs/<slug>.yaml` while
/// also satisfying the Project gate's pointer rule.
#[derive(Debug, PartialEq, Eq)]
pub enum DocumentSlugError {
    MissingOrMismatchedExtension { filename: String, slug: String },
}

impl fmt::Display for DocumentSlugError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingOrMismatchedExtension { filename, slug } => {
                if let Some(suggested_slug) = suggested_slug(filename, slug) {
                    write!(
                        formatter,
                        "document slug `{slug}` must carry the source extension from `{filename}`; use `{suggested_slug}` so it can be represented as a Pointer"
                    )
                } else {
                    write!(
                        formatter,
                        "document slug `{slug}` must carry the source extension from `{filename}` so it can be represented as a Pointer"
                    )
                }
            }
        }
    }
}

impl std::error::Error for DocumentSlugError {}

/// Reject a document identity that cannot be represented by a repository
/// pointer. Upload callers share this check so a pointer is never issued that
/// the local gate would necessarily reject.
pub fn validate_document_slug(filename: &str, slug: &str) -> Result<(), DocumentSlugError> {
    let filename_extension = Path::new(filename)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty());
    let slug_extension = Path::new(slug)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty());

    if filename_extension.is_some_and(|expected| {
        slug_extension.is_some_and(|actual| expected.eq_ignore_ascii_case(actual))
    }) {
        Ok(())
    } else {
        Err(DocumentSlugError::MissingOrMismatchedExtension {
            filename: filename.to_string(),
            slug: slug.to_string(),
        })
    }
}

/// The recorded Signing Method for a filed, executed document.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SigningMethod {
    WetInk,
    Docusign,
    DropboxSign,
    EmailedPdf,
    DocusignCountersign,
}

/// A placement returned by the signature provider. Coordinates remain in the provider's frame.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderSignaturePlacement {
    pub role: Option<String>,
    pub field: String,
    pub anchor: Option<String>,
    pub document_id: Option<String>,
    pub page: Option<u32>,
    pub x: Option<i64>,
    pub y: Option<i64>,
}

/// A read-only snapshot of the provider's draft fields.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ProviderSignaturePlacements {
    pub envelope_id: String,
    pub fields: Vec<ProviderSignaturePlacement>,
}

/// Require an envelope UUID for onboarding uploads declared as signed through `DocuSign`.
///
/// # Errors
///
/// Returns an error for missing or nil required IDs and IDs on other upload kinds.
pub fn validate_onboarding_envelope(
    kind: &str,
    signing: Option<Signing>,
    envelope_id: Option<uuid::Uuid>,
) -> Result<(), &'static str> {
    let required = kind == "onboarding"
        && signing.is_some_and(|signing| signing.method == SigningMethod::Docusign);
    match (required, envelope_id) {
        (true, Some(id)) if !id.is_nil() => Ok(()),
        (false, None) => Ok(()),
        (true, _) => {
            Err("A DocuSign-signed onboarding upload requires --envelope-id with a DocuSign UUID.")
        }
        (false, Some(_)) => {
            Err("An envelope ID requires kind onboarding and signing method docusign.")
        }
    }
}

impl SigningMethod {
    /// Every method, in the order help and errors name them.
    pub const ALL: [Self; 5] = [
        Self::WetInk,
        Self::Docusign,
        Self::DropboxSign,
        Self::EmailedPdf,
        Self::DocusignCountersign,
    ];

    /// The stored and committed spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WetInk => "wet_ink",
            Self::Docusign => "docusign",
            Self::DropboxSign => "dropbox_sign",
            Self::EmailedPdf => "emailed_pdf",
            Self::DocusignCountersign => "docusign_countersign",
        }
    }

    /// How the signed document describes its execution.
    #[must_use]
    pub const fn signed_how(self) -> &'static str {
        match self {
            Self::WetInk => "Signed in wet ink",
            Self::Docusign => "Signed through DocuSign",
            Self::DropboxSign => "Signed through Dropbox Sign",
            Self::EmailedPdf => "Signed on an emailed PDF",
            Self::DocusignCountersign => "Signed by hand, countersigned through DocuSign",
        }
    }

    /// Parse the stored and committed spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|method| method.as_str() == value)
    }
}

/// The signing record on an executed document: its [`SigningMethod`] and the
/// calendar date it was signed (`YYYY-MM-DD`). Stored on the `asset` row and
/// carried on its committed pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Signing {
    pub method: SigningMethod,
    pub signed_on: chrono::NaiveDate,
}

/// How a retainer was executed outside a provider workflow, attested by the
/// responsible lawyer (LAW-654). `DocusignCountersign` covers a Firm-only
/// `DocuSign` countersignature on a copy the client signed by hand.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AttestedMethod {
    WetInk,
    EmailedPdf,
    DocusignCountersign,
}

impl AttestedMethod {
    /// Every method, in the order help and errors name them.
    pub const ALL: [Self; 3] = [Self::WetInk, Self::EmailedPdf, Self::DocusignCountersign];

    /// The stored and committed spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WetInk => "wet_ink",
            Self::EmailedPdf => "emailed_pdf",
            Self::DocusignCountersign => "docusign_countersign",
        }
    }

    /// The document signing method this attestation describes.
    #[must_use]
    pub const fn signing_method(self) -> SigningMethod {
        match self {
            Self::WetInk => SigningMethod::WetInk,
            Self::EmailedPdf => SigningMethod::EmailedPdf,
            Self::DocusignCountersign => SigningMethod::DocusignCountersign,
        }
    }

    /// Parse the stored and committed spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|method| method.as_str() == value)
    }
}

/// How a notarial acknowledgment was taken: before a notary in person, or
/// by remote online notarization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotarizationMethod {
    InPerson,
    RemoteOnline,
}

impl NotarizationMethod {
    /// Every method, in the order help and errors name them.
    pub const ALL: [Self; 2] = [Self::InPerson, Self::RemoteOnline];

    /// The stored and committed spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InPerson => "in_person",
            Self::RemoteOnline => "remote_online",
        }
    }

    /// Parse the stored and committed spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|method| method.as_str() == value)
    }
}

/// One notarial acknowledgment on an executed document. A packet may hold
/// several, so a document carries a list. It records where and how the
/// acknowledgment was taken and when the notary's commission expires, and
/// deliberately never the notary's name or commission number.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Notarization {
    pub method: NotarizationMethod,
    pub acknowledged_on: chrono::NaiveDate,
    /// The two-letter state code where the notary is commissioned, such as `NV`.
    pub state: String,
    pub county: String,
    pub commission_expires: chrono::NaiveDate,
}

/// Why a [`Notarization`] cannot be recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotarizationError {
    #[error("notarization state must be a two-letter code such as `NV`, not `{0}`")]
    State(String),
    #[error("notarization county must not be blank")]
    County,
    #[error("the notary's commission must not expire before the acknowledgment date")]
    CommissionExpired,
}

impl Notarization {
    /// Enforce what the field types cannot: a two-letter uppercase state
    /// code, a non-blank county, and a commission still in force on the
    /// acknowledgment date.
    ///
    /// # Errors
    /// The first [`NotarizationError`].
    pub fn validate(&self) -> Result<(), NotarizationError> {
        if self.state.len() != 2 || !self.state.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return Err(NotarizationError::State(self.state.clone()));
        }
        if self.county.trim().is_empty() {
            return Err(NotarizationError::County);
        }
        if self.commission_expires < self.acknowledged_on {
            return Err(NotarizationError::CommissionExpired);
        }
        Ok(())
    }
}

/// How confidently an exhibit is tied to the claim it bears on, in the
/// evidence index's closed vocabulary (LAW-185). `exact` is a link a lawyer
/// verified; `inferred` is a link filed by routing with a human expected to
/// confirm it; `unknown` is everything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceConfidence {
    Exact,
    Inferred,
    Unknown,
}

impl EvidenceConfidence {
    /// Every confidence, in the order help and errors name them.
    pub const ALL: [Self; 3] = [Self::Exact, Self::Inferred, Self::Unknown];

    /// The stored and committed spelling.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::Inferred => "inferred",
            Self::Unknown => "unknown",
        }
    }

    /// Parse the stored and committed spelling.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|confidence| confidence.as_str() == value)
    }
}

/// The exhibit metadata the matter page's evidence index reads (LAW-185):
/// the date the exhibit itself bears, where it came from, how confidently it
/// is tied to what it supports, and the claim references it bears on. Stored
/// on the `asset` row and carried on its committed pointer. Every field is
/// optional — an exhibit with none recorded still indexes, showing its gaps.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Evidence {
    /// The date the exhibit bears, when it has one — distinct from
    /// `published_at` (a court's file stamp) and `received_at` (when the
    /// bytes arrived).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dated_at: Option<chrono::NaiveDate>,
    /// Where the exhibit came from, as the lawyer knows it — an email, a
    /// message thread, a download. Never a `source` channel: the asset's own
    /// `source` column already records the upload lane.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// The filename a message gave this attachment. `source` names the
    /// message; the document itself is filed under a dated name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment: Option<String>,
    /// How confidently the exhibit is tied to what it supports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence: Option<EvidenceConfidence>,
    /// The claim references the exhibit bears on, such as `¶ 12` or
    /// `Count II — Conversion`. An exhibit bearing on nothing reads back as
    /// an empty list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supports: Vec<String>,
}

/// Why an [`Evidence`] block cannot be recorded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EvidenceError {
    #[error("evidence source must not be blank")]
    Source,
    #[error("evidence attachment filename must not be blank")]
    Attachment,
    #[error("evidence claim reference {0} must not be blank")]
    Claim(usize),
}

impl Evidence {
    /// Enforce what the field types cannot: a non-blank source and
    /// attachment filename, and non-blank claim references.
    ///
    /// # Errors
    /// The first [`EvidenceError`].
    pub fn validate(&self) -> Result<(), EvidenceError> {
        if self
            .source
            .as_deref()
            .is_some_and(|source| source.trim().is_empty())
        {
            return Err(EvidenceError::Source);
        }
        if self
            .attachment
            .as_deref()
            .is_some_and(|name| name.trim().is_empty())
        {
            return Err(EvidenceError::Attachment);
        }
        for (index, claim) in self.supports.iter().enumerate() {
            if claim.trim().is_empty() {
                return Err(EvidenceError::Claim(index));
            }
        }
        Ok(())
    }
}

/// The content hash every asset and document is stored and deduped under.
///
/// Public so a caller that needs to ask "does this project already hold
/// these bytes?" hashes them exactly the way ingest does — a second
/// implementation would drift and silently stop matching.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn suggested_slug(filename: &str, slug: &str) -> Option<String> {
    let extension = Path::new(filename)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty())?;
    let stem = slug
        .rsplit_once('.')
        .map(|(stem, _)| stem)
        .filter(|stem| !stem.is_empty() && !stem.ends_with('/') && !stem.ends_with('\\'))
        .unwrap_or(slug);
    Some(format!("{stem}.{extension}"))
}

/// The MIME type a document's filename extension names — the one mapping
/// `project sync`, `site document upload`, and the upload doors share, so a
/// `.pdf` never files as `application/octet-stream` by one path and as
/// `application/pdf` by another.
#[must_use]
pub fn content_type_for(filename: &str) -> &'static str {
    let extension = filename
        .rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase());
    match extension.as_deref() {
        Some("pdf") => "application/pdf",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("txt") => "text/plain",
        // An Authority capture under `documents/cases/` or `documents/rules/`
        // is an archived HTML page more often than any other kind this
        // function names.
        Some("html" | "htm") => "text/html",
        Some("docx") => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        _ => "application/octet-stream",
    }
}

/// The content type an upload files under: the declared type, unless it is
/// absent or the generic `application/octet-stream`, in which case the
/// filename's extension decides.
#[must_use]
pub fn upload_content_type<'a>(declared: Option<&'a str>, filename: &str) -> &'a str {
    declared
        .map(str::trim)
        .filter(|declared| !declared.is_empty() && *declared != "application/octet-stream")
        .unwrap_or_else(|| content_type_for(filename))
}

#[cfg(test)]
mod content_type_tests {
    use super::{content_type_for, upload_content_type};

    #[test]
    fn content_types_follow_the_extension_unless_declared() {
        for (name, expected) in [
            ("a.pdf", "application/pdf"),
            ("2026.12.01_engagement-letter_signed.PDF", "application/pdf"),
            ("a.png", "image/png"),
            ("a.jpg", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.txt", "text/plain"),
            ("roe.html", "text/html"),
            ("roe.htm", "text/html"),
            (
                "a.docx",
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            ),
            ("a.gif", "application/octet-stream"),
            ("no-extension", "application/octet-stream"),
        ] {
            assert_eq!(content_type_for(name), expected, "{name}");
        }
        assert_eq!(upload_content_type(None, "a.pdf"), "application/pdf");
        assert_eq!(upload_content_type(Some(" "), "a.pdf"), "application/pdf");
        assert_eq!(
            upload_content_type(Some("application/octet-stream"), "a.pdf"),
            "application/pdf"
        );
        assert_eq!(upload_content_type(Some("text/csv"), "a.pdf"), "text/csv");
    }
}

#[cfg(test)]
mod onboarding_envelope_tests {
    use super::{validate_onboarding_envelope, Signing, SigningMethod};

    #[test]
    fn docusign_onboarding_requires_a_non_nil_envelope_uuid() {
        let signing = Some(Signing {
            method: SigningMethod::Docusign,
            signed_on: chrono::NaiveDate::from_ymd_opt(2026, 11, 17).unwrap(),
        });
        assert!(validate_onboarding_envelope("onboarding", signing, None).is_err());
        assert!(
            validate_onboarding_envelope("onboarding", signing, Some(uuid::Uuid::nil())).is_err()
        );
        assert!(validate_onboarding_envelope(
            "onboarding",
            signing,
            Some(uuid::Uuid::from_u128(123))
        )
        .is_ok());
        assert!(validate_onboarding_envelope("onboarding", None, None).is_ok());
        assert!(
            validate_onboarding_envelope("letter", signing, Some(uuid::Uuid::from_u128(123)))
                .is_err()
        );
    }
}

#[cfg(test)]
mod expense_category_tests {
    use super::ExpenseCategory;

    /// `ALL` lists each category once: adding a variant fails this match until it is listed.
    #[test]
    fn all_expense_categories_are_listed_once() {
        for (index, category) in ExpenseCategory::ALL.iter().enumerate() {
            let position = match category {
                ExpenseCategory::CourtFilingFee => 0,
                ExpenseCategory::EFilingServiceFee => 1,
                ExpenseCategory::DepositionAndCourtReporter => 2,
                ExpenseCategory::Transcript => 3,
                ExpenseCategory::CertifiedMailAndPostage => 4,
                ExpenseCategory::ProcessService => 5,
                ExpenseCategory::Copies => 6,
                ExpenseCategory::Travel => 7,
                ExpenseCategory::Mileage => 8,
                ExpenseCategory::ExpertFees => 9,
                ExpenseCategory::RecordsRetrieval => 10,
                ExpenseCategory::AiModelUsage => 11,
                ExpenseCategory::Other => 12,
            };
            assert_eq!(position, index, "{category:?}");
        }
    }

    #[test]
    fn hand_entered_categories_store_and_read_by_name() {
        for (category, stored, label) in [
            (ExpenseCategory::Copies, "copies", "Copies"),
            (ExpenseCategory::Travel, "travel", "Travel"),
            (ExpenseCategory::Mileage, "mileage", "Mileage"),
            (ExpenseCategory::ExpertFees, "expert_fees", "Expert fees"),
            (
                ExpenseCategory::RecordsRetrieval,
                "records_retrieval",
                "Records retrieval",
            ),
        ] {
            assert_eq!(serde_json::to_value(category).unwrap(), stored);
            assert_eq!(
                serde_json::from_value::<ExpenseCategory>(stored.into()).unwrap(),
                category
            );
            assert_eq!(category.label(), label);
        }
    }
}

#[cfg(test)]
mod upload_limit_tests {
    use super::{
        document_upload_size_message_for_kind, human_bytes, max_document_upload_bytes,
        streaming_upload_size_message, validate_document_slug, ExpenseCategory, ReceiptMetadata,
        ReceiptMetadataError, MAX_DOCUMENT_UPLOAD_BYTES, MAX_MEDIA_DOCUMENT_UPLOAD_BYTES,
    };

    #[test]
    fn transcripts_take_the_media_limit_and_refusals_name_the_streaming_lane() {
        assert_eq!(
            max_document_upload_bytes("transcript"),
            MAX_MEDIA_DOCUMENT_UPLOAD_BYTES
        );
        assert_eq!(
            max_document_upload_bytes("letter"),
            MAX_DOCUMENT_UPLOAD_BYTES
        );
        assert_eq!(human_bytes(1024 * 1024 * 1024), "1 GiB");
        assert_eq!(human_bytes(25 * 1024 * 1024), "25 MiB");
        assert_eq!(human_bytes(1500), "1500 bytes");
        let message = document_upload_size_message_for_kind("transcript", 7);
        assert!(message.contains(&MAX_MEDIA_DOCUMENT_UPLOAD_BYTES.to_string()));
        assert!(message.contains("up to 1 GiB"));
        assert!(streaming_upload_size_message(9).contains("received 9 bytes"));
    }

    #[test]
    fn a_slug_must_keep_the_source_extension() {
        assert!(validate_document_slug("Scan.PDF", "2026-01-02_scan.pdf").is_ok());
        let error = validate_document_slug("scan.pdf", "2026-01-02_scan").unwrap_err();
        assert!(error.to_string().contains("use `2026-01-02_scan.pdf`"));
        let error = validate_document_slug("scan.pdf", "notes.txt").unwrap_err();
        assert!(error.to_string().contains("use `notes.pdf`"));
        let error = validate_document_slug("no-extension", "notes.txt").unwrap_err();
        assert!(!error.to_string().contains("use `"));
    }

    type Edit = fn(&mut ReceiptMetadata);

    fn receipt() -> ReceiptMetadata {
        ReceiptMetadata {
            amount_cents: 1250,
            currency: "USD".into(),
            payee: "Example Courier".into(),
            category: ExpenseCategory::ProcessService,
            description: None,
            journal_entry_id: None,
            transaction_id: None,
        }
    }

    #[test]
    fn receipt_metadata_validates_each_field() {
        assert_eq!(
            receipt().validate("letter"),
            Err(ReceiptMetadataError::Kind)
        );
        let edits: [(Edit, ReceiptMetadataError); 6] = [
            (|r| r.currency = "usd".into(), ReceiptMetadataError::Amount),
            (|r| r.amount_cents = 0, ReceiptMetadataError::Amount),
            (|r| r.payee = " ".into(), ReceiptMetadataError::Payee),
            (
                |r| r.description = Some(" ".into()),
                ReceiptMetadataError::Description,
            ),
            (
                |r| r.journal_entry_id = Some(uuid::Uuid::nil()),
                ReceiptMetadataError::Reference,
            ),
            (
                |r| {
                    r.journal_entry_id = Some(uuid::Uuid::from_u128(1));
                    r.transaction_id = Some("txn".into());
                },
                ReceiptMetadataError::Reference,
            ),
        ];
        for (edit, expected) in edits {
            let mut metadata = receipt();
            edit(&mut metadata);
            assert_eq!(metadata.validate("receipt"), Err(expected));
        }
        let mut linked = receipt();
        linked.journal_entry_id = Some(uuid::Uuid::from_u128(1));
        assert!(linked.validate("receipt").is_ok());
        linked.journal_entry_id = None;
        linked.transaction_id = Some("txn_example".into());
        assert!(linked.validate("receipt").is_ok());

        let block = serde_json::json!({"receipt": {
            "amount_cents": 1250, "currency": "USD", "payee": "Example Courier",
            "category": "process_service"
        }});
        assert_eq!(
            ReceiptMetadata::from_asset_metadata("receipt", Some(&block)).unwrap(),
            Some(receipt())
        );
        assert_eq!(
            ReceiptMetadata::from_asset_metadata("receipt", None).unwrap(),
            None
        );
        let bad = serde_json::json!({"receipt": {"amount_cents": "many"}});
        assert_eq!(
            ReceiptMetadata::from_asset_metadata("receipt", Some(&bad)),
            Err(ReceiptMetadataError::Shape)
        );
        assert!(ExpenseCategory::ALL
            .iter()
            .all(|category| !category.label().is_empty()));
    }
}

#[cfg(test)]
mod execution_record_tests {
    use super::{
        AttestedMethod, Evidence, EvidenceConfidence, EvidenceError, Notarization,
        NotarizationError, NotarizationMethod, SigningMethod,
    };

    fn day(day: u32) -> chrono::NaiveDate {
        chrono::NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
    }

    #[test]
    fn signing_methods_parse_their_stored_spelling_and_describe_execution() {
        for (method, stored, how) in [
            (SigningMethod::WetInk, "wet_ink", "Signed in wet ink"),
            (
                SigningMethod::Docusign,
                "docusign",
                "Signed through DocuSign",
            ),
            (
                SigningMethod::DropboxSign,
                "dropbox_sign",
                "Signed through Dropbox Sign",
            ),
            (
                SigningMethod::EmailedPdf,
                "emailed_pdf",
                "Signed on an emailed PDF",
            ),
            (
                SigningMethod::DocusignCountersign,
                "docusign_countersign",
                "Signed by hand, countersigned through DocuSign",
            ),
        ] {
            assert_eq!(SigningMethod::parse(stored), Some(method));
            assert_eq!(method.signed_how(), how);
        }
        assert_eq!(SigningMethod::parse("WET_INK"), None);
    }

    #[test]
    fn attested_methods_map_onto_the_signing_method_they_describe() {
        for (method, stored, signing) in [
            (AttestedMethod::WetInk, "wet_ink", SigningMethod::WetInk),
            (
                AttestedMethod::EmailedPdf,
                "emailed_pdf",
                SigningMethod::EmailedPdf,
            ),
            (
                AttestedMethod::DocusignCountersign,
                "docusign_countersign",
                SigningMethod::DocusignCountersign,
            ),
        ] {
            assert_eq!(AttestedMethod::parse(stored), Some(method));
            assert_eq!(method.signing_method(), signing);
        }
        assert_eq!(AttestedMethod::parse("docusign"), None);
    }

    #[test]
    fn notarizations_need_a_state_code_a_county_and_a_commission_in_force() {
        assert_eq!(
            NotarizationMethod::parse("in_person"),
            Some(NotarizationMethod::InPerson)
        );
        assert_eq!(
            NotarizationMethod::parse("remote_online"),
            Some(NotarizationMethod::RemoteOnline)
        );
        assert_eq!(NotarizationMethod::parse("online"), None);
        let valid = Notarization {
            method: NotarizationMethod::InPerson,
            acknowledged_on: day(10),
            state: "NV".into(),
            county: "Clark".into(),
            commission_expires: day(10),
        };
        assert_eq!(valid.validate(), Ok(()));
        for state in ["nv", "NEV", "N1"] {
            let notarization = Notarization {
                state: state.into(),
                ..valid.clone()
            };
            assert_eq!(
                notarization.validate(),
                Err(NotarizationError::State(state.into()))
            );
        }
        let blank_county = Notarization {
            county: " ".into(),
            ..valid.clone()
        };
        assert_eq!(blank_county.validate(), Err(NotarizationError::County));
        let lapsed = Notarization {
            commission_expires: day(9),
            ..valid
        };
        assert_eq!(lapsed.validate(), Err(NotarizationError::CommissionExpired));
    }

    #[test]
    fn evidence_refuses_a_blank_source_or_claim_reference() {
        for (confidence, stored) in [
            (EvidenceConfidence::Exact, "exact"),
            (EvidenceConfidence::Inferred, "inferred"),
            (EvidenceConfidence::Unknown, "unknown"),
        ] {
            assert_eq!(EvidenceConfidence::parse(stored), Some(confidence));
        }
        assert_eq!(EvidenceConfidence::parse("certain"), None);
        assert_eq!(Evidence::default().validate(), Ok(()));
        let recorded = Evidence {
            dated_at: Some(day(3)),
            source: Some("Email from the client".into()),
            confidence: Some(EvidenceConfidence::Exact),
            supports: vec!["Count II".into(), " ".into()],
            attachment: None,
        };
        assert_eq!(recorded.validate(), Err(EvidenceError::Claim(1)));
        let blank_source = Evidence {
            source: Some(" ".into()),
            ..Evidence::default()
        };
        assert_eq!(blank_source.validate(), Err(EvidenceError::Source));
    }

    #[test]
    fn evidence_refuses_a_blank_attachment_name() {
        let blank = Evidence {
            attachment: Some(" ".into()),
            ..Evidence::default()
        };
        assert_eq!(blank.validate(), Err(EvidenceError::Attachment));
    }
}
