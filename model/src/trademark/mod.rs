//! A Trademark Application: the YAML a Project checkout keeps under
//! `trademarks/<slug>.yaml`, the offline rules a United States application
//! must satisfy before a lawyer files it, and the USPTO fee quote.
//!
//! Every rule here is pure: the caller supplies the date the check runs as
//! of, so a finding never depends on the clock it was run under.

pub mod deadlines;
pub mod id_manual;
pub mod sheet;
pub mod st96;

use std::collections::BTreeSet;
use std::fmt::Write as _;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use self::id_manual::{IdMatch, IdMatchKind};

/// The directory a Project checkout keeps its Trademark Applications in.
pub const DIRECTORY: &str = "trademarks";

/// The lowest and highest Nice classes.
pub const CLASSES: std::ops::RangeInclusive<u8> = 1..=45;

/// USPTO base application fee per class, in cents (37 CFR 2.6(a)(1)(ii)).
pub const BASE_FEE_PER_CLASS: u64 = 35_000;
/// Surcharge per class when the application lacks an element the base
/// application requires (37 CFR 2.6(a)(1)(iv)).
pub const INSUFFICIENT_INFORMATION_SURCHARGE: u64 = 10_000;
/// Surcharge per class whose identification is free-form text rather than an
/// ID Manual entry (37 CFR 2.6(a)(1)(v)).
pub const FREE_FORM_SURCHARGE: u64 = 20_000;
/// Surcharge per additional block of identification characters in one class
/// (37 CFR 2.6(a)(1)(vi)).
pub const LONG_IDENTIFICATION_SURCHARGE: u64 = 20_000;
/// The identification characters one class carries before the long-text
/// surcharge applies, and the size of each surcharged block after it.
pub const IDENTIFICATION_BLOCK_CHARS: usize = 1_000;

/// One Trademark Application.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TrademarkApplication {
    pub mark: Mark,
    pub owner: Owner,
    pub classes: Vec<GoodsServicesClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<License>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signer: Option<Signer>,
    /// The USPTO record of an application already filed, as TSDR reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filed: Option<FiledRecord>,
    /// The state of `navigator project trademark file`, step by step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filing: Option<FilingRun>,
}

/// One step of `navigator project trademark file`, in run order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilingStep {
    /// `check` passed with no error finding.
    Check,
    /// The input sheet was staged and every specimen's bytes were found.
    Sheet,
    /// Trademark Center was filled up to the signature screen.
    Entry,
    /// The lawyer submitted; the serial number and receipt are recorded.
    Submission,
    /// The TSDR record was imported and its Deadlines queued for review.
    Import,
    /// A Task to check the USPTO status was opened.
    Task,
    /// The drafted invoice was offered.
    Invoice,
}

impl FilingStep {
    /// Every step, in run order.
    pub const ALL: [Self; 7] = [
        Self::Check,
        Self::Sheet,
        Self::Entry,
        Self::Submission,
        Self::Import,
        Self::Task,
        Self::Invoice,
    ];
}

/// What a filing run has done so far.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FilingRun {
    /// The steps completed, in run order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub completed: Vec<FilingStep>,
    /// The Firm fee per class, in cents, the invoice offer quotes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firm_fee_per_class: Option<u64>,
    /// The staged input sheet, as the Pointer `project sync` writes for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<String>,
}

impl FilingRun {
    /// The next step to run, or `None` once every step is done.
    #[must_use]
    pub fn next(&self) -> Option<FilingStep> {
        FilingStep::ALL
            .into_iter()
            .find(|step| !self.completed.contains(step))
    }

    /// Record `step` as done.
    pub fn complete(&mut self, step: FilingStep) {
        if !self.completed.contains(&step) {
            self.completed.push(step);
        }
    }
}

/// The mark as applied for.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Mark {
    pub text: String,
    #[serde(rename = "type")]
    pub mark_type: MarkType,
}

/// How the mark is drawn (37 CFR 2.52).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkType {
    StandardCharacters,
    SpecialForm,
}

/// The applicant: the owner of the mark.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Owner {
    pub name: String,
    pub entity_type: String,
    pub jurisdiction: String,
}

/// The filing basis one class claims (15 U.S.C. 1051).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FilingBasis {
    /// Section 1(a): the mark is in use in commerce.
    UseInCommerce,
    /// Section 1(b): a bona fide intent to use the mark in commerce.
    IntentToUse,
}

impl FilingBasis {
    /// The statutory section as practitioners write it.
    #[must_use]
    pub const fn section(self) -> &'static str {
        match self {
            Self::UseInCommerce => "1(a)",
            Self::IntentToUse => "1(b)",
        }
    }
}

/// One Nice class and the goods or services identified in it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GoodsServicesClass {
    pub number: u8,
    pub basis: FilingBasis,
    pub identification: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id_manual: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_use: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_use_in_commerce: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub specimens: Vec<Specimen>,
}

/// Where a specimen was captured.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpecimenKind {
    /// A web page, including an online store listing.
    #[default]
    Web,
    /// An app-store listing.
    AppStore,
    /// A label, tag, package, or photograph of the goods.
    Physical,
}

/// One specimen of use.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Specimen {
    pub path: String,
    #[serde(default)]
    pub kind: SpecimenKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accessed_on: Option<NaiveDate>,
    /// The seller or developer the platform names on the captured page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform_seller: Option<String>,
}

/// How the owner controls use by another party (15 U.S.C. 1055).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct License {
    pub kind: LicenseKind,
    /// The Project document pointer that evidences the control.
    pub pointer: String,
}

/// The relationship through which the owner controls the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseKind {
    RelatedCompany,
    WrittenLicense,
}

/// The person who signs the verified statement.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Signer {
    pub name: String,
    pub capacity: String,
}

/// The USPTO record of a filed application.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FiledRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_number: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filing_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_date: Option<NaiveDate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// The date the mark was published for opposition.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publication_date: Option<NaiveDate>,
    /// The date the Notice of Allowance issued (Section 1(b)).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance_date: Option<NaiveDate>,
    /// The date the latest office action was e-mailed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub office_action_date: Option<NaiveDate>,
    /// The Pointer to the imported TSDR record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tsdr_record: Option<String>,
    /// The Pointer to the Trademark Center filing receipt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<String>,
    /// The replay keys of the Deadline proposals already queued for review.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposed_deadlines: Vec<String>,
}

/// Whether a finding blocks filing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Error,
    Warning,
}

/// One rule a Trademark Application can break, with its stable code.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Rule {
    /// The application names no mark text, owner, or class.
    MissingField,
    /// A class number outside 1 through 45.
    ClassOutOfRange,
    /// The same class appears twice.
    DuplicateClass,
    /// A 1(a) class without both first-use dates.
    UseDatesRequired,
    /// First use anywhere falls after first use in commerce.
    UseDatesOutOfOrder,
    /// A date after the day the check runs.
    FutureDate,
    /// A 1(a) class without a specimen.
    SpecimenRequired,
    /// A web or app-store specimen without its URL and access date.
    SpecimenSourceRequired,
    /// A specimen's seller is not the owner and no license shows control.
    SellerNotOwner,
    /// A 1(b) class carries use dates or specimens.
    IntentToUseCarriesUse,
    /// A specimen path is not a Pointer under `blobs/`.
    SpecimenNotPointer,
    /// A class's identification is free-form text.
    FreeFormIdentification,
    /// The `id_manual` reference does not match the identification.
    IdManualMismatch,
    /// A referenced or matched Term ID has a status other than A.
    IdManualStatus,
}

impl Rule {
    /// Whether filing with this finding unresolved leaves out an element the
    /// base application requires, so the insufficient-information surcharge
    /// applies.
    #[must_use]
    pub const fn is_missing_base_element(self) -> bool {
        matches!(
            self,
            Self::MissingField
                | Self::UseDatesRequired
                | Self::SpecimenRequired
                | Self::SpecimenSourceRequired
        )
    }

    /// Whether `navigator project gate` applies the rule. The gate holds the
    /// rules that read only the file: never the clock, and never the ID
    /// Manual copy, which differs from machine to machine.
    #[must_use]
    pub const fn in_gate(self) -> bool {
        matches!(
            self,
            Self::MissingField
                | Self::ClassOutOfRange
                | Self::DuplicateClass
                | Self::SpecimenRequired
                | Self::SpecimenSourceRequired
                | Self::SellerNotOwner
                | Self::IntentToUseCarriesUse
                | Self::SpecimenNotPointer
        )
    }

    /// The stable code a finding prints.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::MissingField => "TM001",
            Self::ClassOutOfRange => "TM002",
            Self::DuplicateClass => "TM003",
            Self::UseDatesRequired => "TM004",
            Self::UseDatesOutOfOrder => "TM005",
            Self::FutureDate => "TM006",
            Self::SpecimenRequired => "TM007",
            Self::SpecimenSourceRequired => "TM008",
            Self::SellerNotOwner => "TM009",
            Self::IntentToUseCarriesUse => "TM010",
            Self::SpecimenNotPointer => "TM011",
            Self::FreeFormIdentification => "TM101",
            Self::IdManualMismatch => "TM102",
            Self::IdManualStatus => "TM103",
        }
    }

    /// Whether the rule blocks filing.
    #[must_use]
    pub const fn severity(self) -> Severity {
        match self {
            Self::FreeFormIdentification | Self::IdManualMismatch | Self::IdManualStatus => {
                Severity::Warning
            }
            _ => Severity::Error,
        }
    }
}

/// One finding against a Trademark Application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub code: &'static str,
    pub severity: Severity,
    /// The YAML path the finding concerns, such as `classes[0].specimens[1]`.
    pub location: String,
    pub message: String,
    #[serde(skip)]
    pub rule: Rule,
}

impl Finding {
    fn new(rule: Rule, location: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: rule.code(),
            severity: rule.severity(),
            location: location.into(),
            message: message.into(),
            rule,
        }
    }
}

/// How one class's identification reads against the ID Manual.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClassIdentification {
    pub class: u8,
    #[serde(rename = "match")]
    pub kind: IdMatchKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_id: Option<String>,
    /// The nearest ID Manual entries in the class when the text is free-form.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub suggestions: Vec<String>,
}

/// The result of checking one Trademark Application.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckReport {
    pub findings: Vec<Finding>,
    pub identifications: Vec<ClassIdentification>,
}

impl CheckReport {
    /// Whether any finding blocks filing.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        self.findings
            .iter()
            .any(|finding| finding.severity == Severity::Error)
    }
}

/// Fold an imported TSDR record into the Project's application.
///
/// The USPTO record wins for what it reports: the filed record, and each
/// class's identification, basis, and use dates. The Project keeps what TSDR
/// does not carry: the owner's Entity details when present, specimens, ID
/// Manual references, the license, the signer, the receipt, and the queued
/// proposals. A class TSDR reports that the file lacks is added.
#[must_use]
pub fn merge_tsdr(
    existing: Option<TrademarkApplication>,
    imported: TrademarkApplication,
    tsdr_record: &str,
) -> TrademarkApplication {
    let mut merged = existing.unwrap_or_else(|| TrademarkApplication {
        filed: None,
        filing: None,
        ..imported.clone()
    });
    if merged.mark.text.trim().is_empty() {
        merged.mark = imported.mark.clone();
    }
    for (field, value) in [
        (&mut merged.owner.name, &imported.owner.name),
        (&mut merged.owner.entity_type, &imported.owner.entity_type),
        (&mut merged.owner.jurisdiction, &imported.owner.jurisdiction),
    ] {
        if field.trim().is_empty() {
            field.clone_from(value);
        }
    }
    for class in imported.classes {
        match merged
            .classes
            .iter_mut()
            .find(|kept| kept.number == class.number)
        {
            Some(kept) => {
                kept.identification = class.identification;
                kept.basis = class.basis;
                kept.first_use = class.first_use;
                kept.first_use_in_commerce = class.first_use_in_commerce;
            }
            None => merged.classes.push(class),
        }
    }
    let kept = merged.filed.take().unwrap_or_default();
    let reported = imported.filed.unwrap_or_default();
    merged.filed = Some(FiledRecord {
        tsdr_record: Some(tsdr_record.to_string()),
        receipt: kept.receipt,
        proposed_deadlines: kept.proposed_deadlines,
        serial_number: reported.serial_number.or(kept.serial_number),
        ..reported
    });
    merged
}

/// Parse a Trademark Application from YAML.
pub fn parse_yaml(raw: &str) -> Result<TrademarkApplication, serde_yaml::Error> {
    serde_yaml::from_str(raw)
}

/// The findings `navigator project gate` reports for `application`.
#[must_use]
pub fn gate_findings(application: &TrademarkApplication) -> Vec<Finding> {
    check(application, &[], NaiveDate::MAX)
        .findings
        .into_iter()
        .filter(|finding| finding.rule.in_gate())
        .collect()
}

/// The stable code for a trademark file the gate cannot read as an
/// application.
pub const UNREADABLE_CODE: &str = "TM000";

/// Check `application` as of `today` against `manual`.
#[must_use]
pub fn check(
    application: &TrademarkApplication,
    manual: &[id_manual::Entry],
    today: NaiveDate,
) -> CheckReport {
    let mut findings = Vec::new();
    check_required(application, &mut findings);
    let mut seen = BTreeSet::new();
    let mut identifications = Vec::new();
    for (index, class) in application.classes.iter().enumerate() {
        let at = format!("classes[{index}]");
        if !CLASSES.contains(&class.number) {
            findings.push(Finding::new(
                Rule::ClassOutOfRange,
                &at,
                format!(
                    "class {} is outside Nice classes 1 through 45",
                    class.number
                ),
            ));
        } else if !seen.insert(class.number) {
            findings.push(Finding::new(
                Rule::DuplicateClass,
                &at,
                format!(
                    "class {} appears more than once; list each class once",
                    class.number
                ),
            ));
        }
        match class.basis {
            FilingBasis::UseInCommerce => check_use_class(class, &at, today, &mut findings),
            FilingBasis::IntentToUse => check_intent_class(class, &at, &mut findings),
        }
        check_specimen_sources(class, &at, today, &mut findings);
        identifications.push(identify(class, &at, manual, &mut findings));
    }
    check_seller(application, &mut findings);
    CheckReport {
        findings,
        identifications,
    }
}

fn check_required(application: &TrademarkApplication, findings: &mut Vec<Finding>) {
    let required = [
        ("mark.text", application.mark.text.as_str()),
        ("owner.name", application.owner.name.as_str()),
        ("owner.entity_type", application.owner.entity_type.as_str()),
        (
            "owner.jurisdiction",
            application.owner.jurisdiction.as_str(),
        ),
    ];
    for (field, value) in required {
        if value.trim().is_empty() {
            findings.push(Finding::new(
                Rule::MissingField,
                field,
                format!("`{field}` is required"),
            ));
        }
    }
    if application.classes.is_empty() {
        findings.push(Finding::new(
            Rule::MissingField,
            "classes",
            "an application identifies goods or services in at least one class",
        ));
    }
    for (index, class) in application.classes.iter().enumerate() {
        if class.identification.trim().is_empty() {
            findings.push(Finding::new(
                Rule::MissingField,
                format!("classes[{index}].identification"),
                "each class identifies its goods or services",
            ));
        }
    }
}

fn check_use_class(
    class: &GoodsServicesClass,
    at: &str,
    today: NaiveDate,
    findings: &mut Vec<Finding>,
) {
    match (class.first_use, class.first_use_in_commerce) {
        (Some(anywhere), Some(commerce)) => {
            if anywhere > commerce {
                findings.push(Finding::new(
                    Rule::UseDatesOutOfOrder,
                    at,
                    format!(
                        "first_use {anywhere} is after first_use_in_commerce {commerce}; use anywhere \
                         cannot begin after use in commerce (37 CFR 2.34(a)(1)(iv))"
                    ),
                ));
            }
            for (field, date) in [("first_use", anywhere), ("first_use_in_commerce", commerce)] {
                future(date, &format!("{at}.{field}"), today, findings);
            }
        }
        _ => findings.push(Finding::new(
            Rule::UseDatesRequired,
            at,
            format!(
                "class {} claims use in commerce under 1(a) and needs both first_use and \
                 first_use_in_commerce (37 CFR 2.34(a)(1)(iii)-(iv))",
                class.number
            ),
        )),
    }
    if class.specimens.is_empty() {
        findings.push(Finding::new(
            Rule::SpecimenRequired,
            at,
            format!(
                "class {} claims use in commerce under 1(a) and needs at least one specimen \
                 (37 CFR 2.56(a))",
                class.number
            ),
        ));
    }
}

fn check_intent_class(class: &GoodsServicesClass, at: &str, findings: &mut Vec<Finding>) {
    if class.first_use.is_some()
        || class.first_use_in_commerce.is_some()
        || !class.specimens.is_empty()
    {
        findings.push(Finding::new(
            Rule::IntentToUseCarriesUse,
            at,
            format!(
                "class {} claims intent to use under 1(b); remove its first-use dates and \
                 specimens, or claim use in commerce under 1(a)",
                class.number
            ),
        ));
    }
}

fn check_specimen_sources(
    class: &GoodsServicesClass,
    at: &str,
    today: NaiveDate,
    findings: &mut Vec<Finding>,
) {
    for (index, specimen) in class.specimens.iter().enumerate() {
        let at = format!("{at}.specimens[{index}]");
        if !is_pointer_path(&specimen.path) {
            findings.push(Finding::new(
                Rule::SpecimenNotPointer,
                format!("{at}.path"),
                format!(
                    "`{}` is not a Pointer; stage the specimen under `documents/`, run `navigator \
                     project sync`, and name its `blobs/<slug>.yaml` Pointer",
                    specimen.path.trim()
                ),
            ));
        }
        if specimen.kind != SpecimenKind::Physical {
            let url_missing = specimen
                .url
                .as_deref()
                .is_none_or(|url| url.trim().is_empty());
            if url_missing || specimen.accessed_on.is_none() {
                findings.push(Finding::new(
                    Rule::SpecimenSourceRequired,
                    &at,
                    "a web or app-store specimen needs its url and accessed_on date \
                     (37 CFR 2.56(c))",
                ));
            }
        }
        if let Some(accessed_on) = specimen.accessed_on {
            future(accessed_on, &format!("{at}.accessed_on"), today, findings);
        }
    }
}

/// Whether `path` names a Pointer: a `.yaml` or `.yml` file under `blobs/`.
#[must_use]
pub fn is_pointer_path(path: &str) -> bool {
    let path = path.trim();
    path.strip_prefix("blobs/")
        .is_some_and(|rest| !rest.is_empty() && !rest.split('/').any(|part| part == ".."))
        && std::path::Path::new(path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
}

fn future(date: NaiveDate, at: &str, today: NaiveDate, findings: &mut Vec<Finding>) {
    if date > today {
        findings.push(Finding::new(
            Rule::FutureDate,
            at,
            format!("{date} is after {today}"),
        ));
    }
}

/// Compare names the way a reader would: trimmed, case-insensitive, and with
/// runs of whitespace collapsed.
fn same_name(left: &str, right: &str) -> bool {
    let fold = |name: &str| {
        name.split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    fold(left) == fold(right)
}

fn check_seller(application: &TrademarkApplication, findings: &mut Vec<Finding>) {
    if application.license.is_some() {
        return;
    }
    for (class_index, class) in application.classes.iter().enumerate() {
        for (index, specimen) in class.specimens.iter().enumerate() {
            let Some(seller) = specimen.platform_seller.as_deref() else {
                continue;
            };
            if !same_name(seller, &application.owner.name) {
                findings.push(Finding::new(
                    Rule::SellerNotOwner,
                    format!("classes[{class_index}].specimens[{index}].platform_seller"),
                    format!(
                        "the specimen shows `{}` selling under the mark, not the owner `{}`; the \
                         owner of record must use the mark or control its use, so record a \
                         `license` (related_company or written_license) or file in the user's \
                         name (15 U.S.C. 1055; TMEP 1201.03)",
                        seller.trim(),
                        application.owner.name.trim()
                    ),
                ));
            }
        }
    }
}

fn identify(
    class: &GoodsServicesClass,
    at: &str,
    manual: &[id_manual::Entry],
    findings: &mut Vec<Finding>,
) -> ClassIdentification {
    let reference = class.id_manual.as_deref().map(str::trim);
    let referenced = reference.and_then(|id| manual.iter().find(|entry| entry.id == id));
    let matched: IdMatch = referenced
        .and_then(|entry| id_manual::classify_term(&class.identification, class.number, entry))
        .unwrap_or_else(|| id_manual::classify(&class.identification, class.number, manual));
    let mut suggestions = Vec::new();
    if matched.kind == IdMatchKind::FreeForm {
        suggestions = id_manual::nearest(&class.identification, Some(class.number), manual, 3)
            .into_iter()
            .map(|entry| format!("{} {}", entry.id, entry.text))
            .collect();
        let mut message = format!(
            "class {} identification is free-form text, not an ID Manual entry; it adds a \
             ${} surcharge",
            class.number,
            FREE_FORM_SURCHARGE / 100
        );
        if !suggestions.is_empty() {
            let _ = write!(message, "; nearest entries: {}", suggestions.join(" | "));
        }
        findings.push(Finding::new(
            Rule::FreeFormIdentification,
            format!("{at}.identification"),
            message,
        ));
    }
    if let Some(reference) = reference {
        if matched.entry_id.as_deref() != Some(reference) {
            findings.push(Finding::new(
                Rule::IdManualMismatch,
                format!("{at}.id_manual"),
                format!(
                    "id_manual `{reference}` does not match the identification text{}",
                    matched
                        .entry_id
                        .as_deref()
                        .map(|id| format!("; it matches `{id}`"))
                        .unwrap_or_default()
                ),
            ));
        }
    }
    let status_entry = referenced.or_else(|| {
        matched
            .entry_id
            .as_deref()
            .and_then(|id| manual.iter().find(|entry| entry.id == id))
    });
    if let Some(entry) = status_entry.filter(|entry| entry.status != id_manual::Status::Added) {
        findings.push(Finding::new(
            Rule::IdManualStatus,
            format!("{at}.id_manual"),
            format!(
                "ID Manual Term ID `{}` has status {}",
                entry.id,
                entry.status.code()
            ),
        ));
    }
    ClassIdentification {
        class: class.number,
        kind: matched.kind,
        entry_id: matched.entry_id,
        suggestions,
    }
}

/// One line of a fee quote, in cents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeeLine {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<u8>,
    pub description: String,
    pub cents: u64,
}

/// A USPTO fee quote, with an optional Firm fee shown on its own lines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FeeQuote {
    pub lines: Vec<FeeLine>,
    pub uspto_cents: u64,
    pub firm_cents: u64,
    pub total_cents: u64,
}

impl FeeQuote {
    /// Each line as a `navigator project invoice create --line` value,
    /// `<description>=<dollars>`, in quote order.
    #[must_use]
    pub fn invoice_lines(&self) -> Vec<String> {
        self.lines
            .iter()
            .map(|line| {
                let class = line
                    .class
                    .map(|class| format!("Class {class} "))
                    .unwrap_or_default();
                format!(
                    "{class}{}={}.{:02}",
                    line.description,
                    line.cents / 100,
                    line.cents % 100
                )
            })
            .collect()
    }
}

/// The long-text surcharge blocks one identification carries.
#[must_use]
pub fn long_identification_blocks(identification: &str) -> u64 {
    let chars = identification.trim().chars().count();
    let extra = chars.saturating_sub(IDENTIFICATION_BLOCK_CHARS);
    u64::try_from(extra.div_ceil(IDENTIFICATION_BLOCK_CHARS)).unwrap_or(u64::MAX)
}

/// Quote the USPTO fees for `application` as filed in its present state,
/// adding `firm_fee_per_class` cents per class as separate Firm lines when
/// given.
#[must_use]
pub fn quote(
    application: &TrademarkApplication,
    report: &CheckReport,
    firm_fee_per_class: Option<u64>,
) -> FeeQuote {
    let mut lines = Vec::new();
    let mut uspto_cents = 0;
    let mut firm_cents = 0;
    let insufficient = report
        .findings
        .iter()
        .any(|finding| finding.rule.is_missing_base_element());
    for (class, identification) in application.classes.iter().zip(&report.identifications) {
        let mut push = |description: String, cents: u64| {
            uspto_cents += cents;
            lines.push(FeeLine {
                class: Some(class.number),
                description,
                cents,
            });
        };
        push("USPTO base application fee".into(), BASE_FEE_PER_CLASS);
        if insufficient {
            push(
                "USPTO insufficient information surcharge".into(),
                INSUFFICIENT_INFORMATION_SURCHARGE,
            );
        }
        if identification.kind == IdMatchKind::FreeForm {
            push(
                "USPTO free-form identification surcharge".into(),
                FREE_FORM_SURCHARGE,
            );
        }
        let blocks = long_identification_blocks(&class.identification);
        if blocks > 0 {
            push(
                format!(
                    "USPTO identification over {IDENTIFICATION_BLOCK_CHARS} characters ({blocks} \
                     additional block(s))"
                ),
                LONG_IDENTIFICATION_SURCHARGE * blocks,
            );
        }
        if let Some(fee) = firm_fee_per_class {
            firm_cents += fee;
            lines.push(FeeLine {
                class: Some(class.number),
                description: "Firm fee".into(),
                cents: fee,
            });
        }
    }
    FeeQuote {
        lines,
        uspto_cents,
        firm_cents,
        total_cents: uspto_cents + firm_cents,
    }
}

/// Format cents as dollars, `$1,234.50`.
#[must_use]
pub fn dollars(cents: u64) -> String {
    let whole = (cents / 100).to_string();
    let mut grouped = String::new();
    for (index, digit) in whole.chars().enumerate() {
        if index > 0 && (whole.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    format!("${grouped}.{:02}", cents % 100)
}

/// Parse a dollar amount such as `500`, `500.5`, or `$1,250.00` into cents.
pub fn parse_dollars(raw: &str) -> Result<u64, String> {
    let cleaned: String = raw
        .trim()
        .trim_start_matches('$')
        .chars()
        .filter(|ch| *ch != ',')
        .collect();
    let invalid = || format!("`{raw}` is not a dollar amount");
    let (whole, fraction) = cleaned.split_once('.').unwrap_or((&cleaned, ""));
    if whole.is_empty() && fraction.is_empty() || fraction.len() > 2 {
        return Err(invalid());
    }
    let digits = |part: &str| part.chars().all(|ch| ch.is_ascii_digit());
    if !digits(whole) || !digits(fraction) {
        return Err(invalid());
    }
    let whole: u64 = if whole.is_empty() {
        0
    } else {
        whole.parse().map_err(|_| invalid())?
    };
    let fraction: u64 = match fraction.len() {
        0 => 0,
        1 => fraction.parse::<u64>().map_err(|_| invalid())? * 10,
        _ => fraction.parse().map_err(|_| invalid())?,
    };
    whole
        .checked_mul(100)
        .and_then(|cents| cents.checked_add(fraction))
        .ok_or_else(invalid)
}

#[cfg(test)]
mod tests;
