//! The source-only YAML pointer to one Project document revision chain — a
//! Blob, committed at `blobs/<slug>.yaml` in a Project repository.
//!
//! A pointer is safe to commit because it contains metadata and an `assets`
//! row id, never an object-storage coordinate or legal-document bytes. The
//! repository path below `blobs/`, without `.yaml`, is the document slug; the
//! bytes sit at the Git-ignored `documents/<Matter Folder>/<slug>`, the
//! [`MatterFolder`] named by `folder:` or else by `kind` (LAW-189).

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Whether a Docket Filings document is linked to one numbered Docket Entry.
///
/// Derived from the entry's document link. `Unresolved` stores nothing and
/// invents no entry number: the filed classification, bytes, visibility, and
/// provenance stay as they are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocketLink {
    /// No Docket Entry links the document.
    Unresolved,
    /// The linked filing is present; its court number is still pending.
    NumberPending,
    /// One numbered entry links it, and the filename is that entry's DKT name.
    Verified,
    /// A linked entry's DKT name disagrees, or more than one entry links it.
    Disagrees,
}

impl DocketLink {
    /// The integrity value. The Project gate requires a DKT name when a
    /// numbered entry links the filing.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unresolved => "unresolved",
            Self::NumberPending => "number_pending",
            Self::Verified => "verified",
            Self::Disagrees => "disagrees",
        }
    }
}

/// One committed declaration of a Project document's current revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentPointer {
    /// Explicit checkout-relative placement, independent of the document slug.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checkout_path: Option<String>,
    /// A Project-document classification from the closed asset-lane
    /// vocabulary. Empty when [`Self::authority_id`] is set: an Authority
    /// capture (`blobs/cases/**`, `blobs/rules/**`) is archived under
    /// a global Authority, never filed on this Project as a document of any
    /// kind, so no asset-lane value describes it (LAW-82).
    pub kind: String,
    pub visibility: String,
    /// The [`Folder`] this document's bytes are downloaded into, when it is
    /// not the one [`MatterFolder::for_kind`] names: one of the standard
    /// matter folders or any folder the Project lays out for itself. Absent
    /// on every pointer written before LAW-189, which every existing pointer
    /// keeps byte for byte.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<Folder>,
    pub current_version: PointerVersion,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<Uuid>,
    /// Present only on an Authority capture routed through `site authorities
    /// create` (`blobs/cases/**` or `blobs/rules/**`): the global
    /// Authority — no `project_id` — this capture's bytes were archived
    /// under. Absent for every other document kind, which stays a plain
    /// Project document with no Authority of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub authority_id: Option<Uuid>,
    /// The `DocuSign` envelope this signed document came from (ENG-859).
    /// Required by `project gate` on a `blobs/onboarding/**` or
    /// `blobs/offboarding/**` pointer named `<name>_signed.pdf`; absent
    /// on every other pointer. Validated here only as a well-formed UUID —
    /// `project gate --check` (ENG-863) is the seam that resolves it against
    /// `DocuSign` and confirms the envelope is complete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docusign_envelope_id: Option<Uuid>,
    /// The retainer revision an executed engagement was generated from and
    /// signed under, `<key>@<n>` with any variant or override label
    /// (LAW-666). Recovered from the asset metadata the completion filing
    /// stamps; absent on every other pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retainer: Option<String>,
    /// The Stripe invoice (`in_…`) this pointer's bytes are (LAW-507). A
    /// `blobs/invoices/**` pointer names it, or the `source` and
    /// `external_id` of money collected outside Stripe.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stripe_invoice_id: Option<String>,
    /// Where money collected outside Stripe arrived: `in_person`, `check`,
    /// `wire`, or `other`. Paired with [`Self::external_id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<CollectionSource>,
    /// The check number, wire reference, or receipt number for
    /// [`Self::source`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_id: Option<String>,
    /// How this executed document was signed: `{ method: wet_ink | docusign | dropbox_sign,
    /// signed_on: YYYY-MM-DD }`. Optional on every pointer, including a
    /// `_signed` one; no gate requires it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signing: Option<crate::documents::Signing>,
    /// The notarial acknowledgments on this executed document, each `{ method:
    /// in_person | remote_online, acknowledged_on, state, county,
    /// commission_expires }`. Optional; never the notary's name or commission
    /// number.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notarization: Vec<crate::documents::Notarization>,
    /// The Service records on this document, each `{ recipient, counsel_for,
    /// method, served_on, address, declarant }`: one served copy × one
    /// recipient × one method × one date. `project sync` writes the live
    /// records here and keeps a hand-recorded list while the live Project
    /// has none; a pleading's certificate of service is composed from it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub service: Vec<crate::project_service::ServiceRecord>,
    /// The exhibit metadata the matter page's evidence index reads
    /// (LAW-185): `{ dated_at, source, confidence, supports }` — the date
    /// the exhibit itself bears, where it came from, how confidently it is
    /// tied to what it supports, and the claim references it bears on.
    /// Optional on every pointer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<crate::documents::Evidence>,
    /// Expense details supported by a receipt Document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<crate::documents::ReceiptMetadata>,
}

/// Where an invoice's money arrived outside Stripe (LAW-507).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionSource {
    InPerson,
    Check,
    Wire,
    Other,
}

/// One of the lawyer-facing folders a Project checkout's `documents/`
/// holds a document's bytes in (LAW-189, LAW-215), named the way a
/// case-management system names them. A pointer's `folder:` is one of these,
/// spelled exactly. The nine fixed subfolders — seven below `Work Product`,
/// two below `Client Production` — spell their whole path below `documents/`,
/// so a folder name read out of context — a search result, an email
/// attachment list — says which tree it came from and never collides with
/// its served twin (`Correspondence (Work Product)` vs
/// `Correspondence (Served)`). The bare `Discovery` folder predates
/// LAW-215: [`Self::parse`] still reads it so older pointers and checkouts
/// keep working, but [`Self::TREE`] — what a fresh checkout creates — leaves
/// it out, and `project repository migrate-folders` refiles it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum MatterFolder {
    /// What the client supplied: exhibits, records, and screenshots.
    #[serde(rename = "Client Production")]
    ClientProduction,
    /// The client's executed private agreements (LAW-215).
    #[serde(rename = "Client Production/Agreements")]
    ClientProductionAgreements,
    /// Screenshots the client supplied (LAW-215).
    #[serde(rename = "Client Production/Screenshots")]
    ClientProductionScreenshots,
    /// Letters served on, or received from, another party.
    #[serde(rename = "Correspondence (Served)")]
    CorrespondenceServed,
    /// A matter's optional folder for original email.
    #[serde(rename = "Emails")]
    Emails,
    /// The previous folder name for filed email, retained for existing pointers.
    #[serde(rename = "Mail (Correspondence)")]
    MailCorrespondence,
    /// Receipts and other evidence of costs incurred on the Project.
    #[serde(rename = "Costs")]
    Costs,
    /// Discovery requests and responses. The folder a pre-LAW-215 checkout
    /// holds; a fresh one creates `Discovery (Served)` instead.
    #[serde(rename = "Discovery")]
    Discovery,
    /// Discovery actually served or received — the served twin of
    /// [`Self::DiscoveryWorkProduct`], which holds the firm's own drafts.
    #[serde(rename = "Discovery (Served)")]
    DiscoveryServed,
    /// Court paper: pleadings, filings, orders, and docket ingest.
    #[serde(rename = "Docket Filings")]
    DocketFilings,
    /// The court's local rules and standing orders (LAW-215).
    #[serde(rename = "Court Rules")]
    CourtRules,
    /// The letters that open and close the engagement (LAW-215).
    #[serde(rename = "Engagement")]
    Engagement,
    /// The firm's own work: drafts, research, and everything else. Its seven
    /// fixed subfolders below carry the `(Work Product)` suffix (LAW-215).
    #[serde(rename = "Work Product")]
    WorkProduct,
    /// Call notes and transcripts.
    #[serde(rename = "Work Product/Client Calls (Work Product)")]
    ClientCallsWorkProduct,
    /// Letters the firm drafted but did not serve.
    #[serde(rename = "Work Product/Correspondence (Work Product)")]
    CorrespondenceWorkProduct,
    /// Discovery the firm is preparing — including `Evidence Summaries/`.
    #[serde(rename = "Work Product/Discovery (Work Product)")]
    DiscoveryWorkProduct,
    /// One folder per motion, drafted or filed-adjacent.
    #[serde(rename = "Work Product/Motions (Work Product)")]
    MotionsWorkProduct,
    /// Pleadings in draft, including `Answer/`.
    #[serde(rename = "Work Product/Pleadings (Work Product)")]
    PleadingsWorkProduct,
    /// Memos and research.
    #[serde(rename = "Work Product/Research (Work Product)")]
    ResearchWorkProduct,
    /// Stipulations in draft or awaiting signature.
    #[serde(rename = "Work Product/Stipulations (Work Product)")]
    StipulationsWorkProduct,
}

impl MatterFolder {
    /// Every matter folder, in the order a Finder window lists them,
    /// including the bare `Discovery` folder older checkouts hold.
    pub const ALL: [Self; 20] = [
        Self::ClientProduction,
        Self::ClientProductionAgreements,
        Self::ClientProductionScreenshots,
        Self::CorrespondenceServed,
        Self::Emails,
        Self::Costs,
        Self::MailCorrespondence,
        Self::Discovery,
        Self::DiscoveryServed,
        Self::DocketFilings,
        Self::CourtRules,
        Self::Engagement,
        Self::WorkProduct,
        Self::ClientCallsWorkProduct,
        Self::CorrespondenceWorkProduct,
        Self::DiscoveryWorkProduct,
        Self::MotionsWorkProduct,
        Self::PleadingsWorkProduct,
        Self::ResearchWorkProduct,
        Self::StipulationsWorkProduct,
    ];

    /// Managed folders used for provider folder mapping and reconciliation.
    pub const TREE: [Self; 18] = [
        Self::ClientProduction,
        Self::ClientProductionAgreements,
        Self::ClientProductionScreenshots,
        Self::CorrespondenceServed,
        Self::Costs,
        Self::MailCorrespondence,
        Self::DiscoveryServed,
        Self::DocketFilings,
        Self::CourtRules,
        Self::Engagement,
        Self::WorkProduct,
        Self::ClientCallsWorkProduct,
        Self::CorrespondenceWorkProduct,
        Self::DiscoveryWorkProduct,
        Self::MotionsWorkProduct,
        Self::PleadingsWorkProduct,
        Self::ResearchWorkProduct,
        Self::StipulationsWorkProduct,
    ];

    /// The folder's name on disk and in a pointer's `folder:` key.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClientProduction => "Client Production",
            Self::ClientProductionAgreements => "Client Production/Agreements",
            Self::ClientProductionScreenshots => "Client Production/Screenshots",
            Self::CorrespondenceServed => "Correspondence (Served)",
            Self::Emails => "Emails",
            Self::MailCorrespondence => "Mail (Correspondence)",
            Self::Costs => "Costs",
            Self::Discovery => "Discovery",
            Self::DiscoveryServed => "Discovery (Served)",
            Self::DocketFilings => "Docket Filings",
            Self::CourtRules => "Court Rules",
            Self::Engagement => "Engagement",
            Self::WorkProduct => "Work Product",
            Self::ClientCallsWorkProduct => "Work Product/Client Calls (Work Product)",
            Self::CorrespondenceWorkProduct => "Work Product/Correspondence (Work Product)",
            Self::DiscoveryWorkProduct => "Work Product/Discovery (Work Product)",
            Self::MotionsWorkProduct => "Work Product/Motions (Work Product)",
            Self::PleadingsWorkProduct => "Work Product/Pleadings (Work Product)",
            Self::ResearchWorkProduct => "Work Product/Research (Work Product)",
            Self::StipulationsWorkProduct => "Work Product/Stipulations (Work Product)",
        }
    }

    /// Whether this folder is one of the nine fixed subfolders below
    /// `Work Product` or `Client Production` (LAW-215). Their names span two
    /// path components, so a path below `documents/` names one only after
    /// both are matched.
    #[must_use]
    pub const fn is_nested_subfolder(self) -> bool {
        self.nested_parent().is_some()
    }

    /// Whether this folder is one of the seven fixed subfolders below
    /// `Work Product` (LAW-215).
    #[must_use]
    pub const fn is_work_product_subfolder(self) -> bool {
        matches!(self.nested_parent(), Some(Self::WorkProduct))
    }

    /// The fixed folder this subfolder hangs under (LAW-215): the seven
    /// `Work Product` subfolders under `Work Product`, and the two Client
    /// Production subfolders under `Client Production`. A top-level folder
    /// has none.
    #[must_use]
    pub const fn nested_parent(self) -> Option<Self> {
        match self {
            Self::ClientProductionAgreements | Self::ClientProductionScreenshots => {
                Some(Self::ClientProduction)
            }
            Self::ClientCallsWorkProduct
            | Self::CorrespondenceWorkProduct
            | Self::DiscoveryWorkProduct
            | Self::MotionsWorkProduct
            | Self::PleadingsWorkProduct
            | Self::ResearchWorkProduct
            | Self::StipulationsWorkProduct => Some(Self::WorkProduct),
            Self::ClientProduction
            | Self::CorrespondenceServed
            | Self::Costs
            | Self::Emails
            | Self::MailCorrespondence
            | Self::Discovery
            | Self::DiscoveryServed
            | Self::DocketFilings
            | Self::CourtRules
            | Self::Engagement
            | Self::WorkProduct => None,
        }
    }

    /// The folder named exactly `name`, or `None`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|folder| folder.as_str() == name)
    }

    /// The standard folder `name` names, or [`UnknownFolderError`]. Only
    /// callers that need one of the standard folders use this; a persisted
    /// folder write accepts any usable [`Folder`].
    pub fn parse_checked(name: &str) -> Result<Self, UnknownFolderError> {
        Self::parse(name).ok_or_else(|| UnknownFolderError(name.to_string()))
    }

    /// The folder a document of `kind` lands in when its pointer names none.
    /// No kind means the bare `Discovery` folder or its served twin, so
    /// [`Self::Discovery`] survives only on pointers that name it and
    /// [`Self::DiscoveryServed`] only on pointers a migration refiled
    /// (LAW-215).
    #[must_use]
    pub fn for_kind(kind: &str) -> Self {
        match kind {
            "exhibit" => Self::ClientProduction,
            "letter" => Self::CorrespondenceServed,
            "receipt" => Self::Costs,
            // A court's order is neither a pleading nor a filing, but it is
            // docket paper all the same (LAW-189).
            "pleading" | "filing" | "order" => Self::DocketFilings,
            "memo" => Self::ResearchWorkProduct,
            "motion" => Self::MotionsWorkProduct,
            "stipulation" => Self::StipulationsWorkProduct,
            "transcript" => Self::ClientCallsWorkProduct,
            "onboarding" => Self::Engagement,
            _ => Self::WorkProduct,
        }
    }

    /// The kind a file dropped into this folder is uploaded with when its
    /// path names no more specific one. Draft motions upload as filings with
    /// their folder recorded explicitly. Other uncategorized files upload as
    /// `unclassified`.
    #[must_use]
    pub const fn default_kind(self) -> &'static str {
        match self {
            Self::ClientProduction => "exhibit",
            Self::CorrespondenceServed | Self::Emails | Self::MailCorrespondence => "letter",
            Self::Costs => "receipt",
            Self::DocketFilings => "pleading",
            Self::ClientCallsWorkProduct => "transcript",
            Self::ResearchWorkProduct => "memo",
            Self::MotionsWorkProduct => "filing",
            Self::StipulationsWorkProduct => "stipulation",
            Self::Engagement => "onboarding",
            _ => "unclassified",
        }
    }
}

/// The folders below `documents/` that keep their bytes at the slug itself,
/// because their own rules (signed engagement letters, invoices, Authority
/// captures) are keyed to that path.
pub const SIBLING_FOLDERS: &[&str] = &["onboarding", "offboarding", "invoices", "cases", "rules"];

/// Top-level names below `documents/` a [`Folder`] may not start with: the
/// sibling folders, whose own rules key to the slug, and the legacy `mail`
/// tree.
const RESERVED_TOP_FOLDERS: &[&str] = &[
    "onboarding",
    "offboarding",
    "invoices",
    "cases",
    "rules",
    "mail",
];

/// A folder below a checkout's `documents/` that a document's bytes sit in.
///
/// A Project lays out its own folders: a litigation matter starts from the
/// standard matter folders ([`MatterFolder`]), and any other Project — a
/// transaction, the Firm's own records, a lawyer's own Project — uses
/// whatever folders its checkout holds. A standard name keeps its rules
/// (the kind a dropped file is uploaded as, docket handling); any other name
/// is just a place. The name is a relative path, `/`-separated, spelled
/// exactly as on disk. It refuses only what cannot be a safe folder: empty
/// or dot components, surrounding whitespace, control characters, a
/// backslash, or a reserved top-level name.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Folder(String);

impl Folder {
    /// The longest folder name accepted, in bytes.
    pub const MAX_LEN: usize = 1024;

    /// `name` as a folder, or [`UnknownFolderError`] when it cannot be one —
    /// the fails-closed check every persisted folder write runs (LAW-241).
    pub fn parse(name: &str) -> Result<Self, UnknownFolderError> {
        let refuse = || UnknownFolderError(name.to_string());
        if name.is_empty() || name.len() > Self::MAX_LEN || name.contains('\\') {
            return Err(refuse());
        }
        for component in name.split('/') {
            if component.is_empty()
                || component == "."
                || component == ".."
                || component.trim() != component
                || component.chars().any(char::is_control)
            {
                return Err(refuse());
            }
        }
        let top = name.split('/').next().unwrap_or_default();
        if RESERVED_TOP_FOLDERS.contains(&top) {
            return Err(refuse());
        }
        Ok(Self(name.to_string()))
    }

    /// Validate an optional folder name, failing closed (LAW-241) — the
    /// shape an ingest identity or an upload session carries.
    pub fn parse_optional(name: Option<&str>) -> Result<Option<Self>, UnknownFolderError> {
        name.map(Self::parse).transpose()
    }

    /// The folder's name on disk and in a pointer's `folder:` key.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The standard matter folder this is, if it is one.
    #[must_use]
    pub fn standard(&self) -> Option<MatterFolder> {
        MatterFolder::parse(&self.0)
    }

    /// Whether this is the standard folder `folder`.
    #[must_use]
    pub fn is(&self, folder: MatterFolder) -> bool {
        self.0 == folder.as_str()
    }

    /// The kind a file dropped into this folder is uploaded with when its
    /// path names no more specific one: the standard folder's, or
    /// `unclassified` in a Project's own folder.
    #[must_use]
    pub fn default_kind(&self) -> &'static str {
        self.standard()
            .map_or("unclassified", MatterFolder::default_kind)
    }
}

impl From<MatterFolder> for Folder {
    fn from(folder: MatterFolder) -> Self {
        Self(folder.as_str().to_string())
    }
}

impl PartialEq<MatterFolder> for Folder {
    fn eq(&self, other: &MatterFolder) -> bool {
        self.is(*other)
    }
}

impl std::fmt::Display for Folder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for Folder {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Folder {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = String::deserialize(deserializer)?;
        Self::parse(&name).map_err(serde::de::Error::custom)
    }
}

/// Whether an older slug already names its path below `documents/`.
#[must_use]
pub fn is_legacy_rooted_slug(slug: &std::path::Path) -> bool {
    let mut components = slug.components();
    let first = components.next().and_then(|part| part.as_os_str().to_str());
    components.next().is_some()
        && first.is_some_and(|first| {
            first == "mail"
                || MatterFolder::parse(first)
                    .is_some_and(|folder| folder != MatterFolder::Discovery)
        })
}

/// Where a document named `slug` sits below a checkout's `documents/`.
/// Sibling folders, legacy rooted slugs, and a slug that already starts
/// with its folder keep their paths, so no folder ever nests inside itself.
/// Other slugs are relative to `folder`, including its full path for nested
/// folders.
#[must_use]
pub fn documents_path(slug: &str, folder: &Folder) -> String {
    let first = slug.split('/').next().unwrap_or_default();
    if SIBLING_FOLDERS.contains(&first)
        || is_legacy_rooted_slug(std::path::Path::new(slug))
        || slug
            .strip_prefix(folder.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
    {
        slug.to_string()
    } else {
        format!("{}/{slug}", folder.as_str())
    }
}

/// The address that opens a synced Project document in Navigator Desktop.
/// `relative` is the document's path below `documents/`, from
/// [`documents_path`], so `mail/…` names the checkout's own `mail/` folder.
/// `None` for a saved message, which the app does not show.
#[must_use]
pub fn desktop_link(code: &str, relative: &str) -> Option<String> {
    let mail = relative.starts_with("mail/");
    if mail && is_saved_message(std::path::Path::new(relative)) {
        return None;
    }
    let encode = |part| percent_encoding::utf8_percent_encode(part, PATH_SEGMENT).to_string();
    let path: Vec<_> = relative.split('/').map(encode).collect();
    Some(format!(
        "{DESKTOP_FILES}{}/{}{}",
        encode(code),
        if mail { "" } else { "documents/" },
        path.join("/")
    ))
}

fn is_saved_message(path: &std::path::Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("eml"))
}

/// The path below the Navigator Folder that a [`desktop_link`] names.
/// `None` for any other address, or one whose path is not a plain relative
/// path.
#[must_use]
pub fn desktop_link_path(link: &str) -> Option<std::path::PathBuf> {
    let parts = link
        .strip_prefix(DESKTOP_FILES)?
        .split('/')
        .map(|part| {
            let part = percent_encoding::percent_decode_str(part)
                .decode_utf8()
                .ok()?;
            (!part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\0']))
                .then(|| part.into_owned())
        })
        .collect::<Option<Vec<_>>>()?;
    (parts.len() > 2 && matches!(parts[1].as_str(), "documents" | "mail"))
        .then(|| parts.iter().collect())
}

/// Navigator Desktop's address for a file in the Navigator Folder. The app's
/// `Info.plist` claims the scheme.
const DESKTOP_FILES: &str = "navigator://files/";

const PATH_SEGMENT: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.');

impl DocumentPointer {
    /// Whether the pointer names its invoice record: Stripe's, or money
    /// collected outside it.
    #[must_use]
    pub const fn names_invoice_record(&self) -> bool {
        self.stripe_invoice_id.is_some() || self.external_id.is_some()
    }

    /// The folder this document's bytes belong in: `folder:` when the
    /// pointer names one, else the one its `kind` maps to.
    #[must_use]
    pub fn matter_folder(&self) -> Folder {
        self.folder
            .clone()
            .unwrap_or_else(|| MatterFolder::for_kind(&self.kind).into())
    }
}

/// The asset-metadata key naming the `DocuSign` envelope a filed signed copy
/// came from (LAW-344). The completion webhook's file-back stamps it at
/// ingest; the pointer composers — the live REST door and `project sync` —
/// recover it into the pointer's `docusign_envelope_id`, the same key
/// ENG-859 defines on a committed pointer YAML. Stored as a string; a value
/// that is not a well-formed UUID yields no id, so a fake provider's
/// `fake-<notation>-1` envelope id never masquerades as a real one.
pub const DOCUSIGN_ENVELOPE_METADATA_KEY: &str = "docusign_envelope_id";

/// The `DocuSign` envelope id stamped in an asset row's metadata, or `None`
/// when the row names none — or names one that is not a well-formed UUID.
#[must_use]
pub fn envelope_id_from_asset_metadata(metadata: Option<&serde_json::Value>) -> Option<Uuid> {
    metadata?
        .get(DOCUSIGN_ENVELOPE_METADATA_KEY)?
        .as_str()
        .and_then(|id| Uuid::parse_str(id).ok())
}

/// The asset-metadata key naming the retainer revision a filed signed copy
/// was generated from (LAW-666). The completion filing stamps it beside
/// [`DOCUSIGN_ENVELOPE_METADATA_KEY`]; the pointer composers recover it into
/// the pointer's `retainer`.
pub const RETAINER_METADATA_KEY: &str = "retainer";

/// The retainer revision stamped in an asset row's metadata, if any.
#[must_use]
pub fn retainer_from_asset_metadata(metadata: Option<&serde_json::Value>) -> Option<String> {
    metadata?
        .get(RETAINER_METADATA_KEY)?
        .as_str()
        .map(str::trim)
        .filter(|pin| !pin.is_empty())
        .map(ToOwned::to_owned)
}

/// The immutable facts copied from the current `assets` row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PointerVersion {
    pub version: usize,
    pub asset_id: Uuid,
    pub created_at: String,
    pub sha256: String,
    pub size_bytes: i64,
    /// Where this revision was captured from, and when — carried only by an
    /// Authority capture's pointer (see [`DocumentPointer::authority_id`]),
    /// so the portal can render a real citation/link instead of an opaque
    /// file. Absent for every other document kind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_on: Option<String>,
}

/// Why a pointer cannot name a valid document revision.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PointerError {
    #[error("checkout_path must be a safe relative file path")]
    CheckoutPath,
    /// An invoice names Stripe or money collected outside it, never both,
    /// and a `source` always has its `external_id`.
    #[error(
        "an invoice pointer names its stripe_invoice_id (in_…), or a source with its external_id"
    )]
    InvoiceRecord,
    #[error("kind `{0}` is not an accepted document kind")]
    Kind(String),
    /// An Authority-backed pointer (`authority_id` set) is never a Project
    /// document of any kind, so its `kind` must be empty (LAW-82).
    #[error("an authority-backed pointer's kind must be empty, not `{0}`")]
    KindOnAuthority(String),
    #[error("visibility must be `internal` or `client`")]
    Visibility,
    #[error("current_version.version must be a positive integer")]
    Version,
    #[error("current_version.created_at must be an RFC 3339 timestamp in UTC")]
    CreatedAt,
    #[error("current_version.sha256 must be exactly 64 lowercase hexadecimal characters")]
    Sha256,
    #[error("current_version.size_bytes must be a positive integer")]
    Size,
    #[error("previous_version must be absent at version 1 and present after version 1")]
    PreviousVersion,
    #[error(transparent)]
    Notarization(#[from] crate::documents::NotarizationError),
    #[error(transparent)]
    Evidence(#[from] crate::documents::EvidenceError),
    #[error(transparent)]
    Receipt(#[from] crate::documents::ReceiptMetadataError),
}

/// Why a folder name was refused (LAW-241): it cannot be a safe folder
/// below `documents/` (see [`Folder::parse`]), or a caller that needs one of
/// the standard matter folders was given another name. Every folder write
/// fails closed — a refused value is an error, never a silent default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownFolderError(pub String);

impl std::fmt::Display for UnknownFolderError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "`{}` is not a usable folder name: use a relative path of non-empty \
             names without surrounding spaces, `.` or `..`, backslashes, or a \
             reserved top-level name ({})",
            self.0,
            RESERVED_TOP_FOLDERS.join(", ")
        )
    }
}

impl std::error::Error for UnknownFolderError {}

impl DocumentPointer {
    /// Parse YAML and enforce the document-pointer contract.
    ///
    /// # Errors
    /// A YAML shape error or a semantic [`PointerError`].
    pub fn from_yaml(raw: &str) -> anyhow::Result<Self> {
        let pointer: Self = serde_yaml::from_str(raw)?;
        pointer.validate()?;
        Ok(pointer)
    }

    /// Serialize the stable committed representation.
    ///
    /// # Errors
    /// A YAML serialization failure.
    pub fn to_yaml(&self) -> anyhow::Result<String> {
        Ok(serde_yaml::to_string(self)?)
    }

    /// Enforce constraints serde's field types cannot express.
    ///
    /// # Errors
    /// The first semantic pointer violation.
    pub fn validate(&self) -> Result<(), PointerError> {
        if self.checkout_path.as_deref().is_some_and(|path| {
            path.is_empty()
                || path.len() > 4096
                || path.split('/').any(|part| {
                    part.is_empty()
                        || matches!(part, "." | "..")
                        || part.len() > 255
                        || part.contains('\\')
                        || part.chars().any(char::is_control)
                })
        }) {
            return Err(PointerError::CheckoutPath);
        }
        let label = |value: &str| {
            !value.trim().is_empty() && value.len() <= 200 && !value.chars().any(char::is_control)
        };
        let stripe_ok = self.stripe_invoice_id.as_deref().is_none_or(|id| {
            id.strip_prefix("in_").is_some_and(|rest| {
                !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric())
            })
        });
        if !stripe_ok
            || self.source.is_some() != self.external_id.is_some()
            || (self.stripe_invoice_id.is_some() && self.source.is_some())
            || self.external_id.as_deref().is_some_and(|id| !label(id))
        {
            return Err(PointerError::InvoiceRecord);
        }

        if self.authority_id.is_some() {
            if !self.kind.is_empty() {
                return Err(PointerError::KindOnAuthority(self.kind.clone()));
            }
        } else if !rules::kind::Kind::parse(&self.kind)
            .is_some_and(|kind| kind.valid_for(rules::kind::Lane::Asset))
        {
            return Err(PointerError::Kind(self.kind.clone()));
        }
        if !matches!(self.visibility.as_str(), "internal" | "client") {
            return Err(PointerError::Visibility);
        }
        if self.current_version.version == 0 {
            return Err(PointerError::Version);
        }
        let created_at = DateTime::parse_from_rfc3339(&self.current_version.created_at)
            .map_err(|_| PointerError::CreatedAt)?;
        if created_at.offset() != &FixedOffset::east_opt(0).ok_or(PointerError::CreatedAt)? {
            return Err(PointerError::CreatedAt);
        }
        let sha = self.current_version.sha256.as_bytes();
        if sha.len() != 64
            || !sha
                .iter()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(byte))
        {
            return Err(PointerError::Sha256);
        }
        if self.current_version.size_bytes <= 0 {
            return Err(PointerError::Size);
        }
        if (self.current_version.version == 1) != self.previous_version.is_none() {
            return Err(PointerError::PreviousVersion);
        }
        for notarization in &self.notarization {
            notarization.validate()?;
        }
        if let Some(evidence) = &self.evidence {
            evidence.validate()?;
        }
        if let Some(receipt) = &self.receipt {
            receipt.validate(&self.kind)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_link_names_one_synced_project_document() {
        let link = desktop_link("sample-estate", "Work Product/50% draft.md").unwrap();
        assert_eq!(
            link,
            "navigator://files/sample-estate/documents/Work%20Product/50%25%20draft.md"
        );
        assert_eq!(
            desktop_link_path(&link).unwrap(),
            std::path::Path::new("sample-estate/documents/Work Product/50% draft.md")
        );
        assert_eq!(desktop_link("sample-estate", "mail/one/a.EML"), None);
        let attachment = desktop_link("sample-estate", "mail/one/a.pdf").unwrap();
        assert_eq!(
            desktop_link_path(&attachment).unwrap(),
            std::path::Path::new("sample-estate/mail/one/a.pdf")
        );
        for link in [
            "https://files/sample/documents/a.pdf",
            "navigator://files/sample/documents",
            "navigator://files/sample/documents/",
            "navigator://files/sample/notes/a.pdf",
            "navigator://files/sample/documents/../../a.pdf",
            "navigator://files/sample/documents/%2e%2e/a.pdf",
            "navigator://files/sample/documents/a%2Fb.pdf",
            "navigator://files/sample/documents/%ff.pdf",
        ] {
            assert_eq!(desktop_link_path(link), None, "{link}");
        }
    }

    #[test]
    fn docket_link_names_match_the_integrity_values() {
        for link in [
            DocketLink::Unresolved,
            DocketLink::NumberPending,
            DocketLink::Verified,
            DocketLink::Disagrees,
        ] {
            assert_eq!(serde_json::json!(link.as_str()), serde_json::json!(link));
        }
    }

    fn pointer() -> DocumentPointer {
        DocumentPointer {
            receipt: None,
            checkout_path: None,
            kind: "agreement".into(),
            visibility: "internal".into(),
            folder: None,
            current_version: PointerVersion {
                version: 1,
                asset_id: Uuid::now_v7(),
                created_at: "2026-09-05T12:00:00Z".into(),
                sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
                size_bytes: 42,
                canonical_url: None,
                checked_on: None,
            },
            previous_version: None,
            authority_id: None,
            docusign_envelope_id: None,
            retainer: None,
            stripe_invoice_id: None,
            source: None,
            external_id: None,
            signing: None,
            notarization: Vec::new(),
            service: Vec::new(),
            evidence: None,
        }
    }

    fn evidence_pointer() -> DocumentPointer {
        let mut pointer = pointer();
        pointer.kind = String::new();
        pointer.authority_id = Some(Uuid::now_v7());
        pointer.current_version.canonical_url = Some("https://example.test/opinion".into());
        pointer.current_version.checked_on = Some("2026-09-05".into());
        pointer
    }

    #[test]
    fn round_trips_the_committed_yaml_shape() {
        let expected = pointer();
        let yaml = expected.to_yaml().unwrap();
        assert_eq!(DocumentPointer::from_yaml(&yaml).unwrap(), expected);
    }

    #[test]
    fn rejects_a_non_utc_timestamp_and_a_broken_chain() {
        let mut invalid = pointer();
        invalid.current_version.created_at = "2026-09-05T08:00:00-04:00".into();
        assert_eq!(invalid.validate(), Err(PointerError::CreatedAt));
        invalid.current_version.created_at = "2026-09-05T12:00:00Z".into();
        invalid.current_version.version = 2;
        assert_eq!(invalid.validate(), Err(PointerError::PreviousVersion));
    }

    /// `current_version.created_at` is required, not merely
    /// validated-when-present: a committed Pointer that omits the key
    /// entirely fails to parse at all, so `project gate --check` (which
    /// calls `from_yaml` on every committed pointer) fails it too.
    #[test]
    fn a_pointer_missing_created_at_entirely_fails_to_parse() {
        let yaml = "kind: agreement\n\
                     visibility: internal\n\
                     current_version:\n  \
                       version: 1\n  \
                       asset_id: 018f3b1a-0000-7000-8000-000000000000\n  \
                       sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  \
                       size_bytes: 42\n";
        let error = DocumentPointer::from_yaml(yaml).unwrap_err();
        assert!(
            error.to_string().contains("created_at"),
            "the parse failure should name the missing field: {error}"
        );
    }

    /// An evidence capture's pointer (LAW-50) reuses this same struct rather
    /// than a parallel shape: `authority_id` on the identity, `canonical_url`
    /// and `checked_on` on the revision. It round-trips and validates like
    /// any other pointer — the new fields are additive, not a second schema.
    #[test]
    fn an_authority_backed_pointer_round_trips_and_validates() {
        let expected = evidence_pointer();
        assert!(expected.validate().is_ok());
        let yaml = expected.to_yaml().unwrap();
        assert!(yaml.contains("authority_id"));
        assert!(yaml.contains("canonical_url"));
        assert!(yaml.contains("checked_on"));
        assert_eq!(DocumentPointer::from_yaml(&yaml).unwrap(), expected);
    }

    /// A pointer with no Authority — every non-evidence document kind —
    /// serializes none of the three new fields, so an older reader (or a
    /// byte-for-byte diff) never sees noise it does not understand.
    #[test]
    fn a_plain_document_pointer_serializes_no_authority_fields() {
        let plain = pointer();
        let yaml = plain.to_yaml().unwrap();
        assert!(!yaml.contains("authority_id"));
        assert!(!yaml.contains("canonical_url"));
        assert!(!yaml.contains("checked_on"));
    }

    /// LAW-82: an Authority-backed pointer is never a Project document of any
    /// kind, so a non-empty `kind` (even `exhibit`) alongside `authority_id`
    /// is rejected, not silently accepted.
    #[test]
    fn an_authority_pointer_with_a_nonempty_kind_is_rejected() {
        let mut invalid = evidence_pointer();
        invalid.kind = "exhibit".into();
        assert_eq!(
            invalid.validate(),
            Err(PointerError::KindOnAuthority("exhibit".into()))
        );
    }

    /// `docusign_envelope_id` and the invoice record keys are additive and
    /// optional: absent by default, round-trip when set, and unknown keys are rejected.
    #[test]
    fn envelope_and_invoice_record_keys_are_optional_and_round_trip() {
        let mut plain = pointer();
        let plain_yaml = plain.to_yaml().unwrap();
        assert!(!plain_yaml.contains("docusign_envelope_id"));
        assert!(!plain_yaml.contains("stripe_invoice_id"));
        assert!(DocumentPointer::from_yaml(&plain_yaml)
            .unwrap()
            .validate()
            .is_ok());

        plain.kind = "invoice".into();
        plain.stripe_invoice_id = Some("in_1Synthetic".into());
        let yaml = plain.to_yaml().unwrap();
        assert!(yaml.contains("stripe_invoice_id: in_1Synthetic"));
        assert_eq!(DocumentPointer::from_yaml(&yaml).unwrap(), plain);

        let mut check = pointer();
        check.kind = "invoice".into();
        check.source = Some(CollectionSource::Check);
        check.external_id = Some("1001".into());
        let yaml = check.to_yaml().unwrap();
        assert!(
            yaml.contains("source: check") && yaml.contains("external_id: '1001'"),
            "{yaml}"
        );
        assert_eq!(DocumentPointer::from_yaml(&yaml).unwrap(), check);

        for broken in [
            DocumentPointer {
                stripe_invoice_id: Some("inv-1".into()),
                ..pointer()
            },
            DocumentPointer {
                source: Some(CollectionSource::Wire),
                ..pointer()
            },
            DocumentPointer {
                stripe_invoice_id: Some("in_1".into()),
                source: Some(CollectionSource::Other),
                external_id: Some("x".into()),
                ..pointer()
            },
        ] {
            assert_eq!(broken.validate(), Err(PointerError::InvoiceRecord));
        }
    }

    /// LAW-189: `folder:` is optional, absent from a pointer that names
    /// none, round-trips one of the five names, and refuses any other.
    #[test]
    fn folder_is_optional_round_trips_and_defaults_from_kind() {
        let mut plain = pointer();
        assert!(!plain.to_yaml().unwrap().contains("folder"));
        // A pointer with no `folder:` defaults to Work Product (LAW-189);
        // the Client Production subfolders exist only where a pointer or a
        // migration names them.
        assert_eq!(plain.matter_folder(), MatterFolder::WorkProduct);

        plain.folder = Some(MatterFolder::Discovery.into());
        let yaml = plain.to_yaml().unwrap();
        assert!(yaml.contains("folder: Discovery\n"), "{yaml}");
        assert_eq!(DocumentPointer::from_yaml(&yaml).unwrap(), plain);

        // A Project's own folder round-trips like a standard one.
        let own = yaml.replace("folder: Discovery", "folder: Licenses and Renewals/2027");
        let parsed = DocumentPointer::from_yaml(&own).unwrap();
        assert_eq!(
            parsed.matter_folder().as_str(),
            "Licenses and Renewals/2027"
        );
        assert_eq!(parsed.matter_folder().standard(), None);

        for refused in [
            "../Outside",
            " Padded",
            "a//b",
            "rules",
            "mail/inbox",
            "a\\b",
        ] {
            let invalid = yaml.replace("folder: Discovery", &format!("folder: '{refused}'"));
            assert!(DocumentPointer::from_yaml(&invalid).is_err(), "{refused}");
        }

        for (kind, folder) in [
            ("exhibit", MatterFolder::ClientProduction),
            ("letter", MatterFolder::CorrespondenceServed),
            ("pleading", MatterFolder::DocketFilings),
            ("filing", MatterFolder::DocketFilings),
            ("order", MatterFolder::DocketFilings),
            ("memo", MatterFolder::ResearchWorkProduct),
            ("motion", MatterFolder::MotionsWorkProduct),
            ("stipulation", MatterFolder::StipulationsWorkProduct),
            ("transcript", MatterFolder::ClientCallsWorkProduct),
            ("onboarding", MatterFolder::Engagement),
            ("unclassified", MatterFolder::WorkProduct),
        ] {
            assert_eq!(MatterFolder::for_kind(kind), folder, "{kind}");
        }
        for folder in MatterFolder::ALL {
            assert_eq!(MatterFolder::parse(folder.as_str()), Some(folder));
        }
    }

    #[test]
    fn sync_provisions_a_folder_for_original_mail() {
        let folder = MatterFolder::parse_checked("Mail (Correspondence)").unwrap();
        assert!(MatterFolder::TREE.contains(&folder));
        assert_eq!(folder.default_kind(), "letter");
    }

    #[test]
    fn receipt_files_use_the_fixed_costs_folder() {
        let folder = MatterFolder::parse_checked("Costs").unwrap();
        assert!(MatterFolder::TREE.contains(&folder));
        assert_eq!(folder.default_kind(), "receipt");
        assert_eq!(MatterFolder::for_kind("receipt"), folder);
        assert_eq!(folder.nested_parent(), None);
    }

    #[test]
    fn receipt_pointer_round_trips_expense_evidence() {
        let mut document = pointer();
        document.kind = "receipt".to_string();
        document.visibility = "internal".to_string();
        let yaml = format!(
            "{base}receipt:
  amount_cents: 2750
  currency: USD
  payee: sample filing service
  category: e_filing_service_fee
  transaction_id: sample-transaction
",
            base = document.to_yaml().unwrap()
        );
        let parsed = DocumentPointer::from_yaml(&yaml).unwrap();
        let written = parsed.to_yaml().unwrap();
        assert!(written.contains("amount_cents: 2750"));
        assert!(written.contains("transaction_id: sample-transaction"));
        assert_eq!(DocumentPointer::from_yaml(&written).unwrap(), parsed);
        for (valid, invalid) in [
            ("kind: receipt", "kind: filing"),
            ("amount_cents: 2750", "amount_cents: 0"),
            ("currency: USD", "currency: usd"),
            ("payee: sample filing service", "payee: ''"),
            ("transaction_id: sample-transaction", "transaction_id: ''"),
        ] {
            assert!(DocumentPointer::from_yaml(&written.replace(valid, invalid)).is_err());
        }
    }

    /// A hand-written `signing` block parses, round-trips, and stays
    /// optional; a method outside the closed list or a malformed date fails
    /// to parse.
    #[test]
    fn signing_is_optional_and_round_trips() {
        let base = "kind: agreement\n\
                    visibility: internal\n\
                    current_version:\n  \
                      version: 1\n  \
                      asset_id: 018f3b1a-0000-7000-8000-000000000000\n  \
                      created_at: 2026-09-05T12:00:00Z\n  \
                      sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  \
                      size_bytes: 42\n";
        assert_eq!(DocumentPointer::from_yaml(base).unwrap().signing, None);

        let signed = format!("{base}signing:\n  method: wet_ink\n  signed_on: 2026-09-04\n");
        let pointer = DocumentPointer::from_yaml(&signed).unwrap();
        assert_eq!(
            pointer.signing,
            Some(crate::documents::Signing {
                method: crate::documents::SigningMethod::WetInk,
                signed_on: chrono::NaiveDate::from_ymd_opt(2026, 9, 4).unwrap(),
            })
        );
        let yaml = pointer.to_yaml().unwrap();
        assert!(yaml.contains("method: wet_ink"), "{yaml}");
        assert_eq!(DocumentPointer::from_yaml(&yaml).unwrap(), pointer);

        for bad in [
            "signing:\n  method: notarized\n  signed_on: 2026-09-04\n",
            "signing:\n  method: docusign\n  signed_on: 09/04/2026\n",
            "signing:\n  method: docusign\n",
            "signing:\n  method: docusign\n  signed_on: 2026-09-04\n  signer: someone\n",
        ] {
            assert!(
                DocumentPointer::from_yaml(&format!("{base}{bad}")).is_err(),
                "{bad}"
            );
        }
    }

    /// A hand-written `notarization` list parses, round-trips, and stays
    /// optional. A notary's name, an unknown method, a bad state code, or a
    /// commission that lapsed before the acknowledgment is refused.
    #[test]
    fn notarization_is_an_optional_list_that_round_trips() {
        let base = "kind: will\n\
                    visibility: internal\n\
                    current_version:\n  \
                      version: 1\n  \
                      asset_id: 018f3b1a-0000-7000-8000-000000000000\n  \
                      created_at: 2026-09-05T12:00:00Z\n  \
                      sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  \
                      size_bytes: 42\n";
        let plain = DocumentPointer::from_yaml(base).unwrap();
        assert!(plain.notarization.is_empty());
        assert!(!plain.to_yaml().unwrap().contains("notarization"));

        let entry = |method: &str, state: &str, expires: &str| {
            format!(
                "- method: {method}\n  acknowledged_on: 2026-09-04\n  state: {state}\n  \
                 county: Clark\n  commission_expires: {expires}\n"
            )
        };
        let two = format!(
            "{base}notarization:\n{}{}",
            entry("in_person", "NV", "2029-01-31"),
            entry("remote_online", "CA", "2027-06-30"),
        );
        let pointer = DocumentPointer::from_yaml(&two).unwrap();
        assert_eq!(pointer.notarization.len(), 2);
        assert_eq!(
            pointer.notarization[1].method,
            crate::documents::NotarizationMethod::RemoteOnline
        );
        assert_eq!(
            DocumentPointer::from_yaml(&pointer.to_yaml().unwrap()).unwrap(),
            pointer
        );

        for bad in [
            entry("by_mail", "NV", "2029-01-31"),
            entry("in_person", "Nevada", "2029-01-31"),
            entry("in_person", "nv", "2029-01-31"),
            entry("in_person", "NV", "2026-09-03"),
            format!(
                "{}  notary_name: Someone\n",
                entry("in_person", "NV", "2029-01-31")
            ),
            format!(
                "{}  commission_number: \"12345\"\n",
                entry("in_person", "NV", "2029-01-31")
            ),
        ] {
            assert!(
                DocumentPointer::from_yaml(&format!("{base}notarization:\n{bad}")).is_err(),
                "{bad}"
            );
        }
    }

    /// A hand-written `service` list parses, round-trips, and stays
    /// optional; an unknown method, a malformed date, or a recipient id
    /// (the pointer is names-only) fails to parse.
    #[test]
    fn service_is_an_optional_list_that_round_trips() {
        let base = "kind: pleading\n\
                    visibility: internal\n\
                    current_version:\n  \
                      version: 1\n  \
                      asset_id: 018f3b1a-0000-7000-8000-000000000000\n  \
                      created_at: 2026-09-05T12:00:00Z\n  \
                      sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  \
                      size_bytes: 42\n";
        let plain = DocumentPointer::from_yaml(base).unwrap();
        assert!(plain.service.is_empty());
        assert!(!plain.to_yaml().unwrap().contains("service"));

        let entry = |method: &str, served_on: &str| {
            format!(
                "- recipient: Example Counsel\n  counsel_for: Defendant Example Co.\n  \
                 method: {method}\n  served_on: {served_on}\n  \
                 address: 200 Sample Street\n  declarant: Pat Sample\n"
            )
        };
        let two = format!(
            "{base}service:\n{}{}",
            entry("mail", "2026-03-05"),
            entry("e_service", "2026-03-06"),
        );
        let pointer = DocumentPointer::from_yaml(&two).unwrap();
        assert_eq!(pointer.service.len(), 2);
        assert_eq!(
            pointer.service[1].method,
            crate::project_service::ServiceMethod::EService
        );
        assert_eq!(
            DocumentPointer::from_yaml(&pointer.to_yaml().unwrap()).unwrap(),
            pointer
        );

        for bad in [
            entry("fax", "2026-03-05"),
            entry("mail", "03/05/2026"),
            format!(
                "{}  recipient_person_id: someone\n",
                entry("mail", "2026-03-05")
            ),
        ] {
            assert!(
                DocumentPointer::from_yaml(&format!("{base}service:\n{bad}")).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn an_unknown_pointer_key_is_rejected() {
        let yaml = "kind: invoice\n\
                     visibility: internal\n\
                     current_version:\n  \
                       version: 1\n  \
                       asset_id: 018f3b1a-0000-7000-8000-000000000000\n  \
                       created_at: 2026-09-05T12:00:00Z\n  \
                       sha256: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n  \
                       size_bytes: 42\n\
                     stripe_invoic_id: 018f3b1a-0000-7000-8000-000000000000\n";
        let error = DocumentPointer::from_yaml(yaml).unwrap_err();
        assert!(
            error.to_string().contains("unknown field"),
            "a typo'd key must fail to parse, not silently vanish: {error}"
        );
    }

    /// A fresh checkout omits the bare `Discovery` folder while pointers
    /// can still name it.
    #[test]
    fn the_fresh_checkout_tree_keeps_bare_discovery_out() {
        assert!(MatterFolder::ALL.contains(&MatterFolder::Discovery));
        assert!(!MatterFolder::TREE.contains(&MatterFolder::Discovery));

        // Every tree name is distinct and parses back to its folder.
        let mut names: Vec<&str> = MatterFolder::TREE.iter().map(|f| f.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), MatterFolder::TREE.len());
        for folder in MatterFolder::TREE {
            assert_eq!(MatterFolder::parse(folder.as_str()), Some(folder));
        }
        assert_eq!(
            MatterFolder::parse("Discovery"),
            Some(MatterFolder::Discovery)
        );
        assert_eq!(MatterFolder::parse("Discoveries"), None);
    }

    /// LAW-215: the seven fixed `Work Product` subfolders nest below
    /// `Work Product`, name their whole path below `documents/`, and hold
    /// their bytes at the nested path.
    #[test]
    fn the_work_product_subfolders_nest_under_work_product() {
        for folder in MatterFolder::ALL {
            let folder_str = folder.as_str();
            assert_eq!(
                folder.is_work_product_subfolder(),
                folder.as_str().starts_with("Work Product/"),
                "{folder_str}"
            );
        }
        // Every nested subfolder — Work Product's seven and Client
        // Production's two — hangs under its parent and nowhere else.
        for folder in MatterFolder::ALL {
            let folder_str = folder.as_str();
            assert_eq!(
                folder.is_nested_subfolder(),
                folder.as_str().contains('/'),
                "{folder_str}"
            );
        }
        assert_eq!(
            MatterFolder::ClientProductionAgreements.nested_parent(),
            Some(MatterFolder::ClientProduction)
        );
        assert_eq!(
            MatterFolder::ClientProductionScreenshots.nested_parent(),
            Some(MatterFolder::ClientProduction)
        );
        assert!(!MatterFolder::ClientProduction.is_nested_subfolder());
        assert_eq!(
            documents_path(
                "agreement.pdf",
                &MatterFolder::ClientProductionAgreements.into()
            ),
            "Client Production/Agreements/agreement.pdf"
        );
        assert_eq!(
            documents_path("img.png", &MatterFolder::ClientProductionScreenshots.into()),
            "Client Production/Screenshots/img.png"
        );
        assert!(!MatterFolder::WorkProduct.is_work_product_subfolder());

        let research = MatterFolder::ResearchWorkProduct;
        assert_eq!(research.as_str(), "Work Product/Research (Work Product)");
        assert_eq!(
            documents_path("memo.docx", &research.into()),
            "Work Product/Research (Work Product)/memo.docx"
        );
        assert_eq!(
            documents_path(
                "Evidence Summaries/notes.md",
                &MatterFolder::DiscoveryWorkProduct.into()
            ),
            "Work Product/Discovery (Work Product)/Evidence Summaries/notes.md"
        );
        // A lawyer-made subfolder inside a fixed one stays part of the slug;
        // the fixed folder is the prefix documents_path prepends.
        assert_eq!(
            documents_path(
                "Answer/motion_to_dismiss.pdf",
                &MatterFolder::PleadingsWorkProduct.into()
            ),
            "Work Product/Pleadings (Work Product)/Answer/motion_to_dismiss.pdf"
        );
    }

    #[test]
    fn a_documents_path_sits_in_its_matter_folder_unless_a_sibling_folder_holds_it() {
        assert_eq!(
            documents_path("pleadings/motion.pdf", &MatterFolder::DocketFilings.into()),
            "Docket Filings/pleadings/motion.pdf"
        );
        assert_eq!(
            documents_path("memo.docx", &MatterFolder::WorkProduct.into()),
            "Work Product/memo.docx"
        );
        assert_eq!(
            documents_path(
                "onboarding/engagement.pdf",
                &MatterFolder::WorkProduct.into()
            ),
            "onboarding/engagement.pdf"
        );
    }

    /// A Project's own folder is just a place: its bytes sit at the folder
    /// plus the slug, and a slug that already starts with its folder never
    /// nests the folder inside itself.
    #[test]
    fn a_projects_own_folder_holds_its_bytes_without_nesting() {
        let own = Folder::parse("Licenses and Renewals").unwrap();
        assert_eq!(own.default_kind(), "unclassified");
        assert_eq!(
            documents_path("Biennial/2027.01.04_renewal.pdf", &own),
            "Licenses and Renewals/Biennial/2027.01.04_renewal.pdf"
        );
        assert_eq!(
            documents_path("Licenses and Renewals/2027.01.04_renewal.pdf", &own),
            "Licenses and Renewals/2027.01.04_renewal.pdf"
        );
        assert_eq!(
            documents_path("Licenses and Renewals Archive/x.pdf", &own),
            "Licenses and Renewals/Licenses and Renewals Archive/x.pdf"
        );
        let standard = Folder::from(MatterFolder::DocketFilings);
        assert_eq!(standard.standard(), Some(MatterFolder::DocketFilings));
        assert_eq!(standard.default_kind(), "pleading");
        assert_eq!(Folder::parse("Docket Filings").unwrap(), standard);
    }

    #[test]
    fn an_asset_metadata_envelope_id_recovers_when_well_formed() {
        let id = Uuid::now_v7();
        let metadata = serde_json::json!({ DOCUSIGN_ENVELOPE_METADATA_KEY: id.to_string() });
        assert_eq!(envelope_id_from_asset_metadata(Some(&metadata)), Some(id));
    }

    #[test]
    fn an_asset_metadata_envelope_id_refuses_a_non_uuid_value() {
        // A fake provider's envelope id is not a real DocuSign envelope;
        // it must not masquerade as one on the pointer.
        let metadata =
            serde_json::json!({ DOCUSIGN_ENVELOPE_METADATA_KEY: "fake-some-notation-1" });
        assert_eq!(envelope_id_from_asset_metadata(Some(&metadata)), None);
    }

    #[test]
    fn asset_metadata_without_the_key_names_no_envelope() {
        assert_eq!(envelope_id_from_asset_metadata(None), None);
        assert_eq!(
            envelope_id_from_asset_metadata(Some(&serde_json::json!({ "other": "key" }))),
            None
        );
    }

    #[test]
    fn a_pointer_refuses_each_malformed_field() {
        let broken = |edit: fn(&mut DocumentPointer)| {
            let mut pointer = pointer();
            edit(&mut pointer);
            pointer.validate()
        };
        assert_eq!(
            broken(|p| p.checkout_path = Some("documents/../secret.pdf".into())),
            Err(PointerError::CheckoutPath)
        );
        assert_eq!(
            broken(|p| p.kind = "no-such-kind".into()),
            Err(PointerError::Kind("no-such-kind".into()))
        );
        assert_eq!(
            broken(|p| p.visibility = "public".into()),
            Err(PointerError::Visibility)
        );
        assert_eq!(
            broken(|p| p.current_version.version = 0),
            Err(PointerError::Version)
        );
        assert_eq!(
            broken(|p| p.current_version.sha256 = "0123".into()),
            Err(PointerError::Sha256)
        );
        assert_eq!(
            broken(|p| p.current_version.size_bytes = 0),
            Err(PointerError::Size)
        );
        let blank_claim = |p: &mut DocumentPointer| {
            p.evidence = Some(crate::documents::Evidence {
                dated_at: None,
                source: Some("an email".into()),
                attachment: None,
                confidence: None,
                supports: vec![" ".into()],
            });
        };
        assert_eq!(
            broken(blank_claim),
            Err(PointerError::Evidence(
                crate::documents::EvidenceError::Claim(0)
            ))
        );
        let blank_source = |p: &mut DocumentPointer| {
            p.evidence = Some(crate::documents::Evidence {
                dated_at: None,
                source: Some(" ".into()),
                attachment: None,
                confidence: None,
                supports: Vec::new(),
            });
        };
        assert_eq!(
            broken(blank_source),
            Err(PointerError::Evidence(
                crate::documents::EvidenceError::Source
            ))
        );
    }

    #[test]
    fn a_folder_gives_its_files_a_kind_and_an_unknown_folder_is_named() {
        for (folder, kind) in [
            (MatterFolder::ClientProduction, "exhibit"),
            (MatterFolder::Emails, "letter"),
            (MatterFolder::Costs, "receipt"),
            (MatterFolder::ClientCallsWorkProduct, "transcript"),
            (MatterFolder::ResearchWorkProduct, "memo"),
            (MatterFolder::StipulationsWorkProduct, "stipulation"),
            (MatterFolder::Engagement, "onboarding"),
        ] {
            assert_eq!(folder.default_kind(), kind);
            assert_eq!(MatterFolder::parse_checked(folder.as_str()), Ok(folder));
        }
        assert_eq!(
            MatterFolder::parse_checked("Sample Folder"),
            Err(UnknownFolderError("Sample Folder".into()))
        );
    }

    #[test]
    fn a_folder_names_the_kind_its_files_take_by_default() {
        for (folder, kind) in [
            (MatterFolder::MotionsWorkProduct, "filing"),
            (MatterFolder::StipulationsWorkProduct, "stipulation"),
            (MatterFolder::ResearchWorkProduct, "memo"),
            (MatterFolder::Engagement, "onboarding"),
            (MatterFolder::ClientProduction, "exhibit"),
            (MatterFolder::Emails, "letter"),
            (MatterFolder::Costs, "receipt"),
            (MatterFolder::DocketFilings, "pleading"),
            (MatterFolder::ClientCallsWorkProduct, "transcript"),
            (MatterFolder::ClientProductionAgreements, "unclassified"),
        ] {
            assert_eq!(folder.default_kind(), kind);
        }
    }
}
