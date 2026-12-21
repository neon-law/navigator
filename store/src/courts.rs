//! The court-form registry — reference data for court self-help forms and
//! the offices that accept them.
//!
//! The [`crate::court_seeds::COURT_SEEDS`] table models two things: the
//! courts (name, jurisdiction code, county/city, level) and, nested under
//! each court, the per-form entries keyed to forms-shelf template codes
//! (official form number, title, source URL, sha-256 of the official
//! blank, filing office, filing fee, and the fee-waiver form the office
//! accepts).
//!
//! # No table, deliberately
//!
//! Unlike the other canonical seeds this file is not written to a database:
//! it is compile-time reference data, served by the public catalog and
//! reconciled by the cross-crate guard test (`cli/tests/court_registry.rs`),
//! because fee data must not become part of every environment's seed state.
//! [`embedded`] is strict — it validates every record — so a schema drift
//! fails tests rather than a catalog page later.
//!
//! # The join contract
//!
//! A form entry's `code` is a template code on the forms shelf
//! (`templates/notations/forms/…`): the same code the template's `form:`
//! frontmatter carries and, once the form is vendored, the `forms` crate's
//! `FormMeta.code`. The guard test pins all three together — every entry
//! resolves to a real template, and a vendored `FormMeta`'s URL, pin, and
//! fee fields must equal the registry row's. The reverse direction keeps
//! the shelf honest too: a template under a court directory with no
//! registry entry is an orphan, and orphans fail CI.
//!
//! The blank itself is never checked in: `sha256` pins the official blank
//! where the court publishes it, exactly like the vendored `.sha256` files.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::court_seeds::COURT_SEEDS;

/// One court, or the court that approves a statewide form set. A
/// county-specific court names its county; a city or township court names
/// its city too.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Court {
    /// Stable slug (`eighth_judicial_district_court`). It is also the
    /// template directory name for the court's own forms on the forms
    /// shelf — `templates/notations/forms/united_states/nevada/<key>/`.
    pub key: String,
    /// Display name (`Eighth Judicial District Court`).
    pub name: String,
    /// Jurisdiction code from `store/seeds/Jurisdiction.yaml` (`NV`, `CA`).
    pub jurisdiction: String,
    /// The county the court serves, when it is county-specific.
    pub county: Option<String>,
    /// The city, for a city or township court.
    pub city: Option<String>,
    pub level: CourtLevel,
    /// The forms this court's filing offices accept.
    pub forms: Vec<CourtForm>,
    /// Surveyed forms the court accepts that are not yet vendored as
    /// templates: registry data only, with the same provenance fields, so
    /// the catalog can show the full surveyed inventory before a form has
    /// a guided workflow. Unlike [`Court::forms`], these entries carry no
    /// forms-shelf template and no template-resolution obligation.
    #[serde(default)]
    pub surveyed_forms: Vec<SurveyedForm>,
}

/// A surveyed form a court's filing office accepts that has no forms-shelf
/// template yet — registry data only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SurveyedForm {
    /// Stable slug within the court's record (`nc_100_info`).
    pub key: String,
    /// Human title, as the filing office publishes it.
    pub title: String,
    /// The form number the filing office publishes, when it publishes one.
    pub form_number: Option<String>,
    /// Official page where the blank is published.
    pub source_url: String,
    /// Lowercase sha-256 hex digest of the official blank PDF — the blank
    /// itself is never checked in.
    pub sha256: String,
    /// The office within the court that accepts the filing.
    pub filing_office: String,
    /// The filing fee, when the office publishes a flat one.
    pub filing_fee: Option<FilingFee>,
    /// Prose for tiered, county-varying, or unverified fee schedules —
    /// including the fee-waiver form the office accepts when that waiver
    /// form has no template code to point at.
    pub fee_note: Option<String>,
    /// How the blank's fillability was verified.
    pub fillability: Option<Fillability>,
}

/// The verified fillability of an official blank.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fillability {
    /// The blank's AcroForm field dictionary carries widgets — a program
    /// can fill it in place.
    Fillable,
    /// The official source publishes a flat, print-only PDF: no AcroForm
    /// fields, whatever the filename claims.
    UnfillableSource,
    /// Fillability is not established — the blank could not be
    /// binary-checked (bot challenge, no archive copy, or not downloaded).
    Unverified,
}

/// The class of court a form is filed in. Closed: a new class is an edit
/// here plus a seed row, reviewed together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CourtLevel {
    /// A court of last resort. A statewide self-help form set is registered
    /// under the court that approves it — the forms file in any court of
    /// the state, so the county rows carry only what is unique to them.
    Supreme,
    /// An intermediate appellate court.
    Appellate,
    /// A superior or supreme trial court of general jurisdiction
    /// (California, Washington, New York).
    Superior,
    /// A state judicial-district or county district court
    /// (Nevada, Washington).
    District,
    /// A justice or district court of limited civil jurisdiction.
    Justice,
    /// A city municipal court.
    Municipal,
    /// A probate court for decedents' estates (New York).
    Surrogate,
    /// A city court outside the municipal-court name (New York).
    City,
    /// A family court handling domestic-relations matters (New York).
    Family,
}

/// One form a court's filing office accepts, keyed to a forms-shelf
/// template code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CourtForm {
    /// Forms-shelf template code (`nv__adult_name_change_petition`) — the
    /// join key to the template's `form:` frontmatter and, once the form is
    /// vendored, the `forms` crate's `FormMeta.code`.
    pub code: String,
    /// Human title, matching the template card.
    pub title: String,
    /// The form number the filing office publishes, when it publishes one
    /// (a packet code such as `F-6` counts).
    pub form_number: Option<String>,
    /// Official page where the blank is published.
    pub source_url: String,
    /// Lowercase sha-256 hex digest of the official blank PDF — never the
    /// bytes themselves. A court blank is not checked in, here or anywhere
    /// else in the tree; once the form is vendored this is the pin the
    /// `forms` registry compiles in.
    pub sha256: String,
    /// The office within the court that accepts the filing
    /// (`Family Division Clerk's Office`).
    pub filing_office: String,
    /// The filing fee, when the office publishes a flat one.
    pub filing_fee: Option<FilingFee>,
    /// Where the published schedule is tiered or varies by case value, the
    /// prose the catalog shows instead of a flat amount.
    pub fee_note: Option<String>,
    /// Template code of the fee-waiver form this office accepts.
    pub fee_waiver_code: Option<String>,
}

/// A filing fee as the filing office publishes it: a decimal amount and an
/// ISO 4217 currency code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilingFee {
    /// Decimal amount (`"270.00"`, `"0.00"`).
    pub amount: String,
    /// ISO 4217 alphabetic currency code (`USD`).
    pub currency: String,
}

/// Errors reading or validating the registry.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RegistryError {
    #[error("court key `{0}` is registered twice")]
    DuplicateCourt(String),
    #[error("form code `{0}` is registered twice (under {1} and {2})")]
    DuplicateFormCode(String, String, String),
    #[error("court `{0}`: jurisdiction code `{1}` is not seeded in store/seeds/Jurisdiction.yaml")]
    UnknownJurisdiction(String, String),
    #[error("court `{0}` form `{1}`: source_url must start with https://")]
    InsecureSourceUrl(String, String),
    #[error("court `{0}` form `{1}`: sha256 must be 64 lowercase hex characters")]
    BadSha256(String, String),
    #[error("court `{0}` form `{1}`: filing fee amount `{2}` is not a decimal amount")]
    BadFeeAmount(String, String, String),
    #[error(
        "court `{0}` form `{1}`: filing fee currency `{2}` is not a three-letter ISO 4217 code"
    )]
    BadFeeCurrency(String, String, String),
    #[error("court `{0}` form `{1}`: fee_waiver_code names the form itself")]
    SelfReferentialWaiver(String, String),
    #[error("court `{0}` form `{1}`: field `{2}` must not be blank")]
    BlankField(String, String, &'static str),
}

/// The shipped registry: the court seeds, validated against the registry
/// schema.
///
/// # Errors
///
/// [`RegistryError`] when the shipped seed data fails its own schema.
pub fn embedded() -> Result<Vec<Court>, RegistryError> {
    let courts = COURT_SEEDS.clone();
    validate(&courts)?;
    Ok(courts)
}

/// The jurisdiction codes `store/seeds/Jurisdiction.yaml` seeds.
fn seeded_jurisdiction_codes() -> BTreeSet<String> {
    #[derive(Deserialize)]
    struct Seed {
        records: Vec<Record>,
    }
    #[derive(Deserialize)]
    struct Record {
        code: String,
    }
    serde_yaml::from_str::<Seed>(crate::seed::JURISDICTION_SEED_YAML)
        .expect("Jurisdiction.yaml parses against its seed shape")
        .records
        .into_iter()
        .map(|record| record.code)
        .collect()
}

/// The jurisdiction's display name as `store/seeds/Jurisdiction.yaml`
/// seeds it (`NV` → `Nevada`), or `None` for a code the seed does not carry.
#[must_use]
pub fn jurisdiction_name(code: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct Seed {
        records: Vec<Record>,
    }
    #[derive(Deserialize)]
    struct Record {
        name: String,
        code: String,
    }
    serde_yaml::from_str::<Seed>(crate::seed::JURISDICTION_SEED_YAML)
        .expect("Jurisdiction.yaml parses against its seed shape")
        .records
        .into_iter()
        .find(|record| record.code == code)
        .map(|record| record.name)
}

pub(crate) fn validate(courts: &[Court]) -> Result<(), RegistryError> {
    let jurisdiction_codes = seeded_jurisdiction_codes();
    let mut court_keys = BTreeSet::new();
    let mut form_courts: BTreeMap<&str, &str> = BTreeMap::new();
    for court in courts {
        if !court_keys.insert(court.key.as_str()) {
            return Err(RegistryError::DuplicateCourt(court.key.clone()));
        }
        if !jurisdiction_codes.contains(court.jurisdiction.as_str()) {
            return Err(RegistryError::UnknownJurisdiction(
                court.key.clone(),
                court.jurisdiction.clone(),
            ));
        }
        for form in &court.forms {
            if let Some(previous) = form_courts.get(form.code.as_str()) {
                return Err(RegistryError::DuplicateFormCode(
                    form.code.clone(),
                    (*previous).to_string(),
                    court.key.clone(),
                ));
            }
            form_courts.insert(&form.code, &court.key);
            validate_form(court, form)?;
        }
        for surveyed in &court.surveyed_forms {
            validate_surveyed_form(court, surveyed)?;
        }
    }
    Ok(())
}

fn validate_surveyed_form(court: &Court, surveyed: &SurveyedForm) -> Result<(), RegistryError> {
    let court_key = court.key.as_str();
    let key = surveyed.key.as_str();
    if surveyed.title.trim().is_empty() {
        return Err(RegistryError::BlankField(
            court_key.to_string(),
            key.to_string(),
            "title",
        ));
    }
    if surveyed.filing_office.trim().is_empty() {
        return Err(RegistryError::BlankField(
            court_key.to_string(),
            key.to_string(),
            "filing_office",
        ));
    }
    if !surveyed.source_url.starts_with("https://") {
        return Err(RegistryError::InsecureSourceUrl(
            court_key.to_string(),
            key.to_string(),
        ));
    }
    if !is_sha256_pin(&surveyed.sha256) {
        return Err(RegistryError::BadSha256(
            court_key.to_string(),
            key.to_string(),
        ));
    }
    if let Some(fee) = &surveyed.filing_fee {
        if !is_iso_4217(&fee.currency) {
            return Err(RegistryError::BadFeeCurrency(
                court_key.to_string(),
                key.to_string(),
                fee.currency.clone(),
            ));
        }
        if !is_decimal_amount(&fee.amount) {
            return Err(RegistryError::BadFeeAmount(
                court_key.to_string(),
                key.to_string(),
                fee.amount.clone(),
            ));
        }
    }
    Ok(())
}

fn validate_form(court: &Court, form: &CourtForm) -> Result<(), RegistryError> {
    let court_key = court.key.as_str();
    let code = form.code.as_str();
    if form.title.trim().is_empty() {
        return Err(RegistryError::BlankField(
            court_key.to_string(),
            code.to_string(),
            "title",
        ));
    }
    if form.filing_office.trim().is_empty() {
        return Err(RegistryError::BlankField(
            court_key.to_string(),
            code.to_string(),
            "filing_office",
        ));
    }
    if !form.source_url.starts_with("https://") {
        return Err(RegistryError::InsecureSourceUrl(
            court_key.to_string(),
            code.to_string(),
        ));
    }
    if !is_sha256_pin(&form.sha256) {
        return Err(RegistryError::BadSha256(
            court_key.to_string(),
            code.to_string(),
        ));
    }
    if let Some(fee) = &form.filing_fee {
        if !is_iso_4217(&fee.currency) {
            return Err(RegistryError::BadFeeCurrency(
                court_key.to_string(),
                code.to_string(),
                fee.currency.clone(),
            ));
        }
        if !is_decimal_amount(&fee.amount) {
            return Err(RegistryError::BadFeeAmount(
                court_key.to_string(),
                code.to_string(),
                fee.amount.clone(),
            ));
        }
    }
    if form.fee_waiver_code.as_deref() == Some(code) {
        return Err(RegistryError::SelfReferentialWaiver(
            court_key.to_string(),
            code.to_string(),
        ));
    }
    Ok(())
}

/// The encoding the `.sha256` pin files carry: 64 lowercase hex characters.
fn is_sha256_pin(value: &str) -> bool {
    value.len() == 64
        && value
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a'..='f'))
}

fn is_iso_4217(currency: &str) -> bool {
    currency.len() == 3 && currency.chars().all(|c| c.is_ascii_uppercase())
}

/// A decimal amount: digits with at most one fractional separator, neither
/// side empty. Money is never a float; the string is the display form.
fn is_decimal_amount(amount: &str) -> bool {
    let (whole, fraction) = match amount.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (amount, None),
    };
    let whole = !whole.is_empty() && whole.chars().all(|c| c.is_ascii_digit());
    let fraction = fraction.is_none_or(|f| !f.is_empty() && f.chars().all(|c| c.is_ascii_digit()));
    whole && fraction
}

#[cfg(test)]
mod tests {
    use super::{
        embedded, is_decimal_amount, is_sha256_pin, jurisdiction_name, validate, Court, CourtForm,
        FilingFee, RegistryError,
    };

    const VALID_SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    /// One registered form, parameterized only by the field a negative test
    /// varies.
    fn form(code: &str) -> CourtForm {
        CourtForm {
            code: code.to_string(),
            title: "Petition for Adult Name Change".to_string(),
            form_number: None,
            source_url:
                "https://selfhelp.nvcourts.gov/images/name-change/name-adult-petition-pdf-fillable.pdf"
                    .to_string(),
            sha256: VALID_SHA256.to_string(),
            filing_office: "Family Division Clerk's Office".to_string(),
            filing_fee: None,
            fee_note: None,
            fee_waiver_code: None,
        }
    }

    /// One registered court, parameterized only by the fields a negative
    /// test varies.
    fn court(key: &str, jurisdiction: &str, forms: Vec<CourtForm>) -> Court {
        Court {
            key: key.to_string(),
            name: "Eighth Judicial District Court".to_string(),
            jurisdiction: jurisdiction.to_string(),
            county: Some("Clark".to_string()),
            city: None,
            level: super::CourtLevel::District,
            forms,
            surveyed_forms: Vec::new(),
        }
    }

    #[test]
    fn jurisdiction_name_reads_the_seed_display_name() {
        assert_eq!(
            jurisdiction_name("NV").as_deref(),
            Some("Nevada"),
            "`NV` is seeded as Nevada"
        );
        assert_eq!(
            jurisdiction_name("ZZ"),
            None,
            "a code Jurisdiction.yaml does not seed names nothing"
        );
    }

    #[test]
    fn the_registry_serializes_back_to_its_own_shape() {
        // The public JSON endpoint serves the registry as JSON; the round
        // trip must not invent or drop a field.
        let courts = embedded().expect("shipped court registry must parse and validate");
        let json = serde_json::to_string(&courts).expect("registry serializes");
        let round: Vec<Court> = serde_json::from_str(&json).expect("registry round-trips");
        assert_eq!(round, courts);
    }

    #[test]
    fn embedded_registry_validates() {
        let courts = embedded().expect("shipped court registry must validate");
        assert!(!courts.is_empty(), "registry lists no courts");
        for court in &courts {
            assert!(!court.key.is_empty());
            assert!(!court.name.is_empty());
        }
    }

    #[test]
    fn a_fully_specified_form_entry_is_valid() {
        let mut form = form("nv__adult_name_change_petition");
        form.filing_fee = Some(FilingFee {
            amount: "270.00".to_string(),
            currency: "USD".to_string(),
        });
        form.fee_waiver_code = Some("nv__fee_waiver_application".to_string());
        validate(&[court("eighth_judicial_district_court", "NV", vec![form])])
            .expect("a fully specified form entry validates");
    }

    #[test]
    fn duplicate_court_keys_are_refused() {
        let key = "eighth_judicial_district_court";
        let err = validate(&[court(key, "NV", Vec::new()), court(key, "NV", Vec::new())])
            .expect_err("a duplicate court key must fail");
        assert!(matches!(err, RegistryError::DuplicateCourt(k) if k == key));
    }

    #[test]
    fn duplicate_form_codes_across_courts_are_refused() {
        let err = validate(&[
            court(
                "nevada_supreme_court",
                "NV",
                vec![form("nv__fee_waiver_application")],
            ),
            court(
                "eighth_judicial_district_court",
                "NV",
                vec![form("nv__fee_waiver_application")],
            ),
        ])
        .expect_err("the same code under two courts must fail");
        assert!(matches!(err, RegistryError::DuplicateFormCode(..)));
    }

    #[test]
    fn unseeded_jurisdiction_codes_are_refused() {
        let err = validate(&[court("ontario_court_of_justice", "ON", Vec::new())])
            .expect_err("an unseeded jurisdiction code must fail");
        assert!(
            matches!(err, RegistryError::UnknownJurisdiction(_, code) if code == "ON"),
            "a jurisdiction outside store/seeds/Jurisdiction.yaml must be refused"
        );
    }

    #[test]
    fn insecure_source_urls_and_bad_pins_are_refused() {
        let with = |mutate: fn(&mut CourtForm)| {
            let mut form = form("nv__adult_name_change_petition");
            mutate(&mut form);
            validate(&[court("eighth_judicial_district_court", "NV", vec![form])])
        };
        let err = with(|f| f.source_url = "http://selfhelp.nvcourts.gov/x.pdf".to_string())
            .expect_err("a non-https source_url must fail");
        assert!(matches!(err, RegistryError::InsecureSourceUrl(..)));
        let err =
            with(|f| f.sha256 = "DEADBEEF".to_string()).expect_err("a non-hex sha256 must fail");
        assert!(matches!(err, RegistryError::BadSha256(..)));
    }

    #[test]
    fn malformed_fees_are_refused() {
        let with = |amount: &str, currency: &str| {
            let mut form = form("nv__adult_name_change_petition");
            form.filing_fee = Some(FilingFee {
                amount: amount.to_string(),
                currency: currency.to_string(),
            });
            validate(&[court("eighth_judicial_district_court", "NV", vec![form])])
        };
        let err = with("270", "dollars").expect_err("a non-ISO currency must fail");
        assert!(matches!(err, RegistryError::BadFeeCurrency(..)));
        let err = with("twenty-seven", "USD").expect_err("a non-decimal amount must fail");
        assert!(matches!(err, RegistryError::BadFeeAmount(..)));
    }

    #[test]
    fn a_self_referential_fee_waiver_is_refused() {
        let mut form = form("nv__fee_waiver_application");
        form.fee_waiver_code = Some("nv__fee_waiver_application".to_string());
        let err = validate(&[court("eighth_judicial_district_court", "NV", vec![form])])
            .expect_err("a form cannot waive its own fee");
        assert!(matches!(err, RegistryError::SelfReferentialWaiver(..)));
    }

    #[test]
    fn blank_titles_and_offices_are_refused() {
        let mut form = form("nv__adult_name_change_petition");
        form.title = "   ".to_string();
        let err = validate(&[court("eighth_judicial_district_court", "NV", vec![form])])
            .expect_err("a blank title must fail");
        assert!(matches!(err, RegistryError::BlankField(..)));
    }

    #[test]
    fn a_blank_filing_office_is_refused() {
        let mut form = form("nv__adult_name_change_petition");
        form.filing_office = String::new();
        let err = validate(&[court("eighth_judicial_district_court", "NV", vec![form])])
            .expect_err("a blank filing office must fail");
        assert!(matches!(
            err,
            RegistryError::BlankField(_, _, "filing_office")
        ));
    }

    fn surveyed() -> super::SurveyedForm {
        super::SurveyedForm {
            key: "nc_100_info".to_string(),
            title: "Name Change Information".to_string(),
            form_number: Some("NC-100".to_string()),
            source_url: "https://example.org/forms/nc-100.pdf".to_string(),
            sha256: VALID_SHA256.to_string(),
            filing_office: "Civil Clerk".to_string(),
            filing_fee: Some(FilingFee {
                amount: "435.00".to_string(),
                currency: "USD".to_string(),
            }),
            fee_note: None,
            fillability: Some(super::Fillability::Unverified),
        }
    }

    #[test]
    fn surveyed_forms_carry_the_same_provenance_checks() {
        let with = |mutate: fn(&mut super::SurveyedForm)| {
            let mut entry = surveyed();
            mutate(&mut entry);
            let mut court = court("eighth_judicial_district_court", "NV", Vec::new());
            court.surveyed_forms = vec![entry];
            validate(&[court])
        };
        with(|_| {}).expect("a complete surveyed form validates");
        assert!(matches!(
            with(|f| f.title = " ".to_string()),
            Err(RegistryError::BlankField(_, _, "title"))
        ));
        assert!(matches!(
            with(|f| f.filing_office = String::new()),
            Err(RegistryError::BlankField(_, _, "filing_office"))
        ));
        assert!(matches!(
            with(|f| f.source_url = "ftp://example.org/x.pdf".to_string()),
            Err(RegistryError::InsecureSourceUrl(..))
        ));
        assert!(matches!(
            with(|f| f.sha256 = "abc".to_string()),
            Err(RegistryError::BadSha256(..))
        ));
        assert!(matches!(
            with(|f| f.filing_fee.as_mut().unwrap().currency = "usd".to_string()),
            Err(RegistryError::BadFeeCurrency(..))
        ));
        assert!(matches!(
            with(|f| f.filing_fee.as_mut().unwrap().amount = "1.2.3".to_string()),
            Err(RegistryError::BadFeeAmount(..))
        ));
        with(|f| f.filing_fee = None).expect("a surveyed form may omit a flat fee");
    }

    #[test]
    fn pin_and_amount_shapes() {
        assert!(is_sha256_pin(VALID_SHA256));
        assert!(!is_sha256_pin("DEADBEEF"));
        assert!(!is_sha256_pin(&VALID_SHA256.to_ascii_uppercase()));
        for amount in ["270.00", "0", "0.00"] {
            assert!(is_decimal_amount(amount), "{amount} is a decimal amount");
        }
        for amount in ["", ".50", "270.", "twenty", "-4"] {
            assert!(
                !is_decimal_amount(amount),
                "{amount} is not a decimal amount"
            );
        }
    }
}
