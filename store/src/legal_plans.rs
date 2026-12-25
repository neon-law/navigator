//! A Firm's Legal Plans and their effective-dated Plan Fee Schedules, stored
//! relationally in PostgreSQL.
//!
//! A Legal Plan is a panel program the Firm performs work for (ARAG,
//! LegalShield, …). The vocabulary is Firm data — two Firms on one deployment
//! each hold their own ARAG row with their own contact and service levels —
//! never shared reference data, the way [`stage_definition`](crate::case_stages)
//! is the Firm's own Case Stage vocabulary. Every plan row carries the
//! acceptance and turnaround service levels the reporting compares actuals
//! against.
//!
//! A Plan Fee Schedule row is what one plan pays for one covered benefit.
//! Like a [`ContingencyTerm`](crate::contingency_terms::ContingencyTerm), a
//! schedule is **dated and never edited**: a change is a new row with its own
//! `effective_on`, and the database rejects updates, deletes, and truncates,
//! so the table is its own history. Resolution takes the latest row effective
//! on or before the date asked — the attorney_rate rule. The database also
//! refuses a schedule row whose plan belongs to another Firm, the same
//! cross-Firm check a Contingency Term tier's trigger makes.
//!
//! Amounts are integer cents, never floats. `matter_type` is a closed
//! vocabulary shared with `project.plan_matter_type` and the assumption keys
//! the CEO digest reads. See `docs/glossary/legal-plan.md` and
//! `docs/glossary/plan-fee-schedule.md`.
use chrono::{DateTime, NaiveDate, Utc};
pub use model::plan_benefit::{PlanBenefitTerms, PlanCapShape};
use model::plan_filing::{FilingRule, PlanBillingConfiguration};
use serde::{Deserialize, Serialize};
use sqlx::{types::Json, PgConnection, Row};
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Debug, thiserror::Error)]
pub enum LegalPlanError {
    #[error("invalid Legal Plan: {0}")]
    Invalid(&'static str),
    #[error("the plan fee schedule names a Legal Plan of another Firm")]
    PlanNotInFirm,
    #[error("Legal Plan or fee schedule was not found")]
    NotFound,
    #[error("the Firm already has a Legal Plan of that name")]
    Exists,
    #[error("the filing rule already exists on that effective date with different terms")]
    FilingRuleConflict,
    #[error("the fee schedule row already exists on that effective date with different amounts")]
    FeeScheduleConflict,
    #[error("database operation failed")]
    Database(#[from] sqlx::Error),
}

/// The kind of matter a plan assignment is. A closed vocabulary shared by
/// `project.plan_matter_type`, `plan_fee_schedule.matter_type`, and the
/// assumption keys; a value outside it never enters the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanMatterType {
    DocumentReview,
    Letter,
    UncontestedDivorce,
    CourtAppearance,
    ContestedDivorce,
    Custody,
    Probate,
    PostDivorce,
    Adoption,
    Conservatorship,
    SchoolProceedings,
}

impl PlanMatterType {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DocumentReview => "document_review",
            Self::Letter => "letter",
            Self::UncontestedDivorce => "uncontested_divorce",
            Self::CourtAppearance => "court_appearance",
            Self::ContestedDivorce => "contested_divorce",
            Self::Custody => "custody",
            Self::Probate => "probate",
            Self::PostDivorce => "post_divorce",
            Self::Adoption => "adoption",
            Self::Conservatorship => "conservatorship",
            Self::SchoolProceedings => "school_proceedings",
        }
    }

    /// Parses the closed vocabulary's stored word. The inverse of [`Self::as_str`].
    ///
    /// # Errors
    /// [`LegalPlanError::Invalid`] for any word outside the vocabulary.
    pub fn parse(raw: &str) -> Result<Self, LegalPlanError> {
        match raw {
            "document_review" => Ok(Self::DocumentReview),
            "letter" => Ok(Self::Letter),
            "uncontested_divorce" => Ok(Self::UncontestedDivorce),
            "court_appearance" => Ok(Self::CourtAppearance),
            "contested_divorce" => Ok(Self::ContestedDivorce),
            "custody" => Ok(Self::Custody),
            "probate" => Ok(Self::Probate),
            "post_divorce" => Ok(Self::PostDivorce),
            "adoption" => Ok(Self::Adoption),
            "conservatorship" => Ok(Self::Conservatorship),
            "school_proceedings" => Ok(Self::SchoolProceedings),
            _ => Err(LegalPlanError::Invalid("matter_type")),
        }
    }
}

/// One Legal Plan the Firm works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegalPlan {
    pub id: Uuid,
    pub firm_id: Uuid,
    pub name: String,
    pub contact: Option<String>,
    pub portal: Option<String>,
    /// Carrier-specific elapsed hours from receipt. The default is one business day.
    pub acceptance_sla_hours: Option<i32>,
    /// Optional agreed completion term in days from acceptance.
    pub turnaround_sla_days: Option<i32>,
    /// What the plan asks the Firm to report and how often.
    pub reporting_requirements: Option<String>,
    pub inserted_at: DateTime<Utc>,
    /// Where and how the plan takes its claims, when the Firm has said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_filing: Option<ClaimFiling>,
    /// The plan's logo: an object the public assets route serves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logo_object_key: Option<String>,
}

/// The email addresses written anywhere in `text`, lowercased.
fn addresses(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split(|c: char| c.is_whitespace() || ",;:<>()\"".contains(c))
        .filter(|word| {
            word.split_once('@')
                .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
        })
        .map(|word| word.trim_end_matches('.').to_ascii_lowercase())
}

/// Mail domains anyone can hold an address on. A plan reachable at one is
/// matched by its exact address only.
const PUBLIC_MAIL_DOMAINS: [&str; 7] = [
    "gmail.com",
    "googlemail.com",
    "outlook.com",
    "hotmail.com",
    "yahoo.com",
    "icloud.com",
    "aol.com",
];

impl LegalPlan {
    /// The addresses the Firm has recorded for this plan, contact first.
    fn recorded_addresses(&self) -> impl Iterator<Item = String> + '_ {
        let filing = self.claim_filing.as_ref();
        self.contact
            .as_deref()
            .into_iter()
            .chain(filing.map(|filing| filing.file_with.as_str()))
            .chain(filing.and_then(|filing| filing.invoice_to.as_deref()))
            .flat_map(addresses)
    }

    /// Where the Firm writes to the plan: its first recorded address.
    #[must_use]
    pub fn email(&self) -> Option<String> {
        self.recorded_addresses().next()
    }

    /// Whether `counterparty`, a stored email header value, is the plan: one
    /// of its recorded addresses, or another address on the same domain.
    #[must_use]
    pub fn wrote(&self, counterparty: &str) -> bool {
        let known: Vec<String> = self.recorded_addresses().collect();
        addresses(counterparty).any(|address| {
            let domain = address.rsplit('@').next().unwrap_or_default();
            known.iter().any(|plan| {
                let plan_domain = plan.rsplit('@').next().unwrap_or_default();
                *plan == address
                    || !PUBLIC_MAIL_DOMAINS.contains(&plan_domain)
                        && (domain == plan_domain
                            || domain
                                .strip_suffix(plan_domain)
                                .is_some_and(|host| host.ends_with('.')))
            })
        })
    }
}

/// Proof a plan asks to accompany a claim.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimProof {
    /// The signed engagement letter.
    EngagementLetter,
    /// The latest document filed with the court.
    FiledDocument,
}

/// Where and how a Legal Plan takes its claims: Firm data the claim packet
/// reads, never a hard-coded plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClaimFiling {
    /// The claims email address or portal URL.
    pub file_with: String,
    /// The claim email's subject. `{case_number}` is replaced by the Plan
    /// Case Number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// A separate address the itemized invoice goes to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invoice_to: Option<String>,
    /// The plan's name for its claim form.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_title: Option<String>,
    /// The proof the plan asks for, in packet order.
    #[serde(default)]
    pub proof: Vec<ClaimProof>,
}

impl ClaimFiling {
    fn validate(&self) -> Result<(), LegalPlanError> {
        let text = |value: &str, limit: usize| {
            !value.trim().is_empty() && value.len() <= limit && !value.chars().any(char::is_control)
        };
        if !text(&self.file_with, 320) {
            return Err(LegalPlanError::Invalid("file_with"));
        }
        for (field, value) in [
            ("subject", &self.subject),
            ("invoice_to", &self.invoice_to),
            ("form_title", &self.form_title),
        ] {
            if value.as_deref().is_some_and(|value| !text(value, 320)) {
                return Err(LegalPlanError::Invalid(field));
            }
        }
        let mut proof = self.proof.clone();
        proof.dedup();
        if proof.len() != self.proof.len() {
            return Err(LegalPlanError::Invalid("proof"));
        }
        Ok(())
    }

    /// The claim email's subject for one Plan Case Number.
    #[must_use]
    pub fn subject_for(&self, case_number: &str) -> Option<String> {
        self.subject
            .as_ref()
            .map(|subject| subject.replace("{case_number}", case_number))
    }
}

/// Record where and how a plan takes its claims.
///
/// # Errors
/// [`LegalPlanError::Invalid`] for an empty destination or a repeated proof;
/// [`LegalPlanError::NotFound`] for a plan of another Firm.
pub async fn set_claim_filing(
    pg: &PostgresDb,
    firm_id: Uuid,
    plan_id: Uuid,
    filing: &ClaimFiling,
) -> Result<LegalPlan, LegalPlanError> {
    filing.validate()?;
    let updated = sqlx::query("UPDATE legal_plan SET claim_filing=$3 WHERE firm_id=$1 AND id=$2")
        .bind(firm_id)
        .bind(plan_id)
        .bind(sqlx::types::Json(filing))
        .execute(&pg.0)
        .await?;
    if updated.rows_affected() == 0 {
        return Err(LegalPlanError::NotFound);
    }
    find(pg, firm_id, plan_id)
        .await?
        .ok_or(LegalPlanError::NotFound)
}

/// Whether `key` names an image the public assets bucket serves for a Brand
/// or plan mark.
fn logo_key_is_valid(key: &str) -> bool {
    let image = std::path::Path::new(key)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|extension| matches!(extension, "svg" | "png" | "webp" | "jpg" | "jpeg"));
    image
        && key.len() <= 200
        && key.starts_with("brand/")
        && key.split('/').all(|segment| {
            !segment.is_empty()
                && !segment.starts_with('.')
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        })
}

/// The one address the Firm writes from on a matter a plan pays for.
///
/// # Errors
/// [`LegalPlanError::Database`] on a database failure.
pub async fn contact_email(
    pg: &PostgresDb,
    firm_id: Uuid,
) -> Result<Option<String>, LegalPlanError> {
    Ok(
        sqlx::query_scalar("SELECT plan_contact_email FROM firm WHERE id=$1")
            .bind(firm_id)
            .fetch_optional(&pg.0)
            .await?
            .flatten(),
    )
}

/// Set a plan's logo to an uploaded public asset, or clear it with `None`.
///
/// # Errors
/// [`LegalPlanError::Invalid`] for a key that is not a `brand/` image;
/// [`LegalPlanError::NotFound`] for a plan of another Firm.
pub async fn set_logo(
    pg: &PostgresDb,
    firm_id: Uuid,
    plan_id: Uuid,
    logo_object_key: Option<&str>,
) -> Result<LegalPlan, LegalPlanError> {
    if logo_object_key.is_some_and(|key| !logo_key_is_valid(key)) {
        return Err(LegalPlanError::Invalid("logo_object_key"));
    }
    sqlx::query("UPDATE legal_plan SET logo_object_key=$3 WHERE firm_id=$1 AND id=$2")
        .bind(firm_id)
        .bind(plan_id)
        .bind(logo_object_key)
        .execute(&pg.0)
        .await?;
    find(pg, firm_id, plan_id)
        .await?
        .ok_or(LegalPlanError::NotFound)
}

/// The inputs to [`create`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewLegalPlan {
    pub name: String,
    #[serde(default)]
    pub contact: Option<String>,
    #[serde(default)]
    pub portal: Option<String>,
    pub acceptance_sla_hours: Option<i32>,
    pub turnaround_sla_days: Option<i32>,
    #[serde(default)]
    pub reporting_requirements: Option<String>,
}

impl NewLegalPlan {
    fn validate(&self) -> Result<(), LegalPlanError> {
        if self.name.trim().is_empty() || self.name.len() > 200 {
            return Err(LegalPlanError::Invalid("name"));
        }
        if self.acceptance_sla_hours.is_some_and(|value| value <= 0) {
            return Err(LegalPlanError::Invalid("acceptance_sla_hours"));
        }
        if self.turnaround_sla_days.is_some_and(|value| value <= 0) {
            return Err(LegalPlanError::Invalid("turnaround_sla_days"));
        }
        Ok(())
    }
}

/// Create a Legal Plan in the Firm's vocabulary. A plan name is unique per
/// Firm; another Firm may hold its own row for the same program.
///
/// # Errors
///
/// [`LegalPlanError`] for invalid input or a database failure.
pub async fn create(
    pg: &PostgresDb,
    firm_id: Uuid,
    input: &NewLegalPlan,
) -> Result<LegalPlan, LegalPlanError> {
    input.validate()?;
    let mut tx = pg.pool().begin().await?;
    lock_plan_configuration(&mut tx, firm_id).await?;
    if configured_plan_id(&mut tx, firm_id, &input.name)
        .await?
        .is_some()
    {
        return Err(LegalPlanError::Exists);
    }
    let id = insert_plan(&mut tx, firm_id, input).await?;
    tx.commit().await?;
    find(pg, firm_id, id).await?.ok_or(LegalPlanError::NotFound)
}

async fn insert_plan(
    connection: &mut PgConnection,
    firm_id: Uuid,
    input: &NewLegalPlan,
) -> Result<Uuid, LegalPlanError> {
    sqlx::query_scalar(
        "INSERT INTO legal_plan \
         (firm_id,name,contact,portal,acceptance_sla_hours,turnaround_sla_days,reporting_requirements) \
         VALUES ($1,$2,$3,$4,$5,$6,$7) RETURNING id",
    )
    .bind(firm_id)
    .bind(input.name.trim())
    .bind(input.contact.as_deref().map(str::trim))
    .bind(input.portal.as_deref().map(str::trim))
    .bind(input.acceptance_sla_hours)
    .bind(input.turnaround_sla_days)
    .bind(input.reporting_requirements.as_deref().map(str::trim))
    .fetch_one(connection)
    .await
    .map_err(|error| {
        if error
            .as_database_error()
            .is_some_and(sqlx::error::DatabaseError::is_unique_violation)
        {
            LegalPlanError::Exists
        } else {
            error.into()
        }
    })
}

// Plan names are read case-insensitively. Lock both configuration and plan creation
// because the unique constraint on the original spelling does not serialize those names.
async fn lock_plan_configuration(
    connection: &mut PgConnection,
    firm_id: Uuid,
) -> Result<(), sqlx::Error> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('legal-plan-configuration/' || $1::uuid::text, 0))")
        .bind(firm_id)
        .execute(connection)
        .await?;
    Ok(())
}

async fn configured_plan_id(
    connection: &mut PgConnection,
    firm_id: Uuid,
    name: &str,
) -> Result<Option<Uuid>, LegalPlanError> {
    let ids = sqlx::query_scalar(
        "SELECT id FROM legal_plan WHERE firm_id=$1 AND lower(name)=lower($2) LIMIT 2",
    )
    .bind(firm_id)
    .bind(name.trim())
    .fetch_all(connection)
    .await?;
    match ids.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        _ => Err(LegalPlanError::Exists),
    }
}

/// Apply explicit Firm plan metadata and dated filing rules as one unit.
///
/// # Errors
/// Refuses invalid configuration, changed terms for a previously recorded rule,
/// ambiguous plan names, or a database failure.
pub async fn configure(
    pg: &PostgresDb,
    firm_id: Uuid,
    input: &PlanBillingConfiguration,
    dry_run: bool,
) -> Result<(), LegalPlanError> {
    input.validate().map_err(LegalPlanError::Invalid)?;
    let metadata = NewLegalPlan {
        name: input.name.clone(),
        contact: input.contact.clone(),
        portal: input.portal.clone(),
        acceptance_sla_hours: input.acceptance_sla_hours,
        turnaround_sla_days: input.turnaround_sla_days,
        reporting_requirements: input.reporting_requirements.clone(),
    };
    let mut tx = pg.pool().begin().await?;
    lock_plan_configuration(&mut tx, firm_id).await?;
    let plan = match configured_plan_id(&mut tx, firm_id, &metadata.name).await? {
        Some(id) => {
            update_plan_metadata(&mut tx, id, &metadata).await?;
            id
        }
        None => insert_plan(&mut tx, firm_id, &metadata).await?,
    };
    for rule in &input.filing_rules {
        record_filing_rule(&mut tx, plan, rule).await?;
    }
    for row in &input.fee_schedule {
        let row = NewPlanFeeSchedule {
            firm_id,
            legal_plan_id: plan,
            matter_type: PlanMatterType::parse(&row.matter_type)
                .map_err(|_| LegalPlanError::Invalid("matter_type"))?,
            state: row.state.clone(),
            covered_benefit: row.covered_benefit.clone(),
            plan_fee_cents: row.plan_fee_cents,
            supplemental_hourly_cents: row.supplemental_hourly_cents,
            supplemental_flat_cents: row.supplemental_flat_cents,
            effective_on: row.effective_on,
        };
        record_fee_schedule(&mut tx, &row).await?;
    }
    if dry_run {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    Ok(())
}

/// Add one imported fee row. An identical row on the same date is a retry;
/// different amounts on that date need a new `effective_on`.
async fn record_fee_schedule(
    connection: &mut PgConnection,
    row: &NewPlanFeeSchedule,
) -> Result<(), LegalPlanError> {
    row.validate()?;
    let existing: Option<(i32, Option<i32>, Option<i32>)> = sqlx::query_as(
        "SELECT plan_fee_cents,supplemental_hourly_cents,supplemental_flat_cents \
         FROM plan_fee_schedule WHERE legal_plan_id=$1 AND matter_type=$2 AND state=$3 \
         AND covered_benefit=$4 AND effective_on=$5 LIMIT 1",
    )
    .bind(row.legal_plan_id)
    .bind(row.matter_type.as_str())
    .bind(&row.state)
    .bind(row.covered_benefit.trim())
    .bind(row.effective_on)
    .fetch_optional(&mut *connection)
    .await?;
    match existing {
        Some(amounts)
            if amounts
                == (
                    row.plan_fee_cents,
                    row.supplemental_hourly_cents,
                    row.supplemental_flat_cents,
                ) =>
        {
            Ok(())
        }
        Some(_) => Err(LegalPlanError::FeeScheduleConflict),
        None => {
            insert_fee_schedule(connection, row).await?;
            Ok(())
        }
    }
}

async fn update_plan_metadata(
    connection: &mut PgConnection,
    plan: Uuid,
    metadata: &NewLegalPlan,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "UPDATE legal_plan SET contact=COALESCE($2,contact), portal=COALESCE($3,portal), \
         acceptance_sla_hours=COALESCE($4,acceptance_sla_hours), \
         turnaround_sla_days=COALESCE($5,turnaround_sla_days), \
         reporting_requirements=COALESCE($6,reporting_requirements) WHERE id=$1",
    )
    .bind(plan)
    .bind(metadata.contact.as_deref().map(str::trim))
    .bind(metadata.portal.as_deref().map(str::trim))
    .bind(metadata.acceptance_sla_hours)
    .bind(metadata.turnaround_sla_days)
    .bind(metadata.reporting_requirements.as_deref().map(str::trim))
    .execute(connection)
    .await?;
    Ok(())
}

async fn record_filing_rule(
    connection: &mut PgConnection,
    plan: Uuid,
    rule: &FilingRule,
) -> Result<(), LegalPlanError> {
    let inserted = sqlx::query(
        "INSERT INTO legal_plan_filing_rule \
         (legal_plan_id,benefit_code,effective_on,trigger,filing_window_days,filing_destination,filer) \
         VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
    )
    .bind(plan)
    .bind(&rule.benefit_code)
    .bind(rule.effective_on)
    .bind(rule.trigger.as_str())
    .bind(rule.filing_window_days.map(i64::from))
    .bind(&rule.filing_destination)
    .bind(&rule.filer)
    .execute(&mut *connection)
    .await?;
    if inserted.rows_affected() == 0
        && filing_rule(connection, plan, &rule.benefit_code, rule.effective_on)
            .await?
            .as_ref()
            != Some(rule)
    {
        return Err(LegalPlanError::FilingRuleConflict);
    }
    Ok(())
}

/// Resolve the rule effective on the service date for a plan already scoped by its caller.
pub(crate) async fn filing_rule(
    connection: &mut PgConnection,
    plan: Uuid,
    benefit: &str,
    performed_on: NaiveDate,
) -> Result<Option<FilingRule>, sqlx::Error> {
    Ok(sqlx::query_scalar::<_, Json<FilingRule>>(
        "SELECT to_jsonb(r) - 'legal_plan_id' FROM legal_plan_filing_rule r \
         WHERE legal_plan_id=$1 AND benefit_code=$2 AND effective_on <= $3 \
         ORDER BY effective_on DESC LIMIT 1",
    )
    .bind(plan)
    .bind(benefit)
    .bind(performed_on)
    .fetch_optional(connection)
    .await?
    .map(|value| value.0))
}

/// The Firm's plans, name order.
///
/// # Errors
///
/// [`LegalPlanError::Database`] on a database failure.
pub async fn list(pg: &PostgresDb, firm_id: Uuid) -> Result<Vec<LegalPlan>, LegalPlanError> {
    sqlx::query(
        "SELECT id,firm_id,name,contact,portal,acceptance_sla_hours,turnaround_sla_days, \
         reporting_requirements,inserted_at,claim_filing,logo_object_key FROM legal_plan WHERE firm_id=$1 ORDER BY name, id",
    )
    .bind(firm_id)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(plan_from_row)
    .collect()
}

/// One plan, readable only inside the Firm that holds it.
///
/// # Errors
///
/// [`LegalPlanError::NotFound`] for a plan of another Firm, or a database
/// failure.
pub async fn find(
    pg: &PostgresDb,
    firm_id: Uuid,
    plan_id: Uuid,
) -> Result<Option<LegalPlan>, LegalPlanError> {
    sqlx::query(
        "SELECT id,firm_id,name,contact,portal,acceptance_sla_hours,turnaround_sla_days, \
         reporting_requirements,inserted_at,claim_filing,logo_object_key FROM legal_plan WHERE firm_id=$1 AND id=$2",
    )
    .bind(firm_id)
    .bind(plan_id)
    .fetch_optional(&pg.0)
    .await?
    .map(|row| plan_from_row(&row))
    .transpose()
}

/// One of the Firm's plans by name, ignoring case — how a person names a
/// plan (`arag`, `LegalEASE`) when linking a Project to it.
///
/// # Errors
///
/// [`LegalPlanError::Database`] on a database failure.
pub async fn find_by_name(
    pg: &PostgresDb,
    firm_id: Uuid,
    name: &str,
) -> Result<Option<LegalPlan>, LegalPlanError> {
    let exact = sqlx::query(
        "SELECT id,firm_id,name,contact,portal,acceptance_sla_hours,turnaround_sla_days, \
         reporting_requirements,inserted_at,claim_filing,logo_object_key FROM legal_plan \
         WHERE firm_id=$1 AND lower(name)=lower($2)",
    )
    .bind(firm_id)
    .bind(name.trim())
    .fetch_optional(&pg.0)
    .await?
    .map(|row| plan_from_row(&row))
    .transpose()?;
    if exact.is_some()
        || !matches!(
            name.trim().to_ascii_lowercase().as_str(),
            "legalease" | "legal ease"
        )
    {
        return Ok(exact);
    }
    let plans = list(pg, firm_id).await?;
    let provider = crate::plan_assignment::PlanProvider::LegalEase.as_str();
    Ok(crate::plan_intake::plan_for_provider(&plans, provider).cloned())
}

/// Read the verified benefit linked to this Firm's Project.
///
/// # Errors
/// Returns a database error if PostgreSQL cannot read the verified benefit.
pub async fn project_benefit_terms(
    pg: &PostgresDb,
    firm_id: Uuid,
    project_id: Uuid,
) -> Result<Option<PlanBenefitTerms>, LegalPlanError> {
    let mut connection = pg.pool().acquire().await?;
    project_benefit_terms_on(&mut connection, firm_id, project_id).await
}

pub(crate) async fn project_benefit_terms_on(
    connection: &mut sqlx::PgConnection,
    firm_id: Uuid,
    project_id: Uuid,
) -> Result<Option<PlanBenefitTerms>, LegalPlanError> {
    let row = sqlx::query(
        "SELECT plan_cap_shape,plan_cap_cents,plan_cap_minutes,plan_contested_cap_cents, \
         plan_rate_cents_per_hour,plan_paralegal_rate_cents_per_hour, \
         plan_member_rate_cents_per_hour FROM project \
         WHERE firm_id=$1 AND id=$2 AND plan_cap_shape IS NOT NULL",
    )
    .bind(firm_id)
    .bind(project_id)
    .fetch_optional(connection)
    .await?;
    row.map(|row| {
        let shape: &str = row.try_get("plan_cap_shape")?;
        let cap_shape = shape.parse().map_err(LegalPlanError::Invalid)?;
        Ok(PlanBenefitTerms {
            cap_shape,
            cap_cents: row.try_get("plan_cap_cents")?,
            cap_minutes: row.try_get("plan_cap_minutes")?,
            contested_cap_cents: row.try_get("plan_contested_cap_cents")?,
            plan_rate_cents_per_hour: row.try_get("plan_rate_cents_per_hour")?,
            paralegal_rate_cents_per_hour: row.try_get("plan_paralegal_rate_cents_per_hour")?,
            member_rate_cents_per_hour: row.try_get("plan_member_rate_cents_per_hour")?,
        })
    })
    .transpose()
}

/// The carrier's maximum for a verified hourly benefit with a recorded plan rate.
#[must_use]
pub fn verified_hourly_ceiling(terms: &PlanBenefitTerms) -> Option<i64> {
    if terms.cap_shape != PlanCapShape::HourlyCap {
        return None;
    }
    let minutes = terms.cap_minutes?;
    let rate = terms.plan_rate_cents_per_hour?;
    Some(crate::time_entries::entry_amount_cents(minutes, rate))
}

/// Which Firm holds one plan, by id alone. The check the Project plan
/// columns make when they name a plan: the column must point into the
/// Project's own Firm ([`super::projects`]`::set_plan_columns`), and this
/// lookup only answers "does the plan exist, and whose is it" — Firm-scoped
/// reads stay with [`find`].
///
/// # Errors
///
/// [`LegalPlanError::Database`] on a database failure.
pub async fn firm_of(pg: &PostgresDb, plan_id: Uuid) -> Result<Option<Uuid>, LegalPlanError> {
    Ok(
        sqlx::query_scalar("SELECT firm_id FROM legal_plan WHERE id=$1")
            .bind(plan_id)
            .fetch_optional(&pg.0)
            .await?,
    )
}

fn plan_from_row(row: &sqlx::postgres::PgRow) -> Result<LegalPlan, LegalPlanError> {
    Ok(LegalPlan {
        id: row.try_get("id")?,
        firm_id: row.try_get("firm_id")?,
        name: row.try_get("name")?,
        contact: row.try_get("contact")?,
        portal: row.try_get("portal")?,
        acceptance_sla_hours: row.try_get("acceptance_sla_hours")?,
        turnaround_sla_days: row.try_get("turnaround_sla_days")?,
        reporting_requirements: row.try_get("reporting_requirements")?,
        inserted_at: row.try_get("inserted_at")?,
        claim_filing: row
            .try_get::<Option<sqlx::types::Json<ClaimFiling>>, _>("claim_filing")?
            .map(|filing| filing.0),
        logo_object_key: row.try_get("logo_object_key")?,
    })
}

/// One effective-dated Plan Fee Schedule row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanFeeSchedule {
    pub id: Uuid,
    pub firm_id: Uuid,
    pub legal_plan_id: Uuid,
    pub matter_type: PlanMatterType,
    /// A seeded jurisdiction code ('ny', 'nv', 'ca', 'wa'), the shape
    /// `onboarding_jurisdiction` stores.
    pub state: String,
    pub covered_benefit: String,
    /// What the plan pays for the covered benefit, in integer cents.
    pub plan_fee_cents: i32,
    /// The hourly amount billed beyond the benefit, in integer cents.
    pub supplemental_hourly_cents: Option<i32>,
    /// A flat amount billed beyond the benefit, in integer cents.
    pub supplemental_flat_cents: Option<i32>,
    pub effective_on: NaiveDate,
    pub inserted_at: DateTime<Utc>,
}

/// The inputs to [`add_fee_schedule`].
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewPlanFeeSchedule {
    pub firm_id: Uuid,
    pub legal_plan_id: Uuid,
    pub matter_type: PlanMatterType,
    pub state: String,
    pub covered_benefit: String,
    pub plan_fee_cents: i32,
    #[serde(default)]
    pub supplemental_hourly_cents: Option<i32>,
    #[serde(default)]
    pub supplemental_flat_cents: Option<i32>,
    pub effective_on: NaiveDate,
}

impl NewPlanFeeSchedule {
    fn validate(&self) -> Result<(), LegalPlanError> {
        if !valid_state_code(&self.state) {
            return Err(LegalPlanError::Invalid("state"));
        }
        if self.covered_benefit.trim().is_empty() || self.covered_benefit.len() > 500 {
            return Err(LegalPlanError::Invalid("covered_benefit"));
        }
        if self.plan_fee_cents < 0 {
            return Err(LegalPlanError::Invalid("plan_fee_cents"));
        }
        if self
            .supplemental_hourly_cents
            .is_some_and(|cents| cents < 0)
        {
            return Err(LegalPlanError::Invalid("supplemental_hourly_cents"));
        }
        if self.supplemental_flat_cents.is_some_and(|cents| cents < 0) {
            return Err(LegalPlanError::Invalid("supplemental_flat_cents"));
        }
        Ok(())
    }
}

/// A jurisdiction code is lowercase ASCII letters — 'ny', not 'NY'.
#[must_use]
pub fn valid_state_code(state: &str) -> bool {
    (2..=16).contains(&state.len()) && state.bytes().all(|byte| byte.is_ascii_lowercase())
}

/// Record a new effective-dated fee for one covered benefit. Never replaces a
/// row: a change is a new `effective_on`, and the database rejects edits and
/// removals. The schedule row and its plan must belong to the same Firm —
/// checked here and enforced again by the database for any writer that skips
/// this accessor.
///
/// # Errors
///
/// [`LegalPlanError`] for invalid input, a plan of another Firm, or a
/// database failure.
pub async fn add_fee_schedule(
    pg: &PostgresDb,
    input: &NewPlanFeeSchedule,
) -> Result<PlanFeeSchedule, LegalPlanError> {
    input.validate()?;
    let in_firm: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM legal_plan WHERE id=$1 AND firm_id=$2)")
            .bind(input.legal_plan_id)
            .bind(input.firm_id)
            .fetch_one(&pg.0)
            .await?;
    if !in_firm {
        return Err(LegalPlanError::PlanNotInFirm);
    }
    let mut connection = pg.pool().acquire().await?;
    let id = insert_fee_schedule(&mut connection, input).await?;
    fee_schedule(pg, input.firm_id, id)
        .await?
        .ok_or(LegalPlanError::NotFound)
}

async fn insert_fee_schedule(
    connection: &mut PgConnection,
    input: &NewPlanFeeSchedule,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        "INSERT INTO plan_fee_schedule \
         (firm_id,legal_plan_id,matter_type,state,covered_benefit,plan_fee_cents, \
          supplemental_hourly_cents,supplemental_flat_cents,effective_on) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) RETURNING id",
    )
    .bind(input.firm_id)
    .bind(input.legal_plan_id)
    .bind(input.matter_type.as_str())
    .bind(&input.state)
    .bind(input.covered_benefit.trim())
    .bind(input.plan_fee_cents)
    .bind(input.supplemental_hourly_cents)
    .bind(input.supplemental_flat_cents)
    .bind(input.effective_on)
    .fetch_one(connection)
    .await
}

/// Every fee the plan charges on `on`: the latest row effective on or before
/// that date for each matter type, state, and covered benefit. Reads stay
/// inside the Firm's own rows.
///
/// # Errors
///
/// [`LegalPlanError::Database`] on a database failure.
pub async fn current_fees(
    pg: &PostgresDb,
    firm_id: Uuid,
    legal_plan_id: Uuid,
    on: NaiveDate,
) -> Result<Vec<PlanFeeSchedule>, LegalPlanError> {
    sqlx::query(
        "SELECT DISTINCT ON (matter_type,state,covered_benefit) \
         id,firm_id,legal_plan_id,matter_type,state,covered_benefit,plan_fee_cents, \
         supplemental_hourly_cents,supplemental_flat_cents,effective_on,inserted_at \
         FROM plan_fee_schedule WHERE firm_id=$1 AND legal_plan_id=$2 AND effective_on<=$3 \
         ORDER BY matter_type,state,covered_benefit,effective_on DESC,inserted_at DESC,id DESC",
    )
    .bind(firm_id)
    .bind(legal_plan_id)
    .bind(on)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(schedule_from_row)
    .collect()
}

/// The plan's fee history for one matter type and state, oldest effective
/// date first.
///
/// # Errors
///
/// [`LegalPlanError::Database`] on a database failure.
pub async fn fee_history(
    pg: &PostgresDb,
    firm_id: Uuid,
    legal_plan_id: Uuid,
    matter_type: PlanMatterType,
    state: &str,
) -> Result<Vec<PlanFeeSchedule>, LegalPlanError> {
    if !valid_state_code(state) {
        return Err(LegalPlanError::Invalid("state"));
    }
    sqlx::query(
        "SELECT id,firm_id,legal_plan_id,matter_type,state,covered_benefit,plan_fee_cents, \
         supplemental_hourly_cents,supplemental_flat_cents,effective_on,inserted_at \
         FROM plan_fee_schedule WHERE firm_id=$1 AND legal_plan_id=$2 AND matter_type=$3 \
         AND state=$4 ORDER BY effective_on, inserted_at, id",
    )
    .bind(firm_id)
    .bind(legal_plan_id)
    .bind(matter_type.as_str())
    .bind(state)
    .fetch_all(&pg.0)
    .await?
    .iter()
    .map(schedule_from_row)
    .collect()
}

/// The fee that governs one covered benefit on `on`: the latest row
/// effective on or before that date, or `None` when the plan prices no such
/// benefit yet. Reads stay inside the Firm's own rows.
///
/// # Errors
///
/// [`LegalPlanError`] for an invalid state code or a database failure.
pub async fn resolve_fee(
    pg: &PostgresDb,
    firm_id: Uuid,
    legal_plan_id: Uuid,
    matter_type: PlanMatterType,
    state: &str,
    on: NaiveDate,
) -> Result<Option<PlanFeeSchedule>, LegalPlanError> {
    if !valid_state_code(state) {
        return Err(LegalPlanError::Invalid("state"));
    }
    sqlx::query(
        "SELECT id,firm_id,legal_plan_id,matter_type,state,covered_benefit,plan_fee_cents, \
         supplemental_hourly_cents,supplemental_flat_cents,effective_on,inserted_at \
         FROM plan_fee_schedule WHERE firm_id=$1 AND legal_plan_id=$2 AND matter_type=$3 \
         AND state=$4 AND effective_on<=$5 \
         ORDER BY effective_on DESC, inserted_at DESC, id DESC LIMIT 1",
    )
    .bind(firm_id)
    .bind(legal_plan_id)
    .bind(matter_type.as_str())
    .bind(state)
    .bind(on)
    .fetch_optional(&pg.0)
    .await?
    .map(|row| schedule_from_row(&row))
    .transpose()
}

async fn fee_schedule(
    pg: &PostgresDb,
    firm_id: Uuid,
    schedule_id: Uuid,
) -> Result<Option<PlanFeeSchedule>, LegalPlanError> {
    sqlx::query(
        "SELECT id,firm_id,legal_plan_id,matter_type,state,covered_benefit,plan_fee_cents, \
         supplemental_hourly_cents,supplemental_flat_cents,effective_on,inserted_at \
         FROM plan_fee_schedule WHERE firm_id=$1 AND id=$2",
    )
    .bind(firm_id)
    .bind(schedule_id)
    .fetch_optional(&pg.0)
    .await?
    .map(|row| schedule_from_row(&row))
    .transpose()
}

fn schedule_from_row(row: &sqlx::postgres::PgRow) -> Result<PlanFeeSchedule, LegalPlanError> {
    Ok(PlanFeeSchedule {
        id: row.try_get("id")?,
        firm_id: row.try_get("firm_id")?,
        legal_plan_id: row.try_get("legal_plan_id")?,
        matter_type: PlanMatterType::parse(&row.try_get::<String, _>("matter_type")?)?,
        state: row.try_get("state")?,
        covered_benefit: row.try_get("covered_benefit")?,
        plan_fee_cents: row.try_get("plan_fee_cents")?,
        supplemental_hourly_cents: row.try_get("supplemental_hourly_cents")?,
        supplemental_flat_cents: row.try_get("supplemental_flat_cents")?,
        effective_on: row.try_get("effective_on")?,
        inserted_at: row.try_get("inserted_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::{LegalPlanError, NewLegalPlan, NewPlanFeeSchedule, PlanMatterType};

    /// The field a refused plan, schedule or filing names.
    fn refused_field(result: Result<(), LegalPlanError>) -> String {
        let error = result.unwrap_err().to_string();
        let field = error.strip_prefix("invalid Legal Plan: ");
        field.expect("a field is named").to_owned()
    }

    #[test]
    fn claim_filing_requires_a_destination_clean_text_and_distinct_proof() {
        use super::{ClaimFiling, ClaimProof};
        let filing = ClaimFiling {
            file_with: "claims@plan.example".into(),
            subject: Some("Claim {case_number} for review".into()),
            invoice_to: Some("invoices@plan.example".into()),
            form_title: Some("Attorney Claim Form".into()),
            proof: vec![ClaimProof::EngagementLetter, ClaimProof::FiledDocument],
        };
        assert!(filing.validate().is_ok());
        assert_eq!(
            filing.subject_for("CASE-7").as_deref(),
            Some("Claim CASE-7 for review")
        );
        let refused = |change: fn(&mut ClaimFiling)| {
            let mut changed = filing.clone();
            change(&mut changed);
            refused_field(changed.validate())
        };
        assert_eq!(refused(|f| f.file_with = "  ".into()), "file_with");
        assert_eq!(refused(|f| f.file_with = "x".repeat(321)), "file_with");
        assert_eq!(
            refused(|f| f.subject = Some("line\nbreak".into())),
            "subject"
        );
        assert_eq!(
            refused(|f| f.invoice_to = Some(String::new())),
            "invoice_to"
        );
        assert_eq!(
            refused(|f| f.form_title = Some("x".repeat(321))),
            "form_title"
        );
        assert_eq!(
            refused(|f| f.proof = vec![ClaimProof::FiledDocument, ClaimProof::FiledDocument]),
            "proof"
        );
        let bare = ClaimFiling {
            subject: None,
            ..filing
        };
        assert_eq!(bare.subject_for("CASE-7"), None);
    }

    #[test]
    fn a_plan_is_known_by_its_recorded_addresses_and_their_domains() {
        let shared = |name: &str| format!("{name}@{}", super::PUBLIC_MAIL_DOMAINS[0]);
        let desk = shared("example.plan");
        let plan = super::LegalPlan {
            id: uuid::Uuid::nil(),
            firm_id: uuid::Uuid::nil(),
            name: "Example Plan".into(),
            contact: Some(format!("Support@Plan.example; desk: {desk}, 555-0100")),
            portal: None,
            acceptance_sla_hours: None,
            turnaround_sla_days: None,
            reporting_requirements: None,
            inserted_at: chrono::Utc::now(),
            claim_filing: Some(super::ClaimFiling {
                file_with: "https://claims.plan.example".into(),
                subject: None,
                invoice_to: Some("invoices@billing.example".into()),
                form_title: None,
                proof: Vec::new(),
            }),
            logo_object_key: None,
        };
        assert_eq!(plan.email().as_deref(), Some("support@plan.example"));
        for plan_mail in [
            "Plan Desk <service@plan.example>",
            "news@mail.plan.example",
            "anyone@billing.example",
            desk.as_str(),
        ] {
            assert!(plan.wrote(plan_mail), "{plan_mail}");
        }
        for other in [
            shared("member").as_str(),
            "x@notplan.example",
            "Example Plan",
            "@plan.example",
        ] {
            assert!(!plan.wrote(other), "{other}");
        }
    }

    #[test]
    fn a_plan_logo_is_an_image_in_the_brand_lane() {
        for key in ["brand/plans/example.svg", "brand/example-plan_2.png"] {
            assert!(super::logo_key_is_valid(key), "{key}");
        }
        for key in [
            "img/example.svg",
            "brand/example.html",
            "brand/../example.svg",
            "brand//example.svg",
            "brand/exam ple.svg",
            "brand/example",
        ] {
            assert!(!super::logo_key_is_valid(key), "{key}");
        }
    }

    #[test]
    fn only_a_rated_hourly_cap_has_a_verified_ceiling() {
        use super::verified_hourly_ceiling;
        use model::plan_benefit::{PlanBenefitTerms, PlanCapShape};
        let hourly = PlanBenefitTerms {
            cap_shape: PlanCapShape::HourlyCap,
            cap_cents: None,
            cap_minutes: Some(90),
            contested_cap_cents: None,
            plan_rate_cents_per_hour: Some(10_000),
            paralegal_rate_cents_per_hour: None,
            member_rate_cents_per_hour: None,
        };
        assert_eq!(verified_hourly_ceiling(&hourly), Some(15_000));
        for terms in [
            PlanBenefitTerms {
                cap_minutes: None,
                ..hourly.clone()
            },
            PlanBenefitTerms {
                plan_rate_cents_per_hour: None,
                ..hourly.clone()
            },
            PlanBenefitTerms {
                cap_shape: PlanCapShape::DollarCap,
                ..hourly.clone()
            },
        ] {
            assert_eq!(verified_hourly_ceiling(&terms), None);
        }
    }

    #[test]
    fn state_codes_are_short_lowercase_letters() {
        use super::valid_state_code;
        for code in ["ny", "nv", "dc", "federal"] {
            assert!(valid_state_code(code), "{code}");
        }
        for code in ["NY", "n", "n-y", "ny1", "abcdefghijklmnopq", ""] {
            assert!(!valid_state_code(code), "{code}");
        }
    }

    fn plan() -> NewLegalPlan {
        NewLegalPlan {
            name: "ARAG".into(),
            contact: Some("group@example.com".into()),
            portal: None,
            acceptance_sla_hours: Some(24),
            turnaround_sla_days: Some(10),
            reporting_requirements: None,
        }
    }

    fn schedule(plan_id: uuid::Uuid, firm_id: uuid::Uuid) -> NewPlanFeeSchedule {
        NewPlanFeeSchedule {
            firm_id,
            legal_plan_id: plan_id,
            matter_type: PlanMatterType::DocumentReview,
            state: "ny".into(),
            covered_benefit: "Will review".into(),
            plan_fee_cents: 15_000,
            supplemental_hourly_cents: Some(25_000),
            supplemental_flat_cents: None,
            effective_on: chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        }
    }

    #[test]
    fn a_plan_needs_positive_service_levels_and_a_name() {
        assert!(plan().validate().is_ok());
        let mut open_ended = plan();
        open_ended.acceptance_sla_hours = None;
        open_ended.turnaround_sla_days = None;
        open_ended
            .validate()
            .expect("firm response policy and no completion term");
        let mut no_name = plan();
        no_name.name = "   ".into();
        assert!(matches!(
            no_name.validate(),
            Err(LegalPlanError::Invalid("name"))
        ));
        for field in ["acceptance_sla_hours", "turnaround_sla_days"] {
            let mut bad = plan();
            if field == "acceptance_sla_hours" {
                bad.acceptance_sla_hours = Some(0);
            } else {
                bad.turnaround_sla_days = Some(-1);
            }
            assert_eq!(refused_field(bad.validate()), field);
        }
    }

    /// Two rows that differ only by case predate the case-blind name check.
    #[tokio::test]
    async fn a_plan_name_already_on_record_is_refused_however_it_is_spelled() {
        crate::test_support::with_postgres(async {
            let db = crate::application_store::ApplicationStore::uninitialized();
            let pg = crate::postgres::PostgresDb::application().await.unwrap();
            let (firm, _) =
                crate::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
            let mut conn = pg.pool().acquire().await.unwrap();
            super::insert_plan(&mut conn, firm, &plan()).await.unwrap();
            let again = super::insert_plan(&mut conn, firm, &plan()).await;
            assert!(matches!(again, Err(LegalPlanError::Exists)));
            let lower = NewLegalPlan {
                name: "arag".into(),
                ..plan()
            };
            super::insert_plan(&mut conn, firm, &lower).await.unwrap();
            let ambiguous = super::configured_plan_id(&mut conn, firm, "Arag").await;
            assert!(matches!(ambiguous, Err(LegalPlanError::Exists)));
        })
        .await;
    }

    #[test]
    fn matter_type_round_trips_its_stored_word() {
        for matter_type in [
            PlanMatterType::DocumentReview,
            PlanMatterType::Letter,
            PlanMatterType::UncontestedDivorce,
            PlanMatterType::CourtAppearance,
            PlanMatterType::ContestedDivorce,
            PlanMatterType::Custody,
            PlanMatterType::Probate,
            PlanMatterType::PostDivorce,
            PlanMatterType::Adoption,
            PlanMatterType::Conservatorship,
            PlanMatterType::SchoolProceedings,
        ] {
            assert_eq!(
                PlanMatterType::parse(matter_type.as_str()).unwrap(),
                matter_type
            );
        }
        assert!(PlanMatterType::parse("divorce").is_err());
    }

    #[test]
    fn a_schedule_needs_a_jurisdiction_code_and_nonnegative_cents() {
        assert!(schedule(uuid::Uuid::new_v4(), uuid::Uuid::new_v4())
            .validate()
            .is_ok());
        for (state, field) in [
            ("NY", "state"),
            ("n", "state"),
            ("ny wa", "state"),
            ("naïve", "state"),
        ] {
            let mut bad = schedule(uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
            bad.state = state.into();
            assert_eq!(refused_field(bad.validate()), field);
        }
        let mut no_fee = schedule(uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        no_fee.plan_fee_cents = -1;
        assert!(matches!(
            no_fee.validate(),
            Err(LegalPlanError::Invalid("plan_fee_cents"))
        ));
        let mut hourly = schedule(uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        hourly.supplemental_hourly_cents = Some(-1);
        assert!(matches!(
            hourly.validate(),
            Err(LegalPlanError::Invalid("supplemental_hourly_cents"))
        ));
        let mut flat = schedule(uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        flat.supplemental_flat_cents = Some(-1);
        assert!(matches!(
            flat.validate(),
            Err(LegalPlanError::Invalid("supplemental_flat_cents"))
        ));
    }

    // The remaining assertions need a live PostgreSQL: the Firm-scoped reads,
    mod database {
        use super::super::{
            add_fee_schedule, create, fee_history, find, list, resolve_fee, LegalPlanError,
            NewPlanFeeSchedule, PlanMatterType,
        };
        use super::plan;
        use crate::postgres::fixtures::{connect, fresh_schema};
        use crate::postgres::PostgresDb;
        use chrono::NaiveDate;
        use sqlx::Row;
        use uuid::Uuid;

        async fn firm(pg: &PostgresDb) -> Uuid {
            let id: Uuid = sqlx::query(
                "INSERT INTO firm (id,name,slug,status) VALUES ($1,'Synthetic Plan Firm',$2,'active') RETURNING id",
            )
            .bind(Uuid::new_v4())
            .bind(format!("pf-{}", Uuid::new_v4().simple()))
            .fetch_one(pg.pool())
            .await
            .unwrap()
            .get(0);
            id
        }

        fn day(month: u32, day: u32) -> NaiveDate {
            NaiveDate::from_ymd_opt(2026, month, day).unwrap()
        }

        fn schedule(plan_id: Uuid, firm_id: Uuid) -> NewPlanFeeSchedule {
            NewPlanFeeSchedule {
                firm_id,
                legal_plan_id: plan_id,
                matter_type: PlanMatterType::DocumentReview,
                state: "ny".into(),
                covered_benefit: "Will review".into(),
                plan_fee_cents: 15_000,
                supplemental_hourly_cents: Some(25_000),
                supplemental_flat_cents: None,
                effective_on: day(1, 1),
            }
        }

        #[tokio::test]
        async fn a_plan_is_readable_only_inside_its_firm() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let first = firm(&pg).await;
            let second = firm(&pg).await;
            let created = create(&pg, first, &plan()).await.unwrap();
            assert_eq!(created.firm_id, first);
            assert_eq!(created.acceptance_sla_hours, Some(24));

            // Another Firm holds no copy and cannot read the row by id.
            assert!(list(&pg, second).await.unwrap().is_empty());
            assert!(find(&pg, second, created.id).await.unwrap().is_none());

            // The same program name is one row per Firm.
            assert!(matches!(
                create(&pg, first, &plan()).await,
                Err(LegalPlanError::Exists)
            ));
            let same_name_elsewhere = create(&pg, second, &plan()).await.unwrap();
            assert_eq!(same_name_elsewhere.name, created.name);
            assert_ne!(same_name_elsewhere.id, created.id);
        }

        #[tokio::test]
        async fn plan_configuration_is_dated_scoped_and_atomic() {
            use super::super::{configure, filing_rule, FilingRule, PlanBillingConfiguration};
            use model::plan_filing::FilingTrigger;

            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let first = firm(&pg).await;
            let second = firm(&pg).await;
            let initial_rule = FilingRule {
                benefit_code: "EXAMPLE".into(),
                effective_on: day(1, 5),
                trigger: FilingTrigger::ServiceCompleted,
                filing_window_days: Some(30),
                filing_destination: "https://filing.example/".into(),
                filer: "responsible lawyer".into(),
            };
            let mut config = PlanBillingConfiguration {
                name: "Sample Plan".into(),
                contact: Some("support@example.com".into()),
                portal: None,
                acceptance_sla_hours: Some(24),
                turnaround_sla_days: None,
                reporting_requirements: None,
                filing_rules: vec![initial_rule.clone()],
                fee_schedule: Vec::new(),
            };

            configure(&pg, first, &config, true).await.unwrap();
            assert!(list(&pg, first).await.unwrap().is_empty());

            let (one, two) = tokio::join!(
                configure(&pg, first, &config, false),
                configure(&pg, first, &config, false),
            );
            one.unwrap();
            two.unwrap();
            let plans = list(&pg, first).await.unwrap();
            assert_eq!(plans.len(), 1);
            let plan = plans[0].id;
            assert!(list(&pg, second).await.unwrap().is_empty());

            config.name = "sample plan".into();
            config.contact = None;
            let later_rule = FilingRule {
                effective_on: day(2, 1),
                trigger: FilingTrigger::MatterClosed,
                ..initial_rule.clone()
            };
            config.filing_rules = vec![later_rule.clone()];
            configure(&pg, first, &config, false).await.unwrap();
            let metadata = find(&pg, first, plan).await.unwrap().unwrap();
            assert_eq!(metadata.name, "Sample Plan");
            assert_eq!(metadata.contact.as_deref(), Some("support@example.com"));

            let mut connection = pg.pool().acquire().await.unwrap();
            for (benefit, date, expected) in [
                ("EXAMPLE", day(1, 4), None),
                ("EXAMPLE", day(1, 5), Some(&initial_rule)),
                ("EXAMPLE", day(1, 31), Some(&initial_rule)),
                ("EXAMPLE", day(2, 1), Some(&later_rule)),
                ("OTHER", day(2, 1), None),
            ] {
                let found = filing_rule(&mut connection, plan, benefit, date)
                    .await
                    .unwrap();
                assert_eq!(found.as_ref(), expected);
            }

            config.contact = Some("changed@example.com".into());
            config.filing_rules = vec![
                FilingRule {
                    benefit_code: "OTHER".into(),
                    ..initial_rule.clone()
                },
                FilingRule {
                    filing_window_days: Some(50),
                    ..initial_rule.clone()
                },
            ];
            assert!(matches!(
                configure(&pg, first, &config, false).await,
                Err(LegalPlanError::FilingRuleConflict)
            ));
            assert_eq!(find(&pg, first, plan).await.unwrap().unwrap(), metadata);
            assert!(filing_rule(&mut connection, plan, "OTHER", day(2, 1))
                .await
                .unwrap()
                .is_none());
        }

        #[tokio::test]
        async fn plan_configuration_imports_its_dated_fee_schedule() {
            use super::super::{configure, current_fees, PlanBillingConfiguration};
            use model::plan_filing::FeeScheduleEntry;

            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let first = firm(&pg).await;
            let second = firm(&pg).await;
            let letter = FeeScheduleEntry {
                matter_type: "letter".into(),
                state: "ny".into(),
                covered_benefit: "Demand letter".into(),
                effective_on: day(1, 1),
                plan_fee_cents: 15_000,
                supplemental_hourly_cents: Some(20_000),
                supplemental_flat_cents: None,
            };
            let mut config = PlanBillingConfiguration {
                name: "Sample Plan".into(),
                contact: None,
                portal: None,
                acceptance_sla_hours: None,
                turnaround_sla_days: None,
                reporting_requirements: None,
                filing_rules: Vec::new(),
                fee_schedule: vec![letter.clone()],
            };
            configure(&pg, first, &config, true).await.unwrap();
            assert!(list(&pg, first).await.unwrap().is_empty());

            configure(&pg, first, &config, false).await.unwrap();
            configure(&pg, first, &config, false).await.unwrap();
            let plan = list(&pg, first).await.unwrap()[0].id;
            let history = fee_history(&pg, first, plan, PlanMatterType::Letter, "ny")
                .await
                .unwrap();
            assert_eq!(history.len(), 1, "an identical retry adds no row");

            let raise = FeeScheduleEntry {
                effective_on: day(3, 1),
                plan_fee_cents: 17_500,
                ..letter.clone()
            };
            config.fee_schedule = vec![letter.clone(), raise];
            configure(&pg, first, &config, false).await.unwrap();
            let before = current_fees(&pg, first, plan, day(2, 1)).await.unwrap();
            assert_eq!(before.len(), 1);
            assert_eq!(before[0].plan_fee_cents, 15_000);
            let after = current_fees(&pg, first, plan, day(3, 1)).await.unwrap();
            assert_eq!(after.len(), 1);
            assert_eq!(after[0].plan_fee_cents, 17_500);
            assert!(current_fees(&pg, second, plan, day(3, 1))
                .await
                .unwrap()
                .is_empty());

            config.fee_schedule = vec![FeeScheduleEntry {
                plan_fee_cents: 1,
                ..letter.clone()
            }];
            assert!(matches!(
                configure(&pg, first, &config, false).await,
                Err(LegalPlanError::FeeScheduleConflict)
            ));
            config.fee_schedule = vec![FeeScheduleEntry {
                matter_type: "not_a_type".into(),
                ..letter
            }];
            assert!(matches!(
                configure(&pg, first, &config, false).await,
                Err(LegalPlanError::Invalid("matter_type"))
            ));
        }

        #[tokio::test]
        async fn fee_resolution_takes_the_latest_effective_row() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let firm_id = firm(&pg).await;
            let plan = create(&pg, firm_id, &plan()).await.unwrap();
            assert_eq!(
                resolve_fee(
                    &pg,
                    firm_id,
                    plan.id,
                    PlanMatterType::DocumentReview,
                    "ny",
                    day(12, 31)
                )
                .await
                .unwrap(),
                None,
                "a plan with no schedule resolves to none"
            );
            let january = add_fee_schedule(&pg, &schedule(plan.id, firm_id))
                .await
                .unwrap();
            let mut march = schedule(plan.id, firm_id);
            march.effective_on = day(3, 1);
            march.plan_fee_cents = 17_500;
            march.supplemental_hourly_cents = None;
            let march = add_fee_schedule(&pg, &march).await.unwrap();
            assert_eq!(
                resolve_fee(
                    &pg,
                    firm_id,
                    plan.id,
                    PlanMatterType::DocumentReview,
                    "ny",
                    day(2, 15)
                )
                .await
                .unwrap(),
                Some(january.clone()),
                "a later fee never governs an earlier date"
            );
            assert_eq!(
                resolve_fee(
                    &pg,
                    firm_id,
                    plan.id,
                    PlanMatterType::DocumentReview,
                    "ny",
                    day(12, 31)
                )
                .await
                .unwrap(),
                Some(march.clone())
            );
            assert_eq!(
                resolve_fee(
                    &pg,
                    firm_id,
                    plan.id,
                    PlanMatterType::Letter,
                    "ny",
                    day(12, 31)
                )
                .await
                .unwrap(),
                None,
                "another matter type prices separately"
            );
            assert_eq!(
                resolve_fee(
                    &pg,
                    firm_id,
                    plan.id,
                    PlanMatterType::DocumentReview,
                    "nv",
                    day(12, 31)
                )
                .await
                .unwrap(),
                None,
                "another state prices separately"
            );
            assert_eq!(
                fee_history(&pg, firm_id, plan.id, PlanMatterType::DocumentReview, "ny")
                    .await
                    .unwrap(),
                vec![january, march],
                "both rows remain as history"
            );
        }

        #[tokio::test]
        async fn the_database_refuses_foreign_plans_and_mutation() {
            let (options, database) = fresh_schema().await;
            let pg = connect(&options, &database).await;
            let own = firm(&pg).await;
            let other = firm(&pg).await;
            let own_plan = create(&pg, own, &plan()).await.unwrap();
            let foreign_plan = create(&pg, other, &plan()).await.unwrap();

            let mut foreign = schedule(own_plan.id, own);
            foreign.legal_plan_id = foreign_plan.id;
            assert!(matches!(
                add_fee_schedule(&pg, &foreign).await,
                Err(LegalPlanError::PlanNotInFirm)
            ));
            // The accessor is not the only writer the database trusts: a raw
            // insert naming another Firm's plan is refused by the trigger.
            let raw = sqlx::query(
                "INSERT INTO plan_fee_schedule \
                 (firm_id,legal_plan_id,matter_type,state,covered_benefit,plan_fee_cents,effective_on) \
                 VALUES ($1,$2,'document_review','ny','Foreign benefit',1000,$3)",
            )
            .bind(own)
            .bind(foreign_plan.id)
            .bind(day(1, 1))
            .execute(pg.pool())
            .await;
            assert!(raw.is_err(), "the trigger refuses a foreign plan");

            let recorded = add_fee_schedule(&pg, &schedule(own_plan.id, own))
                .await
                .unwrap();
            for statement in [
                "UPDATE plan_fee_schedule SET plan_fee_cents=1 WHERE id=$1",
                "DELETE FROM plan_fee_schedule WHERE id=$1",
            ] {
                assert!(
                    sqlx::query(statement)
                        .bind(recorded.id)
                        .execute(pg.pool())
                        .await
                        .is_err(),
                    "{statement}"
                );
            }
            assert!(
                sqlx::raw_sql("TRUNCATE plan_fee_schedule")
                    .execute(pg.pool())
                    .await
                    .is_err(),
                "truncate is refused like any other mutation"
            );
            assert_eq!(
                fee_history(&pg, own, own_plan.id, PlanMatterType::DocumentReview, "ny")
                    .await
                    .unwrap(),
                vec![recorded],
                "the refused mutations left the history intact"
            );
        }
    }
}
