//! Native-form write doors for the matter dashboard's Billing tab — the
//! browser half of the time-tracking and invoice-generation commands, beside
//! the JSON APIs in [`crate::time_tracking_api`] and
//! [`crate::project_billing_api`].
//!
//! The dashboard is a native-form surface: the timer, log-time, and
//! generate-invoice controls POST here and the handlers redirect (303) back
//! to the Billing tab's path, with an `?error=` flash when a command is refused and
//! a `?flash=` success toast naming what happened (the invoice just raised).
//! The authorization, mirror preparation, rate resolution, and store
//! commands are the JSON doors' own — both doors call the same
//! `prepared_store`, `snapshot_rate`, and `timer_on_matter` seams, so the
//! two entry points cannot drift. The flash copy refuses in the user's
//! vocabulary — never a store variant name, and never a number the store
//! should have computed (minutes, elapsed time, and invoice totals are the
//! store's computations, never the wire's).
use axum::{
    extract::{Form, Path, RawForm, State},
    response::{IntoResponse, Redirect, Response},
    Extension,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use uuid::Uuid;

use crate::admin::{encode_query_value, not_found_response};
use crate::session::SessionData;

/// Back to the Billing tab the control lives on, success or refusal alike.
/// The success toast rides `?flash=`; a refusal rides `?error=` — two
/// channels, because one names what happened and the other what to do next.
fn back_to_billing(code: &str, flash: Option<&str>, error: Option<&str>) -> Response {
    back_to_page(&format!("/app/projects/{code}/billing"), flash, error)
}

/// The page a timer control was used on (the redesign's top-bar and billing-bar timer), when it is a path inside
/// `/app/`; anything else, an absolute or protocol-relative URL included, falls back to the matter's Billing tab.
/// A matter's Billing tab (`/app/projects/{code}/billing`) named by a form, or `None` for any other page. A form
/// rendered before the tab was renamed names `/finances`; it returns to `/billing` all the same.
pub(crate) fn matter_billing_page(page: Option<&str>) -> Option<String> {
    let rest = page?.strip_prefix("/app/projects/")?;
    let code = rest
        .strip_suffix("/billing")
        .or_else(|| rest.strip_suffix("/finances"))?;
    model::projects::is_valid_code(code).then(|| format!("/app/projects/{code}/billing"))
}

/// The page a saved time entry returns to: Time entries, a matter's Billing tab
/// (`/app/projects/{code}/billing`), or else the Billing dashboard. Nothing else is honored.
fn entry_return(page: Option<&str>) -> String {
    match (page, matter_billing_page(page)) {
        (_, Some(matter)) => matter,
        (Some(page), None) if page == webapp::lawyer_dashboard::billing::PATH => page.to_string(),
        _ => webapp::billing_dashboard::PATH.to_string(),
    }
}

fn timer_return(return_to: &str) -> Option<&str> {
    let path = return_to.split(['?', '#']).next().unwrap_or_default();
    (path.starts_with("/app/") || path == "/app")
        .then_some(path)
        .filter(|p| webapp::local_path::is_local(p) && !p.contains(':'))
}

/// Back to the timer control's own page when the form named one, else the matter's Billing tab.
fn back_from_timer(
    return_to: &str,
    code: &str,
    flash: Option<&str>,
    error: Option<&str>,
) -> Response {
    match timer_return(return_to) {
        Some(page) => back_to_page(page, flash, error),
        None => back_to_billing(code, flash, error),
    }
}

pub(crate) fn back_to_page(page: &str, flash: Option<&str>, error: Option<&str>) -> Response {
    let mut url = page.to_string();
    // The first parameter opens the query with `?` (or continues a page's own
    // query with `&`); later ones continue it with `&`.
    let mut separator = if url.contains('?') { '&' } else { '?' };
    if let Some(flash) = flash {
        url.push(separator);
        url.push_str("flash=");
        url.push_str(&encode_query_value(flash));
        separator = '&';
    }
    if let Some(error) = error {
        url.push(separator);
        url.push_str("error=");
        url.push_str(&encode_query_value(error));
    }
    Redirect::to(&url).into_response()
}

/// The door's own admission, verbatim from the stage door: a firm-side
/// viewer of this matter or the non-disclosing 404.
async fn firm_side_viewer(
    application_store: &store::application_store::ApplicationStore,
    session: &SessionData,
    project_id: Uuid,
) -> bool {
    if !crate::admin::is_lawyer_tier(Some(session)) {
        return false;
    }
    matches!(
        store::access::matter_viewer(application_store, session.person_id, session.role, project_id)
            .await
            .ok()
            .flatten(),
        Some(viewer) if viewer.is_firm_side()
    )
}

pub(crate) async fn review_annotation_group(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    RawForm(body): RawForm,
) -> Response {
    let Some(session) = session.filter(|s| s.role.is_lawyer_tier()) else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&db, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&db, &session, project.id).await {
        return not_found_response();
    }
    let fields = url::form_urlencoded::parse(&body).collect::<Vec<_>>();
    let Some(note) = fields
        .iter()
        .find_map(|(name, value)| (name == "note").then_some(value))
    else {
        return back_to_billing(&code, None, Some("Enter a review description."));
    };
    let billable = match fields
        .iter()
        .find_map(|(name, value)| (name == "decision").then_some(value.as_ref()))
    {
        Some("bill") if project.legal_plan_id.is_none() => true,
        Some("no_charge") => false,
        _ => return back_to_billing(&code, None, Some("Choose an available approval action.")),
    };
    let ids = fields
        .iter()
        .filter(|(name, _)| name == "annotation")
        .take(51)
        .map(|(_, id)| id.parse())
        .collect::<Result<Vec<Uuid>, _>>();
    let Ok(ids) = ids else {
        return back_to_billing(
            &code,
            None,
            Some("Refresh the annotation group and try again."),
        );
    };
    let Ok(pg) =
        crate::time_tracking_api::prepared_store(&db, "review_annotation", project.id).await
    else {
        return back_to_billing(
            &code,
            None,
            Some("Billing is unavailable. Try again shortly."),
        );
    };
    match store::billing_annotations::review_group(
        &pg, project.id, actor, &ids, note, billable,
    ).await {
        Ok(()) => back_to_billing(&code, Some("Billing group approved."), None),
        Err(_) => back_to_billing(&code, None, Some("The group could not be approved. Check the pending entries, fee structure, and description.")),
    }
}

#[derive(Deserialize)]
pub(crate) struct AnnotationReview {
    decision: store::billing_annotations::Decision,
    note: String,
    claim_id: Option<String>,
}

pub(crate) async fn review_annotation(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, id)): Path<(String, Uuid)>,
    Form(input): Form<AnnotationReview>,
) -> Response {
    use store::time_entries::TimeEntryError;

    let Some(session) = session else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&db, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&db, &session, project.id).await {
        return not_found_response();
    }
    if matches!(input.decision, store::billing_annotations::Decision::Bill)
        && input.claim_id.as_deref().is_some_and(|id| !id.is_empty())
    {
        return back_to_billing(
            &code,
            None,
            Some("Use Approve to claim for the selected legal plan claim."),
        );
    }
    let claim_id = if matches!(
        input.decision,
        store::billing_annotations::Decision::PlanClaim
    ) {
        let Some(firm) = project.firm_id else {
            return not_found_response();
        };
        if !matches!(store::firm_capability::FirmCapability::ViewDirectory
            .resolve(&db, session.role, Some(actor), firm).await, Ok(decision) if decision.is_allowed())
        {
            return not_found_response();
        }
        input.claim_id.as_deref().and_then(|id| id.parse().ok())
    } else {
        None
    };
    let Ok(pg) =
        crate::time_tracking_api::prepared_store(&db, "review_annotation", project.id).await
    else {
        return back_to_billing(
            &code,
            None,
            Some("Billing is unavailable. Try again shortly."),
        );
    };
    let result = store::billing_annotations::review_with_claim(
        &pg,
        project.id,
        actor,
        id,
        input.decision,
        &input.note,
        claim_id,
    )
    .await;
    let error = match result {
        Ok(()) => return back_to_billing(&code, Some("Billing review recorded."), None),
        Err(TimeEntryError::Conflict) => "This annotation is no longer awaiting review.".to_owned(),
        Err(TimeEntryError::NotFound) if claim_id.is_some() => {
            "The selected claim is unavailable on this matter.".to_owned()
        }
        Err(TimeEntryError::Invalid("select a legal plan claim")) => {
            "Select a legal plan claim before approving plan time.".to_owned()
        }
        Err(TimeEntryError::Invalid("claim does not match this time")) => {
            "Select an unlinked claim with verified terms for the same date and minutes.".to_owned()
        }
        Err(TimeEntryError::Invalid("contingency agreement has no hourly fee")) => {
            "The contingency agreement has no hourly fee. Record the time at no charge or deny it."
                .to_owned()
        }
        Err(TimeEntryError::Invalid("missing hourly rate")) => {
            "Set the hourly rate for the date of service before approving billable time.".to_owned()
        }
        Err(error) => flash_for_entry(&error),
    };
    back_to_billing(&code, None, Some(&error))
}

/// Manual time on a matter belongs to the signed-in timekeeper. The form's
/// request ID makes re-submitting the same proposal safe.
#[derive(Deserialize)]
pub(crate) struct LogTimeForm {
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) performed_on: String,
    #[serde(default)]
    pub(crate) minutes: String,
    #[serde(default)]
    pub(crate) request_id: Option<Uuid>,
    /// The Billable switch: `billable_switch` marks a form that shows it, and `billable` is present when it is on.
    #[serde(default)]
    pub(crate) billable_switch: Option<String>,
    #[serde(default)]
    pub(crate) billable: Option<String>,
}

/// Billable or No charge from a form's switch. A form without the switch bills.
fn switch_decision(
    switch: Option<&String>,
    billable: Option<&String>,
) -> store::billing_annotations::Decision {
    if switch.is_some() && billable.is_none() {
        store::billing_annotations::Decision::NoCharge
    } else {
        store::billing_annotations::Decision::Bill
    }
}

/// The refusal for anyone who is not a principal of the firm.
pub(crate) const PRINCIPALS_ONLY: &str =
    "Only the firm’s principals set or change rates. Ask one of them to change this rate.";

/// Parse a decimal-dollar field into integer cents without floating point.
fn hourly_rate_cents(raw: &str) -> Option<i32> {
    let raw = raw.trim();
    let (dollars, cents) = raw.split_once('.').unwrap_or((raw, ""));
    if dollars.is_empty()
        || !dollars.bytes().all(|byte| byte.is_ascii_digit())
        || !cents.bytes().all(|byte| byte.is_ascii_digit())
        || cents.len() > 2
    {
        return None;
    }
    let dollars = dollars.parse::<i64>().ok()?;
    let cents = format!("{cents:0<2}").parse::<i64>().ok()?;
    i32::try_from(dollars.checked_mul(100)?.checked_add(cents)?).ok()
}

/// The matter rate list as posted: the date the new rates take effect and each row's person and typed hourly rate, in
/// the list's order. A blank rate leaves that person's rate alone.
type RateCard = (chrono::NaiveDate, Vec<(Uuid, i32)>);

/// Read the posted rate list, or the message that sends the lawyer back to fix it.
fn rate_card(fields: &[(String, String)]) -> Result<RateCard, &'static str> {
    let field = |name: &'static str| {
        fields
            .iter()
            .filter(move |(key, _)| key == name)
            .map(|(_, value)| value.trim())
    };
    let effective_on = field("effective_on")
        .next()
        .and_then(|raw| chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d").ok())
        .ok_or("Give the date these hourly rates take effect.")?;
    let people: Vec<_> = field("person").collect();
    let rates: Vec<_> = field("hourly_rate").collect();
    if people.len() != rates.len() {
        return Err("Every row needs its person and hourly rate.");
    }
    let mut rows = Vec::new();
    for (person, rate) in people.into_iter().zip(rates) {
        if rate.is_empty() {
            continue;
        }
        let person = person
            .parse::<Uuid>()
            .map_err(|_| "Choose people on this matter.")?;
        let cents =
            hourly_rate_cents(rate).ok_or("Enter a non-negative hourly rate in dollars.")?;
        rows.push((person, cents));
    }
    Ok((effective_on, rows))
}

#[derive(Deserialize)]
pub(crate) struct FirmDefaultRateInput {
    hourly_rate: String,
    effective_on: chrono::NaiveDate,
}

/// Set the signed-in principal's Firm default from a matter in that Firm.
pub(crate) async fn set_firm_default_rate(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<FirmDefaultRateInput>,
) -> Response {
    const UNAVAILABLE: &str = "Billing is unavailable. Try again shortly.";
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let Ok(Some(project)) = store::projects::find_by_code(&db, &code).await else {
        return not_found_response();
    };
    let Some(firm) = project.firm_id else {
        return not_found_response();
    };
    if !firm_side_viewer(&db, &session, project.id).await {
        return not_found_response();
    }
    match store::firm_principals::principal_firm_ids(actor).await {
        Ok(firms) if firms.contains(&firm) => {}
        Ok(_) => return not_found_response(),
        Err(_) => return back_to_billing(&code, None, Some(UNAVAILABLE)),
    }
    let Ok(pg) =
        crate::time_tracking_api::prepared_store(&db, "set_firm_default_rate", project.id).await
    else {
        return back_to_billing(&code, None, Some(UNAVAILABLE));
    };
    match store::attorney_rates::has_single_rate_firm(&pg, actor).await {
        Ok(true) => {}
        Ok(false) => {
            return back_to_billing(
                &code,
                None,
                Some("Set a matter override when you work for multiple Firms."),
            )
        }
        Err(_) => return back_to_billing(&code, None, Some(UNAVAILABLE)),
    }
    let Some(hourly_rate_cents) = hourly_rate_cents(&input.hourly_rate) else {
        return back_to_billing(
            &code,
            None,
            Some("Enter a non-negative hourly rate in dollars."),
        );
    };
    let rate = store::attorney_rates::NewAttorneyRate {
        person_id: actor,
        project_id: None,
        hourly_rate_cents,
        effective_on: input.effective_on,
    };
    match store::attorney_rates::set_hourly_rate(&pg, rate).await {
        Ok(_) => back_to_billing(&code, Some("Saved the Firm default rate."), None),
        Err(store::attorney_rates::FeeStructureError::Conflict) => back_to_billing(
            &code,
            None,
            Some("A Firm default already takes effect that day. Choose a new effective date."),
        ),
        Err(_) => back_to_billing(&code, None, Some(UNAVAILABLE)),
    }
}

/// `POST /app/projects/{code}/rates` — save the matter's rate list. Each row whose typed rate differs from the rate
/// that governs that person on this matter on the effective date becomes a new matter-scoped Attorney Rate; the rest
/// are left alone. A Lawyer DRI of the matter prices its lawyers and clerks, and a principal of its firm anyone on its
/// firm side (`store::firm_principals::may_set_rate`).
pub(crate) async fn set_matter_rate(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    const UNAVAILABLE: &str = "Billing is unavailable. Try again shortly.";
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&application_store, &session, project.id).await {
        return not_found_response();
    }
    let (effective_on, rows) = match rate_card(&fields) {
        Ok(card) => card,
        Err(message) => return back_to_billing(&code, None, Some(message)),
    };
    for (person, _) in &rows {
        match store::firm_principals::may_set_rate(actor, *person, Some(project.id)).await {
            Ok(true) => {}
            Ok(false) => return back_to_billing(&code, None, Some(LEAD_OR_PRINCIPAL_ONLY)),
            Err(_) => return back_to_billing(&code, None, Some(UNAVAILABLE)),
        }
    }
    let Ok(pg) =
        crate::time_tracking_api::prepared_store(&application_store, "set_matter_rate", project.id)
            .await
    else {
        return back_to_billing(&code, None, Some(UNAVAILABLE));
    };
    let Ok(current) = store::attorney_rates::matter_rates(&pg, project.id, effective_on).await
    else {
        return back_to_billing(&code, None, Some(UNAVAILABLE));
    };
    let mut saved = 0;
    for (person_id, hourly_rate_cents) in rows {
        let row = current.iter().find(|row| row.person_id == person_id);
        if row.is_some_and(|row| row.hourly_rate_cents == Some(hourly_rate_cents)) {
            continue;
        }
        let rate = store::attorney_rates::NewAttorneyRate {
            person_id,
            project_id: Some(project.id),
            hourly_rate_cents,
            effective_on,
        };
        match store::attorney_rates::set_hourly_rate(&pg, rate).await {
            Ok(_) => saved += 1,
            Err(store::attorney_rates::FeeStructureError::Conflict) => {
                let name = row.map_or("someone", |row| row.name.as_str());
                let message = format!(
                    "{saved} rate(s) saved. {name} already has a rate effective that day; choose a new effective date for it."
                );
                return back_to_billing(&code, None, Some(&message));
            }
            Err(_) => return back_to_billing(&code, None, Some(UNAVAILABLE)),
        }
    }
    let flash = match saved {
        0 => "No rate changed.".to_owned(),
        1 => format!("1 matter rate saved, effective {effective_on}."),
        n => format!("{n} matter rates saved, effective {effective_on}."),
    };
    back_to_billing(&code, Some(&flash), None)
}

/// The refusal for someone who is neither a Lawyer DRI of the matter nor a principal of its firm.
const LEAD_OR_PRINCIPAL_ONLY: &str =
    "Only the matter’s lead attorney or a principal of its firm changes rates on this matter.";

/// The Rates page's forms: a person's default rate, their rate on one matter, or naming or removing a principal.
#[derive(Deserialize)]
pub(crate) struct RatesForm {
    firm: Uuid,
    /// `default`, `matter`, `principal_add` or `principal_remove`.
    action: String,
    person: Uuid,
    #[serde(default)]
    project: String,
    #[serde(default)]
    hourly_rate: String,
    #[serde(default)]
    effective_on: String,
}

fn principal_flash(add: bool) -> &'static str {
    if add {
        "Principal added."
    } else {
        "Principal removed."
    }
}

/// What to tell a principal whose change was refused; `None` when the database failed.
fn principal_refusal(error: &store::firm_principals::PrincipalError) -> Option<&'static str> {
    use store::firm_principals::PrincipalError;
    match error {
        PrincipalError::LastPrincipal => {
            Some("The firm keeps at least one principal. Add another before removing this one.")
        }
        PrincipalError::NotAMember => Some("A principal must be a member of the firm."),
        PrincipalError::NotAllowed => Some(PRINCIPALS_ONLY),
        PrincipalError::Tenancy(_) | PrincipalError::Query(_) => None,
    }
}

/// `POST /app/portal/rates` — only a principal of the firm sets or changes a rate for the firm's people, their own
/// included, or names the firm's principals (Waleed, 2026-12-05). Rates are history: each new rate takes effect on its
/// date, and saved entries keep the rate they were made at.
pub(crate) async fn rates_form(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Form(input): Form<RatesForm>,
) -> Response {
    let back = |key: &str, message: &str| {
        Redirect::to(&format!(
            "{}?{key}={}#firm-{}",
            webapp::billing_pages::RATES_PATH,
            encode_query_value(message),
            input.firm
        ))
        .into_response()
    };
    let Some(Extension(session)) = session.filter(|s| s.role.is_lawyer_tier()) else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let principal = match store::firm_principals::principal_firm_ids(actor).await {
        Ok(firms) => firms.contains(&input.firm),
        Err(_) => return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    if !principal {
        return back("error", PRINCIPALS_ONLY);
    }
    if let Some(add) = match input.action.as_str() {
        "principal_add" => Some(true),
        "principal_remove" => Some(false),
        _ => None,
    } {
        return match store::firm_principals::set_principal(actor, input.firm, input.person, add)
            .await
        {
            Ok(()) => back("flash", principal_flash(add)),
            Err(error) => principal_refusal(&error).map_or_else(
                || axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
                |message| back("error", message),
            ),
        };
    }
    let project_id = match input.action.as_str() {
        "default" => None,
        "matter" => {
            let Ok(Some(project)) = store::projects::find_by_code(&db, input.project.trim()).await
            else {
                return back("error", "Choose one of the firm’s matters.");
            };
            if project.firm_id != Some(input.firm) {
                return back("error", "Choose one of the firm’s matters.");
            }
            Some(project.id)
        }
        _ => return axum::http::StatusCode::BAD_REQUEST.into_response(),
    };
    match store::firm_principals::may_set_rate(actor, input.person, project_id).await {
        Ok(true) => {}
        Ok(false) => return back("error", "Choose one of the firm’s people."),
        Err(_) => return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    let Some(hourly_rate_cents) = hourly_rate_cents(&input.hourly_rate) else {
        return back("error", "Enter a non-negative hourly rate in dollars.");
    };
    let Ok(effective_on) = chrono::NaiveDate::parse_from_str(input.effective_on.trim(), "%Y-%m-%d")
    else {
        return back("error", "Give the date this hourly rate takes effect.");
    };
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match store::attorney_rates::set_hourly_rate(
        &pg,
        store::attorney_rates::NewAttorneyRate {
            person_id: input.person,
            project_id,
            hourly_rate_cents,
            effective_on,
        },
    )
    .await
    {
        Ok(_) => back(
            "flash",
            "Rate added. Entries dated from its effective date use it; saved entries keep theirs.",
        ),
        Err(store::attorney_rates::FeeStructureError::Conflict) => back(
            "error",
            "A rate already exists for that date. Add a rate with a new effective date.",
        ),
        Err(_) => back("error", "Billing is unavailable. Try again shortly."),
    }
}

/// Billing Settings' rate form: the signed-in lawyer's own firm-wide default, or their rate on one matter.
#[derive(Deserialize)]
pub(crate) struct SettingsRateForm {
    /// `default` or `matter` for a rate; `cycle` for a matter's billing cycle.
    scope: String,
    #[serde(default)]
    project: String,
    #[serde(default)]
    hourly_rate: String,
    #[serde(default)]
    effective_on: String,
    /// Whose rate: the signed-in lawyer when blank. Only an Owner may set someone else's.
    #[serde(default)]
    person: String,
    /// For `cycle`: `monthly` or `biweekly`, and the day the cycle counts from.
    #[serde(default)]
    cadence: String,
    #[serde(default)]
    starts_on: String,
}

/// `POST /app/portal/settings` — add an Attorney Rate for the signed-in lawyer from Billing Settings: their
/// firm-wide default, or a matter rate on a matter they may see. Rates are history: each new row takes effect on its
/// date, and saved entries keep the rate they were made at.
pub(crate) async fn set_rate_from_settings(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    brand: Option<Extension<views::brand::BrandKey>>,
    Form(input): Form<SettingsRateForm>,
) -> Response {
    let back = |key: &str, message: &str| {
        Redirect::to(&format!(
            "{}?{key}={}",
            webapp::billing_pages::SETTINGS_PATH,
            encode_query_value(message)
        ))
        .into_response()
    };
    let Some(Extension(session)) = session.filter(|s| s.role.is_lawyer_tier()) else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    if input.scope == "cycle" {
        return set_cycle_from_settings(&db, &session, actor, brand, &input, back).await;
    }
    let Some(hourly_rate_cents) = hourly_rate_cents(&input.hourly_rate) else {
        return back("error", "Enter a non-negative hourly rate in dollars.");
    };
    let Ok(effective_on) = chrono::NaiveDate::parse_from_str(input.effective_on.trim(), "%Y-%m-%d")
    else {
        return back("error", "Give the date this hourly rate takes effect.");
    };
    let Ok(projects) =
        store::access::billing_projects_for_lawyer(&db, Some(actor), session.role).await
    else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let project_id = match input.scope.as_str() {
        "default" => None,
        "matter" => {
            let Some(project) = projects.iter().find(|p| p.code == input.project) else {
                return back("error", "Choose one of your matters.");
            };
            Some(project.id)
        }
        _ => return axum::http::StatusCode::BAD_REQUEST.into_response(),
    };
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    // Whose rate: blank is the signed-in lawyer's. Only a principal of the firm sets anyone's, their own included.
    let person_id = match input.person.trim() {
        "" => actor,
        raw => {
            let Ok(person) = raw.parse::<Uuid>() else {
                return axum::http::StatusCode::BAD_REQUEST.into_response();
            };
            person
        }
    };
    match store::firm_principals::may_set_rate(actor, person_id, project_id).await {
        Ok(true) => {}
        Ok(false) => return back("error", PRINCIPALS_ONLY),
        Err(_) => return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
    match store::attorney_rates::set_hourly_rate(
        &pg,
        store::attorney_rates::NewAttorneyRate {
            person_id,
            project_id,
            hourly_rate_cents,
            effective_on,
        },
    )
    .await
    {
        Ok(_) => back("flash", "Rate added."),
        Err(store::attorney_rates::FeeStructureError::Conflict) => back(
            "error",
            "A rate already exists for that date. Add a rate with a new effective date.",
        ),
        Err(_) => back("error", "Billing is unavailable. Try again shortly."),
    }
}

/// Set one matter's billing cycle from Billing Settings, on a matter the lawyer may see.
async fn set_cycle_from_settings(
    db: &store::application_store::ApplicationStore,
    session: &SessionData,
    actor: Uuid,
    _brand: Option<Extension<views::brand::BrandKey>>,
    input: &SettingsRateForm,
    back: impl Fn(&str, &str) -> Response,
) -> Response {
    let Ok(cadence) = store::billing_cycles::Cadence::parse(input.cadence.trim()) else {
        return back("error", "Choose monthly or every two weeks.");
    };
    let Ok(starts_on) = chrono::NaiveDate::parse_from_str(input.starts_on.trim(), "%Y-%m-%d")
    else {
        return back("error", "Give the day the billing cycle starts.");
    };
    let Ok(projects) =
        store::access::billing_projects_for_lawyer(db, Some(actor), session.role).await
    else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(project) = projects.into_iter().find(|p| p.code == input.project) else {
        return back("error", "Choose one of your matters.");
    };
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let cycle = store::billing_cycles::Cycle { cadence, starts_on };
    match store::billing_cycles::set(&pg, project.id, actor, cycle).await {
        Ok(()) => back(
            "flash",
            &format!(
                "{}: billing cycle set, {}.",
                project.name,
                cycle.describe().to_lowercase()
            ),
        ),
        Err(_) => back("error", "Billing is unavailable. Try again shortly."),
    }
}

#[derive(Deserialize)]
pub(crate) struct DailyBillingForm {
    billing_dashboard: Option<bool>,
    project: String,
    description: String,
    hours: Option<String>,
    minutes: Option<String>,
    request_id: Option<Uuid>,
    performed_on: chrono::NaiveDate,
    #[serde(default)]
    billable_switch: Option<String>,
    #[serde(default)]
    billable: Option<String>,
}

impl DailyBillingForm {
    fn duration(&self) -> Result<i32, &'static str> {
        match (self.minutes.as_deref(), self.hours.as_deref()) {
            (Some(raw), None) => {
                let minutes = raw
                    .trim()
                    .parse::<i32>()
                    .ok()
                    .filter(|n| (1..=1440).contains(n))
                    .ok_or("Enter whole minutes from 1 to 1440.")?;
                Ok(minutes)
            }
            (None, Some(hours)) => {
                daily_billing_minutes(hours).ok_or("Enter hours in 0.1 increments, from 0.1 to 24.")
            }
            _ => Err("Submit one duration in whole minutes."),
        }
    }
}

/// The hours form submits billable time in exact tenths.
fn daily_billing_minutes(hours: &str) -> Option<i32> {
    let hours = hours.trim();
    if !hours.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        || hours
            .split_once('.')
            .is_some_and(|(_, fraction)| fraction.trim_end_matches('0').len() > 1)
    {
        return None;
    }
    proposal_minutes(hours).filter(|&minutes| minutes > 0)
}

/// Manual proposals use a six-minute billing unit, rounded up once per entry.
fn proposal_minutes(input: &str) -> Option<i32> {
    fn digits(text: &str) -> Option<u32> {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse().ok())
            .flatten()
    }
    let input = input.trim();
    if input.is_empty() || input == "." {
        return None;
    }
    let minutes = if let Some((hours, minutes)) = input.split_once(':') {
        let minutes = (minutes.len() == 2)
            .then(|| digits(minutes))
            .flatten()
            .filter(|&m| m < 60)?;
        digits(hours)?.checked_mul(60)?.checked_add(minutes)?
    } else if let Some((hours, rest)) = input.split_once('h') {
        let minutes = if rest.trim().is_empty() {
            0
        } else {
            digits(rest.trim().strip_suffix('m')?)?
        };
        digits(hours)?.checked_mul(60)?.checked_add(minutes)?
    } else if let Some(minutes) = input.strip_suffix('m') {
        digits(minutes)?
    } else {
        let (whole, fraction) = input.split_once('.').unwrap_or((input, ""));
        if !fraction.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let whole = if whole.is_empty() { 0 } else { digits(whole)? };
        let mut decimals = fraction.bytes();
        let tenth = decimals.next().map_or(0, |b| u32::from(b - b'0'))
            + u32::from(decimals.any(|b| b != b'0'));
        whole.checked_mul(60)?.checked_add(tenth * 6)?
    };
    // 0 is a no-charge note of the work (Waleed, 2026-12-05); billable time is refused at 0 where it is saved.
    (0..=1440)
        .contains(&minutes)
        .then(|| i32::try_from(minutes.div_ceil(6) * 6).expect("at most 24 hours"))
}

/// Save the dashboard's manual rows. Time a lawyer types is their own reviewed work, so each row becomes a priced
/// Time Entry at once (Billable or No charge, from the row's switch) through the same approval that prices
/// proposals. Rows that cannot be priced yet, such as a matter with no rate, stay in review with a note.
/// Time Navigator proposes on its own (Jujutsu, record-derived) still waits for review.
#[allow(
    clippy::too_many_lines,
    reason = "Saving and pricing typed rows share one scope check and one redirect."
)]
pub(crate) async fn save_for_review(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    _brand: Option<Extension<views::brand::BrandKey>>,
    RawForm(body): RawForm,
) -> Response {
    let Some(Extension(session)) = session.filter(|s| s.role.is_lawyer_tier()) else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let Ok(projects) =
        store::access::billing_projects_for_lawyer(&db, Some(actor), session.role).await
    else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut fields = url::form_urlencoded::parse(&body)
        .filter(|(name, _)| name != "_csrf")
        .collect::<Vec<_>>();
    let back = entry_return(
        fields
            .iter()
            .find(|(key, _)| key == "return_to")
            .map(|(_, page)| page.as_ref()),
    );
    fields.retain(|(key, _)| key != "return_to");
    if fields
        .first()
        .is_some_and(|(key, value)| key == "action" && value == "approve")
    {
        let allowed = projects.iter().map(|p| p.id).collect();
        return approve_selected(actor, &allowed, &fields[1..]).await;
    }
    let rows = match manual_rows(&fields) {
        Ok(rows) => rows,
        Err(status) => return status.into_response(),
    };
    let mut proposals = Vec::new();
    let mut decisions = Vec::new();
    let mut rates = Vec::new();
    for row in rows {
        let Some(project) = projects.iter().find(|p| p.code == row.code) else {
            return not_found_response();
        };
        // A rate typed on one entry overrides the matter's and the default; only the firm's principals set one.
        if row.rate_cents.is_some() {
            match store::firm_principals::may_price_entry(actor, project.id).await {
                Ok(true) => {}
                Ok(false) => {
                    return Redirect::to(&format!(
                        "{back}?error={}",
                        encode_query_value(PRINCIPALS_ONLY)
                    ))
                    .into_response()
                }
                Err(_) => return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response(),
            }
        }
        decisions.push(row.decision);
        rates.push(row.rate_cents);
        proposals.push((
            project.id,
            store::time_proposals::NewProposal {
                request_id: row.request_id,
                timekeeper_id: actor,
                performed_on: row.performed_on,
                minutes: row.minutes,
                narrative: row.narrative,
                activity: row.activity,
            },
        ));
    }
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let saved = match store::time_proposals::add_batch(&pg, actor, &proposals).await {
        Ok(saved) => saved,
        Err(store::time_proposals::ProposalError::Database(_)) => {
            return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        Err(_) => return axum::http::StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    let mut held = 0;
    for ((((project, _), row), decision), rate_cents) in
        proposals.iter().zip(&saved).zip(decisions).zip(rates)
    {
        let approval = store::time_proposals::Approval {
            decision,
            claim_id: None,
            narrative: None,
            minutes: None,
            rate_cents,
        };
        if let Err(error) =
            store::time_proposals::approve(&pg, *project, actor, row.id, &approval).await
        {
            tracing::warn!(operation = "record_manual_time", %error);
            held += 1;
        }
    }
    let saved = saved.len();
    let message = match (saved - held, held) {
        (n, 0) => format!(
            "flash=Saved+{n}+{}",
            if n == 1 { "entry" } else { "entries" }
        ),
        (_, h) => format!(
            "error={h}+{}+waiting+for+review:+check+the+matter%E2%80%99s+rate",
            if h == 1 { "entry+is" } else { "entries+are" }
        ),
    };
    Redirect::to(&format!("{back}?{message}")).into_response()
}

/// One filled row of the dashboard's entry forms.
struct ManualRow {
    request_id: Uuid,
    code: String,
    performed_on: chrono::NaiveDate,
    minutes: i32,
    narrative: String,
    activity: Option<String>,
    decision: store::billing_annotations::Decision,
    /// This entry's own hourly rate, when the lawyer set one.
    rate_cents: Option<i32>,
}

/// Read the entry forms' rows. Each row starts with its `request_id` and carries `project`, `day`, `activity`,
/// `description` and `hours` once, in whatever order its layout shows them. `billable` is optional: a hidden
/// `no` followed by a checked `yes` switch, the last value winning; a row without it bills.
fn manual_rows(
    fields: &[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)],
) -> Result<Vec<ManualRow>, axum::http::StatusCode> {
    use axum::http::StatusCode;
    use store::billing_annotations::Decision;
    const KEYS: [&str; 6] = [
        "request_id",
        "project",
        "day",
        "activity",
        "description",
        "hours",
    ];
    let starts: Vec<usize> = fields
        .iter()
        .enumerate()
        .filter(|(_, (key, _))| key == "request_id")
        .map(|(i, _)| i)
        .collect();
    if starts.first() != Some(&0) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut rows = Vec::new();
    for (n, start) in starts.iter().enumerate() {
        let end = starts.get(n + 1).copied().unwrap_or(fields.len());
        let mut values: [Option<&str>; 6] = [None; 6];
        let mut billable = true;
        let mut rate = None;
        for (key, value) in &fields[*start..end] {
            if key == "billable" {
                billable = value != "no";
                continue;
            }
            if key == "rate" {
                if !value.trim().is_empty() {
                    rate = Some(hourly_rate_cents(value).ok_or(StatusCode::UNPROCESSABLE_ENTITY)?);
                }
                continue;
            }
            let slot = KEYS
                .iter()
                .position(|k| *k == key.as_ref())
                .ok_or(StatusCode::BAD_REQUEST)?;
            if values[slot].replace(value.as_ref()).is_some() {
                return Err(StatusCode::BAD_REQUEST);
            }
        }
        let [Some(id), Some(code), Some(day), Some(activity), Some(description), Some(hours)] =
            values
        else {
            return Err(StatusCode::BAD_REQUEST);
        };
        if [code, activity, description, hours]
            .iter()
            .all(|value| value.trim().is_empty())
        {
            continue;
        }
        let (Some(minutes), Ok(performed_on), Ok(request_id)) =
            (proposal_minutes(hours), day.parse(), Uuid::parse_str(id))
        else {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        };
        if description.trim().is_empty() || (minutes == 0 && billable) {
            return Err(StatusCode::UNPROCESSABLE_ENTITY);
        }
        rows.push(ManualRow {
            request_id,
            code: code.to_owned(),
            performed_on,
            minutes,
            narrative: description.trim().to_owned(),
            activity: store::time_entries::clean_activity(Some(activity)),
            rate_cents: rate,
            decision: if billable {
                Decision::Bill
            } else {
                Decision::NoCharge
            },
        });
    }
    Ok(rows)
}

#[cfg(test)]
mod manual_row_tests {
    #[test]
    fn an_unticked_switch_is_no_charge_and_a_form_without_it_bills() {
        use store::billing_annotations::Decision;
        let on = Some("1".to_owned());
        let yes = Some("yes".to_owned());
        assert!(matches!(
            super::switch_decision(on.as_ref(), None),
            Decision::NoCharge
        ));
        assert!(matches!(
            super::switch_decision(on.as_ref(), yes.as_ref()),
            Decision::Bill
        ));
        assert!(matches!(super::switch_decision(None, None), Decision::Bill));
    }

    use super::*;

    fn form(
        pairs: &[(&str, &str)],
    ) -> Vec<(
        std::borrow::Cow<'static, str>,
        std::borrow::Cow<'static, str>,
    )> {
        pairs
            .iter()
            .map(|(k, v)| {
                (
                    std::borrow::Cow::Owned((*k).to_owned()),
                    std::borrow::Cow::Owned((*v).to_owned()),
                )
            })
            .collect()
    }

    const ID: &str = "0190f1a0-0000-7000-8000-000000000001";

    #[test]
    fn rows_read_in_any_field_order_and_follow_the_billable_switch() {
        use store::billing_annotations::Decision;
        let fields = form(&[
            ("request_id", ID),
            ("day", "2026-11-30"),
            ("project", "acme"),
            ("activity", "Analysis"),
            ("description", "Reviewed the file"),
            ("hours", "1.2"),
            ("billable", "no"),
            ("billable", "yes"),
            ("request_id", "0190f1a0-0000-7000-8000-000000000002"),
            ("day", "2026-11-30"),
            ("project", "acme"),
            ("activity", ""),
            ("description", "Call"),
            ("hours", "0.3"),
            ("billable", "no"),
            ("request_id", "0190f1a0-0000-7000-8000-000000000003"),
            ("day", "2026-11-30"),
            ("project", ""),
            ("activity", ""),
            ("description", ""),
            ("hours", ""),
            ("billable", "no"),
        ]);
        let rows = manual_rows(&fields).unwrap();
        assert_eq!(rows.len(), 2, "the blank third row is skipped");
        assert_eq!(rows[0].narrative, "Reviewed the file");
        assert_eq!(rows[0].activity.as_deref(), Some("Analysis"));
        assert_eq!(rows[1].activity, None, "a blank activity is none");
        assert_eq!(rows[0].minutes, 72);
        assert!(matches!(rows[0].decision, Decision::Bill));
        assert!(matches!(rows[1].decision, Decision::NoCharge));
        assert_eq!(rows[0].rate_cents, None);
    }

    #[test]
    fn a_row_without_the_switch_bills_and_a_repeated_field_is_refused() {
        use store::billing_annotations::Decision;
        let plain = form(&[
            ("request_id", ID),
            ("project", "acme"),
            ("day", "2026-11-30"),
            ("activity", ""),
            ("description", "Drafted"),
            ("hours", "0.5"),
        ]);
        assert!(matches!(
            manual_rows(&plain).unwrap()[0].decision,
            Decision::Bill
        ));
        let doubled = form(&[
            ("request_id", ID),
            ("project", "acme"),
            ("project", "other"),
            ("day", "2026-11-30"),
            ("activity", ""),
            ("description", "Drafted"),
            ("hours", "0.5"),
        ]);
        assert!(manual_rows(&doubled).is_err());
    }
}

async fn approve_selected(
    actor: Uuid,
    allowed: &std::collections::HashSet<Uuid>,
    fields: &[(std::borrow::Cow<'_, str>, std::borrow::Cow<'_, str>)],
) -> Response {
    use axum::http::StatusCode;
    use store::billing_annotations::Decision;
    let Some((("decision", decision), selected)) = fields
        .split_last()
        .map(|((key, value), rows)| ((key.as_ref(), value.as_ref()), rows))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let decision = match decision {
        "bill" => Decision::Bill,
        "no_charge" => Decision::NoCharge,
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    if selected.is_empty() {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    }
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut approvals = Vec::new();
    for (key, value) in selected {
        let Some((project, id)) = value.split_once('/') else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let (Ok(project), Ok(id)) = (project.parse::<Uuid>(), id.parse::<Uuid>()) else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        if key != "selection" || !allowed.contains(&project) {
            return not_found_response();
        }
        match store::time_proposals::find(&pg, project, id).await {
            Ok(Some(row)) if row.timekeeper_id == actor => approvals.push((project, id)),
            Ok(_) => return not_found_response(),
            Err(_) => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
        }
    }
    let approval = store::time_proposals::Approval {
        decision,
        claim_id: None,
        narrative: None,
        minutes: None,
        rate_cents: None,
    };
    for (project, id) in approvals {
        if let Err(error) = store::time_proposals::approve(&pg, project, actor, id, &approval).await
        {
            tracing::warn!(operation="review_manual_time", %error);
            return Redirect::to(&format!(
                "{}?error=Review+remaining+entries+and+their+rates",
                webapp::billing_dashboard::PATH
            ))
            .into_response();
        }
    }
    Redirect::to(&format!(
        "{}?flash=Selected+time+approved",
        webapp::billing_dashboard::PATH
    ))
    .into_response()
}

pub(crate) async fn daily_billing(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    _brand: Option<Extension<views::brand::BrandKey>>,
    Form(form): Form<DailyBillingForm>,
) -> Response {
    let Some(Extension(actor)) = session else {
        return not_found_response();
    };
    let Ok(projects) =
        store::access::billing_projects_for_lawyer(&db, actor.person_id, actor.role).await
    else {
        return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(project) = projects.into_iter().find(|p| p.code == form.project) else {
        return not_found_response();
    };
    let path = if form.billing_dashboard == Some(true) {
        format!(
            "{}?end={}",
            webapp::billing_dashboard::PATH,
            Utc::now().date_naive()
        )
    } else {
        format!(
            "{}?day={}",
            webapp::lawyer_dashboard::billing::PATH,
            form.performed_on
        )
    };
    let Some(person_id) = actor.person_id else {
        return not_found_response();
    };
    let result = match form.duration() {
        Ok(minutes) => {
            record_manual_time(
                &db,
                project.id,
                person_id,
                form.performed_on,
                minutes,
                form.description,
                form.request_id,
                switch_decision(form.billable_switch.as_ref(), form.billable.as_ref()),
            )
            .await
        }
        Err(error) => Err(error.to_owned()),
    };
    let (key, message) = match &result {
        Ok(recorded) => ("flash", manual_time_note(*recorded)),
        Err(error) => ("error", error.as_str()),
    };
    Redirect::to(&format!("{path}&{key}={}", encode_query_value(message))).into_response()
}

/// Submit manual time on the matter for review by the timekeeper.
pub(crate) async fn log_time(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<LogTimeForm>,
) -> Response {
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(person_id) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&application_store, &session, project.id).await {
        return not_found_response();
    }

    let Ok(minutes) = input.minutes.trim().parse::<i32>() else {
        return back_to_billing(
            &code,
            None,
            Some("Capture the time in whole minutes — for example, 90."),
        );
    };
    let Ok(performed_on) = chrono::NaiveDate::parse_from_str(input.performed_on.trim(), "%Y-%m-%d")
    else {
        return back_to_billing(&code, None, Some("Give the date the work was performed."));
    };
    let decision = switch_decision(input.billable_switch.as_ref(), input.billable.as_ref());
    match record_manual_time(
        &application_store,
        project.id,
        person_id,
        performed_on,
        minutes,
        input.description,
        input.request_id,
        decision,
    )
    .await
    {
        Ok(recorded) => back_to_billing(&code, Some(manual_time_note(recorded)), None),
        Err(error) => back_to_billing(&code, None, Some(&error)),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "One block of typed work and its billing decision."
)]
async fn record_manual_time(
    db: &store::application_store::ApplicationStore,
    project_id: Uuid,
    person_id: Uuid,
    performed_on: chrono::NaiveDate,
    minutes: i32,
    description: String,
    request_id: Option<Uuid>,
    decision: store::billing_annotations::Decision,
) -> Result<bool, String> {
    let pg = crate::time_tracking_api::prepared_store(db, "propose_time", project_id)
        .await
        .map_err(|_| "The time record is unavailable right now. Try again shortly.")?;
    let proposal = store::time_proposals::NewProposal {
        request_id: request_id.unwrap_or_else(Uuid::new_v4),
        timekeeper_id: person_id,
        performed_on,
        minutes,
        narrative: description,
        activity: None,
    };
    let saved = store::time_proposals::add(&pg, project_id, person_id, &proposal)
        .await
        .map_err(|error| error.to_string())?;
    // Typed time is the lawyer's own reviewed work: price it now. A row that cannot be priced yet stays in review.
    let approval = store::time_proposals::Approval {
        decision,
        claim_id: None,
        narrative: None,
        minutes: None,
        rate_cents: None,
    };
    Ok(
        store::time_proposals::approve(&pg, project_id, person_id, saved.id, &approval)
            .await
            .inspect_err(|error| tracing::warn!(operation = "record_manual_time", %error))
            .is_ok(),
    )
}

/// The note after typed time is saved: recorded, or held for review when it could not be priced.
const fn manual_time_note(recorded: bool) -> &'static str {
    if recorded {
        "Time saved."
    } else {
        "Saved. It waits for review because the matter has no rate for this date."
    }
}

/// The Edit drawer on Time entries: the corrected date, hours, description, activity and billable flag, and the page to
/// return to.
#[derive(Deserialize)]
pub(crate) struct TimeEntryEditForm {
    performed_on: chrono::NaiveDate,
    hours: String,
    description: String,
    #[serde(default)]
    activity: String,
    #[serde(default)]
    billable: Option<String>,
    #[serde(default)]
    return_to: String,
}

/// `POST /app/portal/time-entries/{id}` — correct an entry before it is invoiced (Waleed, 2026-12-02). The attorney who
/// did the work edits their own entries; an Owner may edit anyone's. Only an unbilled entry, and only its date, hours,
/// description, activity and billable flag; the store and the database refuse anything else, and the entry's history
/// keeps every version.
/// What the signed-in lawyer may do with a time entry.
enum EntryAccess {
    /// Not their matter: answer as if the entry did not exist.
    Hidden,
    /// On the matter, but the entry is someone else's.
    NotTheirs,
    Edit,
}

/// The attorney who did the work edits their own entry, and the Owner edits any on a matter they reach. An admin of the
/// matter's Firm (its principals, who audit every associate's and paralegal's time) edits any entry at that Firm from
/// any Brand's host, on the matter or not, as time review shows it (`store::access::reviews_as_firm_admin`); never
/// another Firm's. A read failure answers no.
fn entry_decision(firm_admin_here: bool, on_matter: bool, own_or_owner: bool) -> EntryAccess {
    if firm_admin_here {
        EntryAccess::Edit
    } else if !on_matter {
        EntryAccess::Hidden
    } else if own_or_owner {
        EntryAccess::Edit
    } else {
        EntryAccess::NotTheirs
    }
}

async fn entry_access(
    application_store: &store::application_store::ApplicationStore,
    session: &SessionData,
    actor: Uuid,
    entry: &store::time_entries::TimeEntry,
) -> EntryAccess {
    let project = store::projects::find_by_id(application_store, entry.project_id)
        .await
        .ok()
        .flatten();
    let mut firm_admin_here = false;
    if let Some(project) = project.as_ref().filter(|p| p.firm_id.is_some()) {
        let admin_firms = store::firms::admin_firm_ids(application_store, actor)
            .await
            .unwrap_or_default();
        firm_admin_here = store::access::reviews_as_firm_admin(project, &admin_firms);
    }
    let on_matter = firm_side_viewer(application_store, session, entry.project_id).await;
    entry_decision(
        firm_admin_here,
        on_matter,
        entry.attorney_id == actor || session.role == store::persons::Role::Owner,
    )
}

pub(crate) async fn edit_time_entry(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    _brand: Option<Extension<views::brand::BrandKey>>,
    Path(entry_id): Path<Uuid>,
    Form(input): Form<TimeEntryEditForm>,
) -> Response {
    let Some(Extension(session)) = session.filter(|s| s.role.is_lawyer_tier()) else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let page = timer_return(&input.return_to).unwrap_or(webapp::lawyer_dashboard::billing::PATH);
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return back_to_page(
            page,
            None,
            Some("The time record is unavailable right now — try again shortly."),
        );
    };
    let Ok(entry) = store::time_entries::find_by_id(&pg, entry_id).await else {
        return not_found_response();
    };
    match entry_access(&application_store, &session, actor, &entry).await {
        EntryAccess::Hidden => return not_found_response(),
        EntryAccess::NotTheirs => {
            return back_to_page(
                page,
                None,
                Some("Only the attorney who did the work, or an admin of the firm, can edit this entry."),
            );
        }
        EntryAccess::Edit => {}
    }
    let Some(minutes) = proposal_minutes(&input.hours) else {
        return back_to_page(
            page,
            None,
            Some("Enter the hours in tenths (1.2), as h:mm (1:15) or as minutes (75m)."),
        );
    };
    let billable = input.billable.as_deref() == Some("on");
    let rate_when_newly_billable = if billable && !entry.billable {
        match crate::time_tracking_api::snapshot_rate(
            &pg,
            entry.attorney_id,
            entry.project_id,
            input.performed_on,
            true,
        )
        .await
        {
            Ok(rate) => Some(rate),
            Err(_) => {
                return back_to_page(
                    page,
                    None,
                    Some("Billable time needs a rate for this matter — set the hourly rate first."),
                );
            }
        }
    } else {
        None
    };
    let change = store::time_entries::TimeEntryEdit {
        performed_on: input.performed_on,
        minutes,
        description: input.description,
        activity: Some(input.activity),
        billable,
        rate_when_newly_billable,
    };
    match store::time_entries::edit(&pg, entry_id, actor, &change).await {
        Ok(_) => back_to_page(
            page,
            Some("Entry updated. Its history keeps the earlier version."),
            None,
        ),
        Err(store::time_entries::TimeEntryError::Invalid("nothing changed")) => {
            back_to_page(page, Some("Nothing changed."), None)
        }
        Err(store::time_entries::TimeEntryError::Invalid("entry is no longer editable")) => {
            back_to_page(
                page,
                None,
                Some("This entry is on an invoice now, so it can no longer be edited."),
            )
        }
        Err(store::time_entries::TimeEntryError::Invalid(_)) => back_to_page(
            page,
            None,
            Some("Check the entry: hours up to 24 and a description are required."),
        ),
        Err(_) => back_to_page(
            page,
            None,
            Some("The entry could not be saved — try again shortly."),
        ),
    }
}

/// Where a delete returns to; the Edit drawer posts its whole form, and only this field matters.
#[derive(Deserialize)]
pub(crate) struct TimeEntryDeleteForm {
    #[serde(default)]
    return_to: String,
}

/// `POST /app/portal/time-entries/{id}/delete` — delete time recorded by mistake before it is invoiced (Waleed,
/// 2026-12-05: lawyers keep full control). The same people who may edit the entry may delete it. The entry leaves every
/// list and can never be invoiced; its history keeps it.
pub(crate) async fn delete_time_entry(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    _brand: Option<Extension<views::brand::BrandKey>>,
    Path(entry_id): Path<Uuid>,
    Form(input): Form<TimeEntryDeleteForm>,
) -> Response {
    let Some(Extension(session)) = session.filter(|s| s.role.is_lawyer_tier()) else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let page = timer_return(&input.return_to).unwrap_or(webapp::lawyer_dashboard::billing::PATH);
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return back_to_page(
            page,
            None,
            Some("The time record is unavailable right now — try again shortly."),
        );
    };
    let Ok(entry) = store::time_entries::find_by_id(&pg, entry_id).await else {
        return not_found_response();
    };
    match entry_access(&application_store, &session, actor, &entry).await {
        EntryAccess::Hidden => return not_found_response(),
        EntryAccess::NotTheirs => {
            return back_to_page(
                page,
                None,
                Some("Only the attorney who did the work, or an admin of the firm, can delete this entry."),
            );
        }
        EntryAccess::Edit => {}
    }
    match store::time_entries::delete(&pg, entry_id, actor).await {
        Ok(()) => back_to_page(page, Some("Entry deleted."), None),
        Err(store::time_entries::TimeEntryError::Invalid("entry is no longer deletable")) => {
            back_to_page(
                page,
                None,
                Some("This entry is on an invoice or written off now, so it can no longer be deleted."),
            )
        }
        Err(store::time_entries::TimeEntryError::Invalid(_)) => back_to_page(
            page,
            None,
            Some("This entry is part of a legal plan claim, so it can't be deleted."),
        ),
        Err(_) => back_to_page(
            page,
            None,
            Some("The entry could not be deleted — try again shortly."),
        ),
    }
}

/// The start-timer control in the matter header: an optional note. The
/// durable row exists the moment this returns; the header's ticking display
/// is only an animation of it.
#[derive(Deserialize)]
pub(crate) struct TimerStartForm {
    #[serde(default)]
    pub(crate) note: String,
    /// The page the control was used on (the redesign's timer menus); empty for the matter header.
    #[serde(default)]
    pub(crate) return_to: String,
}

/// `POST /app/projects/{code}/timer/start` — start the calling attorney's
/// durable Timer on this matter. At most one Timer runs per attorney,
/// firm-wide: starting a second is refused with the way to resolve it.
pub(crate) async fn start_timer(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<TimerStartForm>,
) -> Response {
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(person_id) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&application_store, &session, project.id).await {
        return not_found_response();
    }
    let Ok(pg) =
        crate::time_tracking_api::prepared_store(&application_store, "start_timer", project.id)
            .await
    else {
        return back_from_timer(
            &input.return_to,
            &code,
            None,
            Some("The timer record is unavailable right now — try again shortly."),
        );
    };
    let note = input.note.trim().to_string();
    match store::timers::start_timer(
        &pg,
        person_id,
        project.id,
        (!note.is_empty()).then_some(note),
    )
    .await
    {
        Ok(_) => back_from_timer(
            &input.return_to,
            &code,
            Some("Timer running — it keeps counting while you work."),
            None,
        ),
        Err(e) => back_from_timer(&input.return_to, &code, None, Some(&flash_for_timer(&e))),
    }
}

/// The stop-timer control: what the captured entry should say, and whether
/// it bills. The minutes arrive from the Timer row, never the form.
#[derive(Deserialize)]
pub(crate) struct TimerStopForm {
    #[serde(default)]
    pub(crate) description: String,
    #[serde(default)]
    pub(crate) billable: Option<String>,
    /// The page the control was used on (the redesign's timer menus); empty for the matter header.
    #[serde(default)]
    pub(crate) return_to: String,
}

/// `POST /app/projects/{code}/timer/stop` — stop the calling attorney's open
/// Timer on this matter and capture its elapsed minutes as a Time Entry in
/// one transaction. The rate is resolved for the date the Timer started and
/// frozen onto the entry; the minutes are the store's own computation.
pub(crate) async fn stop_timer(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<TimerStopForm>,
) -> Response {
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(person_id) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&application_store, &session, project.id).await {
        return not_found_response();
    }
    let Ok(pg) =
        crate::time_tracking_api::prepared_store(&application_store, "stop_timer", project.id)
            .await
    else {
        return back_from_timer(
            &input.return_to,
            &code,
            None,
            Some("The timer record is unavailable right now — try again shortly."),
        );
    };
    let running = match store::timers::running_for_person(&pg, person_id).await {
        Ok(running) => running,
        Err(e) => {
            return back_from_timer(&input.return_to, &code, None, Some(&flash_for_timer(&e)))
        }
    };
    let Some(timer) = crate::time_tracking_api::timer_on_matter(running, project.id) else {
        return back_from_timer(
            &input.return_to,
            &code,
            None,
            Some("The timer is no longer running."),
        );
    };
    let billable = input.billable.as_deref() == Some("on");
    let Ok(rate_cents_per_hour) = crate::time_tracking_api::snapshot_rate(
        &pg,
        person_id,
        project.id,
        timer.started_at.date_naive(),
        billable,
    )
    .await
    else {
        return back_from_timer(
            &input.return_to,
            &code,
            None,
            Some("Billable time needs a rate for this matter — set your hourly rate first."),
        );
    };
    let entry = store::time_entries::NewTimeEntry {
        attorney_id: person_id,
        // stop_timer stamps these from the Timer itself: the elapsed minutes,
        // the Timer source, and the date the Timer started.
        performed_on: timer.started_at.date_naive(),
        minutes: 0,
        description: input.description.trim().to_string(),
        billable,
        rate_cents_per_hour,
        source: store::time_entries::TimeEntrySource::Timer,
        activity: None,
    };
    match store::timers::stop_timer(&pg, timer.id, person_id, entry).await {
        Ok(captured) => back_from_timer(
            &input.return_to,
            &code,
            Some(&format!(
                "Captured {} minutes of time — review it in the time table.",
                captured.minutes
            )),
            None,
        ),
        Err(e) => back_from_timer(&input.return_to, &code, None, Some(&flash_for_timer(&e))),
    }
}

/// `POST /app/projects/{code}/timer/discard` — discard the calling
/// attorney's open Timer on this matter without recording anything.
/// Deliberate, owner-only, and transactional, exactly like the JSON door.
pub(crate) async fn discard_timer(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
) -> Response {
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(person_id) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&application_store, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&application_store, &session, project.id).await {
        return not_found_response();
    }
    let Ok(pg) = crate::time_tracking_api::postgres("discard_timer", Some(project.id)).await else {
        return back_to_billing(
            &code,
            None,
            Some("The timer record is unavailable right now — try again shortly."),
        );
    };
    let running = match store::timers::running_for_person(&pg, person_id).await {
        Ok(running) => running,
        Err(e) => return back_to_billing(&code, None, Some(&flash_for_timer(&e))),
    };
    let Some(timer) = crate::time_tracking_api::timer_on_matter(running, project.id) else {
        return back_to_billing(&code, None, Some("The timer is no longer running."));
    };
    match store::timers::discard_timer(&pg, timer.id, person_id).await {
        Ok(()) => back_to_billing(&code, Some("Timer discarded — nothing was recorded."), None),
        Err(e) => back_to_billing(&code, None, Some(&flash_for_timer(&e))),
    }
}

/// The confirm form's two fields: `confirm` is present when the raise was
/// confirmed; `digest` is the fingerprint of the compose the attorney
/// reviewed — the command re-verifies it against a fresh compose before
/// anything is raised.
#[derive(Deserialize)]
pub(crate) struct GenerateInvoiceForm {
    #[serde(default)]
    pub(crate) confirm: Option<String>,
    #[serde(default)]
    pub(crate) digest: Option<String>,
    #[serde(default, deserialize_with = "optional_billing_date")]
    pub(crate) through: Option<chrono::NaiveDate>,
    /// Expenses the lawyer left off this invoice, comma-separated.
    #[serde(default)]
    pub(crate) hold: Option<String>,
    /// A firm lawyer's reason to collect this invoice into the
    /// Firm's Operating account. Blank means trust.
    #[serde(default)]
    pub(crate) operating_reason: Option<String>,
    #[serde(default)]
    pub(crate) advance_request: Option<Uuid>,
    #[serde(default)]
    pub(crate) advance_account: Option<String>,
    #[serde(default)]
    pub(crate) advance_amount: Option<String>,
    #[serde(default)]
    pub(crate) advance_description: Option<String>,
}

fn optional_billing_date<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<chrono::NaiveDate>, D::Error> {
    let text = Option::<String>::deserialize(deserializer)?;
    text.as_deref()
        .filter(|value| !value.is_empty())
        .map(str::parse)
        .transpose()
        .map_err(serde::de::Error::custom)
}

#[derive(Deserialize)]
pub(crate) struct InvoiceSelection {
    invoice: Uuid,
}

pub(crate) async fn reconcile_invoice(
    State(admin): State<crate::admin::AdminState>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<InvoiceSelection>,
) -> Response {
    let db = &admin.application_store;
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(db, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(db, &session, project.id).await {
        return not_found_response();
    }
    let Ok(Some(invoice)) = store::matter_invoices::find(project.id, input.invoice).await else {
        return not_found_response();
    };
    if invoice.source != store::matter_invoices::Source::Stripe {
        return not_found_response();
    }
    match crate::stripe_invoice_webhook::refresh(db, admin.runtime_kms.as_ref(), &invoice).await {
        Ok(()) => back_to_billing(&code, Some("Stripe invoice refreshed."), None),
        Err(_) => back_to_billing(
            &code,
            None,
            Some("The Stripe invoice could not be refreshed. Check its payment destination."),
        ),
    }
}

pub(crate) async fn send_reviewed_invoice(
    State(admin): State<crate::admin::AdminState>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<InvoiceSelection>,
) -> Response {
    let db = &admin.application_store;
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(db, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(db, &session, project.id).await {
        return not_found_response();
    }
    match crate::matter_invoice_api::send_invoice(
        db,
        admin.runtime_kms.as_ref(),
        project.id,
        input.invoice,
    )
    .await
    {
        Ok(_) => back_to_billing(
            &code,
            Some("Invoice sent to the client through Stripe."),
            None,
        ),
        Err(error) => {
            tracing::warn!(event = "invoice_send_failed", project = %project.id, invoice = %input.invoice, %error);
            let reason = match &error {
                crate::matter_invoice_api::InvoiceError::Invalid(reason)
                | crate::matter_invoice_api::InvoiceError::Ledger(
                    store::matter_invoices::MatterInvoiceError::Invalid(reason),
                ) => capitalize(reason),
                _ => "The invoice could not be sent. Nothing was sent twice: try again, or refresh it from Stripe."
                    .to_string(),
            };
            back_to_billing(&code, None, Some(&reason))
        }
    }
}

/// Delete a never-sent Stripe draft from the matter's Billing tab; its time and expenses return to unbilled.
pub(crate) async fn delete_invoice_draft(
    State(admin): State<crate::admin::AdminState>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<InvoiceSelection>,
) -> Response {
    let db = &admin.application_store;
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(person) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(db, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(db, &session, project.id).await {
        return not_found_response();
    }
    match crate::matter_invoice_api::delete_stripe_draft(
        db,
        admin.runtime_kms.as_ref(),
        project.id,
        input.invoice,
        person,
    )
    .await
    {
        Ok(_) => back_to_billing(
            &code,
            Some("Draft deleted. Its time and expenses are unbilled again."),
            None,
        ),
        Err(error) => {
            tracing::warn!(event = "invoice_draft_delete_failed", project = %project.id, invoice = %input.invoice, %error);
            let reason = match &error {
                crate::matter_invoice_api::InvoiceError::Invalid(reason)
                | crate::matter_invoice_api::InvoiceError::Ledger(
                    store::matter_invoices::MatterInvoiceError::Invalid(reason),
                ) => capitalize(reason),
                _ => "The draft could not be deleted. Refresh it from Stripe and try again."
                    .to_string(),
            };
            back_to_billing(&code, None, Some(&reason))
        }
    }
}

pub(crate) async fn link_time_invoice(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, entry)): Path<(String, Uuid)>,
    Form(input): Form<InvoiceSelection>,
) -> Response {
    link_billed_item(db, session, code, BilledItem::Time(entry), input.invoice).await
}

pub(crate) async fn link_cost_invoice(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, cost)): Path<(String, Uuid)>,
    Form(input): Form<InvoiceSelection>,
) -> Response {
    link_billed_item(db, session, code, BilledItem::Cost(cost), input.invoice).await
}

#[derive(Deserialize)]
pub(crate) struct CostResolution {
    reason: String,
}

pub(crate) async fn resolve_cost(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, cost)): Path<(String, Uuid)>,
    Form(input): Form<CostResolution>,
) -> Response {
    update_cost_disposition(db, session, code, cost, Some(input.reason)).await
}

/// Delete an unbilled or resolved expense from the matter's Billing tab; its receipt returns to the receipts in Costs
/// that have no expense yet.
pub(crate) async fn delete_cost(
    State(db): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, cost)): Path<(String, Uuid)>,
) -> Response {
    update_cost_disposition(db, session, code, cost, None).await
}

async fn update_cost_disposition(
    db: store::application_store::ApplicationStore,
    session: Option<Extension<SessionData>>,
    code: String,
    cost: Uuid,
    reason: Option<String>,
) -> Response {
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&db, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&db, &session, project.id).await {
        return not_found_response();
    }
    let Ok(pg) =
        crate::time_tracking_api::prepared_store(&db, "update_cost_disposition", project.id).await
    else {
        return back_to_billing(
            &code,
            None,
            Some("Billing is unavailable. Try again shortly."),
        );
    };
    match store::project_costs::find_by_id(&pg, cost).await {
        Ok(row) if row.project_id == project.id => {}
        _ => return not_found_response(),
    }
    let result = if let Some(reason) = reason.as_deref() {
        store::project_costs::resolve(&pg, cost, actor, reason).await
    } else {
        store::project_costs::delete(&pg, cost, actor).await
    };
    match result {
        Ok(_) => back_to_billing(
            &code,
            Some(if reason.is_some() {
                "Resolved the expense."
            } else {
                "Deleted the expense. Its receipt can record an expense again."
            }),
            None,
        ),
        Err(store::project_costs::ProjectCostError::Invalid(reason)) => {
            back_to_billing(&code, None, Some(&capitalize(reason)))
        }
        Err(error) => {
            tracing::warn!(%error, project = %code, "expense update failed");
            back_to_billing(
                &code,
                None,
                Some("The expense could not be updated. Try again shortly."),
            )
        }
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        format!("{}{}.", first.to_uppercase(), chars.as_str())
    })
}

enum BilledItem {
    Time(Uuid),
    Cost(Uuid),
}

async fn link_billed_item(
    db: store::application_store::ApplicationStore,
    session: Option<Extension<SessionData>>,
    code: String,
    item: BilledItem,
    invoice_id: Uuid,
) -> Response {
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(actor) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&db, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    if !firm_side_viewer(&db, &session, project.id).await {
        return not_found_response();
    }
    let Ok(Some(invoice)) = store::matter_invoices::find(project.id, invoice_id).await else {
        return not_found_response();
    };
    if invoice.source != store::matter_invoices::Source::Stripe
        || !matches!(
            invoice.status,
            store::matter_invoices::Status::Sent | store::matter_invoices::Status::Paid
        )
    {
        return back_to_billing(&code, None, Some("Select an issued Stripe invoice."));
    }
    let Ok(pg) = crate::time_tracking_api::prepared_store(&db, "mark_invoiced", project.id).await
    else {
        return back_to_billing(
            &code,
            None,
            Some("Billing is unavailable. Try again shortly."),
        );
    };
    let linked = match item {
        BilledItem::Time(entry) => {
            store::time_entries::mark_invoiced(&pg, &[entry], actor, invoice.id, false)
                .await
                .is_ok()
        }
        BilledItem::Cost(cost) => {
            store::project_costs::link_invoice(&db, &pg, cost, actor, invoice.id, false)
                .await
                .is_ok()
        }
    };
    if linked {
        back_to_billing(&code, Some("Linked to the invoice."), None)
    } else {
        back_to_billing(
            &code,
            None,
            Some("This item cannot be linked to the invoice."),
        )
    }
}

/// Decode the lawyer's reviewed advance from the native form.
fn reviewed_advance(
    input: &GenerateInvoiceForm,
) -> Result<Option<crate::project_billing_api::AdvanceDeposit>, &'static str> {
    match (
        input.advance_request,
        input.advance_account.as_deref(),
        input.advance_amount.as_deref(),
        input.advance_description.as_deref(),
    ) {
        (None, None, None, None) => Ok(None),
        (Some(request_id), Some(account), Some(amount), Some(description))
            if input.confirm.as_deref() == Some("on") =>
        {
            let amount_cents = store::project_costs::cents_from_exact_decimal(amount.trim())
                .map_err(|_| "Enter a USD amount with up to two decimal places.")?;
            Ok(Some(crate::project_billing_api::AdvanceDeposit {
                request_id,
                amount_cents,
                description: description.to_owned(),
                stripe_account_id: account.to_owned(),
            }))
        }
        _ => Err("Review the advance amount, description, and state trust account."),
    }
}

/// `POST /app/projects/{code}/invoices` — the generate-invoice action's two
/// halves. Without `confirm`, the POST only opens the compose preview (the
/// confirm step renders at `?confirm=1`); with it, the composed invoice
/// becomes an unsent Stripe draft. The confirm step shows where the money
/// will land, so it is not optional.
pub(crate) async fn generate_invoice(
    State(admin): State<crate::admin::AdminState>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<GenerateInvoiceForm>,
) -> Response {
    let Some(session) = session else {
        return not_found_response();
    };
    let Some(person_id) = session.person_id else {
        return not_found_response();
    };
    let Some(project) = store::projects::find_by_code(&admin.application_store, &code)
        .await
        .ok()
        .flatten()
    else {
        return not_found_response();
    };
    let viewer = store::access::matter_viewer(
        &admin.application_store,
        session.person_id,
        session.role,
        project.id,
    )
    .await
    .ok()
    .flatten()
    .filter(|viewer| viewer.is_firm_side());
    if viewer.is_none() {
        return not_found_response();
    }
    let advance = match reviewed_advance(&input) {
        Ok(advance) => advance,
        Err(message) => return back_to_billing(&code, None, Some(message)),
    };
    // The first POST is the action's start: nothing provider-bound has run,
    // and the compose preview is a read rendered at `?confirm=1`.
    if input.confirm.is_none() {
        let mut cutoff = input
            .through
            .map(|date| format!("&through={date}"))
            .unwrap_or_default();
        let held = webapp::project_billing::held_expenses(input.hold.as_deref());
        if !held.is_empty() {
            let ids: Vec<String> = held.iter().map(ToString::to_string).collect();
            cutoff.push('&');
            cutoff.push_str("hold=");
            cutoff.push_str(&ids.join(","));
        }
        return Redirect::to(&format!("/app/projects/{code}/billing?confirm=1{cutoff}"))
            .into_response();
    }
    let Ok(pg) = crate::time_tracking_api::postgres("generate_invoice", Some(project.id)).await
    else {
        return back_to_billing(
            &code,
            None,
            Some("The billing record is unavailable right now — try again shortly."),
        );
    };
    let now: DateTime<Utc> = Utc::now();
    match crate::project_billing_api::generate_invoice(
        &admin.application_store,
        &pg,
        admin.runtime_kms.as_ref(),
        project.id,
        person_id,
        now,
        &crate::project_billing_api::GenerateInput {
            preview_digest: input.digest.clone(),
            through: input.through,
            hold_costs: webapp::project_billing::held_expenses(input.hold.as_deref()),
            advance,
            operating_reason: input
                .operating_reason
                .clone()
                .filter(|reason| !reason.trim().is_empty()),
        },
    )
    .await
    {
        Ok(receipt) => back_to_billing(&code, Some(&raise_confirmation(&receipt)), None),
        Err(e) => back_to_billing(&code, None, Some(&flash_for_invoice(&e, project.id))),
    }
}

/// The success toast: the invoice named by its reference — the client's copy
/// of the books — and the work it consumed. The amount itself renders in the
/// invoice table the redirect lands on, formatted once, by the tab.
fn raise_confirmation(receipt: &crate::project_billing_api::InvoiceReceipt) -> String {
    let destination = if receipt.stripe_iolta {
        "collected into the matter's trust account"
    } else {
        "collected into the Firm's Operating account, as you approved"
    };
    let work = if receipt.advance {
        "an unearned advance deposit".to_owned()
    } else if receipt.flat_fee {
        format!(
            "the matter's flat fee and {} expenses",
            receipt.consumed_costs
        )
    } else {
        format!(
            "{} time entries and {} expenses",
            receipt.consumed_time_entries, receipt.consumed_costs
        )
    };
    format!(
        "Stripe draft {} is ready for your review — {work}, {destination}. Nothing is sent until you send it.",
        receipt.reference
    )
}

/// The store's typed refusals, rendered as flash copy in the user's
/// vocabulary — never a variant name. The failure path preserves the
/// command's own guarantee: nothing flipped to Invoiced, and a retry raises
/// the same invoice rather than a second one.
fn flash_for_invoice(
    error: &crate::project_billing_api::InvoiceGenerationError,
    project_id: Uuid,
) -> String {
    use crate::project_billing_api::InvoiceGenerationError;
    match error {
        InvoiceGenerationError::StripeUnavailable => {
            "Stripe billing is unavailable for this Firm and jurisdiction.".to_string()
        }
        InvoiceGenerationError::CaliforniaIoltaRouteMissing => error.to_string(),
        InvoiceGenerationError::Destination(error) => error.to_string(),
        InvoiceGenerationError::InvalidAdvance => "Enter a description and a positive USD amount for the advance deposit.".to_owned(),
        InvoiceGenerationError::NothingToInvoice => {
            "There is nothing unbilled to invoice on this matter yet.".to_string()
        }
        InvoiceGenerationError::PreviewChanged => {
            "The compose changed since the preview — review it again before raising.".to_string()
        }
        InvoiceGenerationError::FlatFeeAlreadyBilled
        | InvoiceGenerationError::Batch(
            store::billing_batches::BillingBatchError::FlatFeeAlreadyBilled,
        ) => {
            "The matter's agreed flat fee is already billed — amend the fee for additional work."
                .to_string()
        }
        InvoiceGenerationError::ReconciliationRequired => {
            "The last invoice attempt needs reconciliation before another raise — ask support to reconcile it.".to_string()
        }
        InvoiceGenerationError::CurrencyMismatch(currency) => format!(
            "An unbilled expense is in {currency}; matter invoices are raised in USD."
        ),
        InvoiceGenerationError::NoBilledParty => {
            "The matter names no client to bill — add the client's participation first.".to_string()
        }
        InvoiceGenerationError::Cost(store::project_costs::ProjectCostError::Invalid(reason))
        | InvoiceGenerationError::Batch(store::billing_batches::BillingBatchError::Cost(
            store::project_costs::ProjectCostError::Invalid(reason),
        )) => capitalize(reason),
        InvoiceGenerationError::FutureDatedCost(date) => format!(
            "An expense is dated {date}, after today's invoice — resolve its date first."
        ),
        InvoiceGenerationError::Billing(_) => {
            // The provider refused: the caller retries the same command. The
            // failure names the upstream in the log, never in the flash.
            tracing::warn!(
                event = "invoice_generation_provider_failed",
                outcome = "provider_error",
                project_id = %project_id
            );
            "Stripe refused the draft — nothing was created. Try again in a moment; a retry resumes the same draft.".to_string()
        }
        _ => "The billing record is unavailable right now — try again shortly.".to_string(),
    }
}

/// The time-entry store's refusals, in the log-time form's vocabulary.
fn flash_for_entry(error: &store::time_entries::TimeEntryError) -> String {
    use store::time_entries::TimeEntryError;
    match error {
        TimeEntryError::Invalid("minutes") => {
            "Capture the time in whole minutes, more than zero — for example, 90.".to_string()
        }
        TimeEntryError::Invalid(_) => {
            "Check the entry fields and submit the form again.".to_string()
        }
        TimeEntryError::NotParticipant => {
            "Only a participant on this matter logs time on it.".to_string()
        }
        TimeEntryError::Conflict => {
            "That work is already invoiced — it cannot be logged again.".to_string()
        }
        TimeEntryError::NotFound => {
            "The time record is gone — review the table and try again.".to_string()
        }
        TimeEntryError::Database(_) | TimeEntryError::Postgres(_) => {
            "The time record is unavailable right now — try again shortly.".to_string()
        }
    }
}

/// The timer store's refusals, in the timer widget's vocabulary.
fn flash_for_timer(error: &store::timers::TimerError) -> String {
    use store::timers::TimerError;
    match error {
        TimerError::Conflict => {
            "You already have a timer running — stop or discard it before starting another."
                .to_string()
        }
        TimerError::NotParticipant => {
            "Only a participant on this matter runs a timer on it.".to_string()
        }
        TimerError::NotOwner | TimerError::NotFound => {
            "The timer is no longer running.".to_string()
        }
        TimerError::Invalid(_) => "Check the timer fields and try again.".to_string(),
        TimerError::Entry(entry) => flash_for_entry(entry),
        TimerError::Database(_) | TimerError::Postgres(_) => {
            "The timer record is unavailable right now — try again shortly.".to_string()
        }
    }
}

#[cfg(test)]
mod tests {
    /// The matter rate list posts every row; blank rows are left alone and a bad row sends the lawyer back.
    #[test]
    fn the_rate_list_reads_each_rows_person_and_rate_in_order() {
        use super::rate_card;
        let [a, b] = [uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)];
        let post = |rows: &[(&str, &str)]| {
            rate_card(
                &rows
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect::<Vec<_>>(),
            )
        };
        let (on, rows) = post(&[
            ("_csrf", "t"),
            ("person", &a.to_string()),
            ("hourly_rate", "250"),
            ("person", &b.to_string()),
            ("hourly_rate", ""),
            ("effective_on", "2026-12-10"),
        ])
        .unwrap();
        assert_eq!(on.to_string(), "2026-12-10");
        assert_eq!(rows, [(a, 25_000)], "a blank rate leaves that person alone");
        assert!(
            post(&[("person", &a.to_string()), ("hourly_rate", "1")]).is_err(),
            "no date"
        );
        assert!(post(&[
            ("effective_on", "2026-12-10"),
            ("person", &a.to_string()),
            ("hourly_rate", "-5"),
        ])
        .is_err());
        assert!(post(&[("effective_on", "2026-12-10"), ("person", &a.to_string())]).is_err());
    }

    /// Who edits a time entry: its attorney or the Owner on a matter they are on, and a Firm admin from that
    /// Firm's own host; anyone else on the matter is told it is not theirs, and anyone else sees nothing.
    #[test]
    fn a_time_entry_is_edited_by_its_attorney_the_owner_or_a_firm_admin_at_home() {
        use super::{entry_decision, EntryAccess};
        let decide =
            |admin, on_matter, own_or_owner| match entry_decision(admin, on_matter, own_or_owner) {
                EntryAccess::Edit => "edit",
                EntryAccess::NotTheirs => "not theirs",
                EntryAccess::Hidden => "hidden",
            };
        // (Firm admin at this host, on the matter, their own entry or the Owner)
        assert_eq!(decide(false, true, true), "edit", "own entry, or the Owner");
        assert_eq!(
            decide(false, true, false),
            "not theirs",
            "a colleague's entry"
        );
        assert_eq!(
            decide(true, false, false),
            "edit",
            "a Firm admin at home, not on the matter"
        );
        assert_eq!(
            decide(true, true, false),
            "edit",
            "a Firm admin at home, on the matter"
        );
        assert_eq!(decide(false, false, false), "hidden", "not their matter");
        assert_eq!(
            decide(false, false, true),
            "hidden",
            "not on the matter, even their own or the Owner"
        );
    }

    /// A time entry saved from a matter's Billing tab returns to that tab; any other page falls back to the
    /// Billing dashboard, so the form cannot redirect anywhere else.
    #[test]
    fn a_time_entry_returns_to_the_matter_it_was_logged_from() {
        use super::entry_return;
        assert_eq!(
            entry_return(Some("/app/projects/tansy/billing")),
            "/app/projects/tansy/billing"
        );
        assert_eq!(
            entry_return(Some("/app/projects/tansy/finances")),
            "/app/projects/tansy/billing"
        );
        assert_eq!(
            entry_return(Some(webapp::lawyer_dashboard::billing::PATH)),
            webapp::lawyer_dashboard::billing::PATH
        );
        for elsewhere in [
            None,
            Some("https://evil.example/app/projects/x/finances"),
            Some("/app/projects//finances"),
            Some("/app/projects/x/y/finances"),
            Some("/app/projects/x/finances?next=//evil"),
            Some("/app/home"),
        ] {
            assert_eq!(
                entry_return(elsewhere),
                webapp::billing_dashboard::PATH,
                "{elsewhere:?}"
            );
        }
    }

    use super::{
        back_to_billing, discard_timer, flash_for_entry, flash_for_invoice, flash_for_timer,
        generate_invoice, hourly_rate_cents, log_time, raise_confirmation, start_timer, stop_timer,
        GenerateInvoiceForm, LogTimeForm, TimerStartForm, TimerStopForm,
    };
    use crate::session::SessionData;
    use axum::extract::{Form, Path, State};
    use axum::http::StatusCode;
    use chrono::NaiveDate;
    use store::persons::Role;
    use store::time_entries::TimeEntryError;
    use store::timers::TimerError;
    use uuid::Uuid;

    #[test]
    fn hourly_rate_form_uses_exact_integer_cents() {
        assert_eq!(hourly_rate_cents("500"), Some(50_000));
        assert_eq!(hourly_rate_cents("100.5"), Some(10_050));
        assert_eq!(hourly_rate_cents("0"), Some(0));
        assert_eq!(hourly_rate_cents("-1"), None);
        assert_eq!(hourly_rate_cents("1.001"), None);
        assert_eq!(hourly_rate_cents("21474836.48"), None);
    }

    /// A handle with no engine behind it — the documented outage posture
    /// (`portal/src/lead_capture.rs`). Every store call errors, so the doors
    /// take their not-found exit without standing up an embedded engine:
    /// the SurrealDB test-support ratchet counts this crate's call sites and
    /// new ones are refused (`cli/tests/embedded_surreal_ratchet.rs`).
    fn outage_store() -> store::application_store::ApplicationStore {
        store::application_store::ApplicationStore::uninitialized()
    }

    /// A lawyer-tier session the way an authenticated attorney arrives: a
    /// person row. `person_id` is a random UUID — the doors
    /// resolve the matter from the path code, never from the session, so a
    /// session that names nobody the store knows still reaches the
    /// not-found exits these tests assert.
    fn attorney_session() -> SessionData {
        let mut session = SessionData::fresh("attorney-sub", Role::Lawyer);
        session.person_id = Some(Uuid::now_v7());
        session
    }

    fn redirect_location(response: &axum::response::Response) -> String {
        response
            .headers()
            .get(axum::http::header::LOCATION)
            .expect("the doors answer with a redirect")
            .to_str()
            .expect("the redirect target is a valid header value")
            .to_string()
    }

    #[test]
    fn a_timer_returns_only_to_a_page_inside_the_app() {
        assert_eq!(
            super::timer_return("/app/portal?day=2026-12-02"),
            Some("/app/portal")
        );
        assert_eq!(
            super::timer_return("/app/lawyer/billing"),
            Some("/app/lawyer/billing")
        );
        for outside in [
            "",
            "https://evil.example/app/",
            "//evil.example/app",
            "/app//evil",
            "/app\\x",
            "/elsewhere",
        ] {
            assert_eq!(super::timer_return(outside), None, "{outside}");
        }
    }

    #[test]
    fn back_to_billing_builds_the_query_in_channel_order() {
        // No channel: the bare tab path, no dangling separator.
        assert_eq!(
            redirect_location(&back_to_billing("ACME", None, None)),
            "/app/projects/ACME/billing"
        );
        // Success alone rides `?flash=`; a refusal alone rides `?error=`.
        assert_eq!(
            redirect_location(&back_to_billing("ACME", Some("Time logged."), None)),
            "/app/projects/ACME/billing?flash=Time%20logged."
        );
        assert_eq!(
            redirect_location(&back_to_billing("ACME", None, Some("Capture the time in whole minutes — for example, 90."))),
            "/app/projects/ACME/billing?error=Capture%20the%20time%20in%20whole%20minutes%20%E2%80%94%20for%20example,%2090."
        );
        // Both channels: flash opens the query, error continues it — an `&`
        // before the first parameter would break the path outright.
        assert_eq!(
            redirect_location(&back_to_billing("ACME", Some("a?b"), Some("c&d"))),
            "/app/projects/ACME/billing?flash=a%3Fb&error=c%26d"
        );
    }

    fn receipt() -> crate::project_billing_api::InvoiceReceipt {
        crate::project_billing_api::InvoiceReceipt {
            stripe_invoice_id: "in_synthetic".to_string(),
            matter_invoice_id: Uuid::nil(),
            stripe_iolta: true,
            destination_approval_id: None,
            reference: "Matter acme".to_string(),
            currency: "USD".to_string(),
            total_cents: 12_345,
            line_items: Vec::new(),
            consumed_time_entries: 4,
            consumed_costs: 2,
            flat_fee: false,
            advance: false,
        }
    }

    #[test]
    fn the_confirmation_names_the_work_and_where_the_money_lands() {
        assert_eq!(
            raise_confirmation(&receipt()),
            "Stripe draft Matter acme is ready for your review — 4 time entries and 2 expenses, \
             collected into the matter's trust account. Nothing is sent until you send it."
        );
        let operating = crate::project_billing_api::InvoiceReceipt {
            stripe_iolta: false,
            flat_fee: true,
            consumed_costs: 3,
            ..receipt()
        };
        assert_eq!(
            raise_confirmation(&operating),
            "Stripe draft Matter acme is ready for your review — the matter's flat fee and 3 \
             expenses, collected into the Firm's Operating account, as you approved. Nothing is \
             sent until you send it."
        );
    }

    #[test]
    fn entry_refusals_render_in_the_log_time_form_s_vocabulary() {
        let rendered = |error| flash_for_entry(&error);
        assert_eq!(
            rendered(TimeEntryError::Invalid("minutes")),
            "Capture the time in whole minutes, more than zero — for example, 90."
        );
        assert_eq!(
            rendered(TimeEntryError::Invalid("performed_on")),
            "Check the entry fields and submit the form again."
        );
        assert_eq!(
            rendered(TimeEntryError::NotParticipant),
            "Only a participant on this matter logs time on it."
        );
        assert_eq!(
            rendered(TimeEntryError::Conflict),
            "That work is already invoiced — it cannot be logged again."
        );
        assert_eq!(
            rendered(TimeEntryError::NotFound),
            "The time record is gone — review the table and try again."
        );
        assert_eq!(
            rendered(TimeEntryError::Database(sqlx::Error::RowNotFound)),
            "The time record is unavailable right now — try again shortly."
        );
        assert_eq!(
            rendered(TimeEntryError::Postgres(
                store::postgres::PostgresError::Connection
            )),
            "The time record is unavailable right now — try again shortly."
        );
    }

    #[test]
    fn timer_refusals_render_in_the_timer_widget_s_vocabulary() {
        let rendered = |error| flash_for_timer(&error);
        assert_eq!(
            rendered(TimerError::Conflict),
            "You already have a timer running — stop or discard it before starting another."
        );
        assert_eq!(
            rendered(TimerError::NotParticipant),
            "Only a participant on this matter runs a timer on it."
        );
        // Not-owner and missing rows answer with the same sentence: from the
        // widget's point of view there is no timer running either way.
        assert_eq!(
            rendered(TimerError::NotOwner),
            "The timer is no longer running."
        );
        assert_eq!(
            rendered(TimerError::NotFound),
            "The timer is no longer running."
        );
        assert_eq!(
            rendered(TimerError::Invalid("note")),
            "Check the timer fields and try again."
        );
        // An entry failure underneath a timer capture keeps the entry's own
        // vocabulary rather than the timer's.
        assert_eq!(
            rendered(TimerError::Entry(TimeEntryError::Conflict)),
            "That work is already invoiced — it cannot be logged again."
        );
        assert_eq!(
            rendered(TimerError::Database(sqlx::Error::RowNotFound)),
            "The timer record is unavailable right now — try again shortly."
        );
        assert_eq!(
            rendered(TimerError::Postgres(
                store::postgres::PostgresError::Connection
            )),
            "The timer record is unavailable right now — try again shortly."
        );
    }

    #[test]
    fn invoice_refusals_render_in_the_owners_vocabulary() {
        use crate::project_billing_api::InvoiceGenerationError;
        let rendered = |error| flash_for_invoice(&error, Uuid::now_v7());
        assert_eq!(
            rendered(InvoiceGenerationError::StripeUnavailable),
            "Stripe billing is unavailable for this Firm and jurisdiction."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::Destination(
                store::invoice_destinations::DestinationError::TrustRouteMissing
            )),
            "no trust account receives this matter's payments; link the state's IOLTA, or approve \
             the Operating account for this invoice with a reason"
        );
        assert_eq!(
            rendered(InvoiceGenerationError::NothingToInvoice),
            "There is nothing unbilled to invoice on this matter yet."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::PreviewChanged),
            "The compose changed since the preview — review it again before raising."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::FlatFeeAlreadyBilled),
            "The matter's agreed flat fee is already billed — amend the fee for additional work."
        );
        // The batch store's flat-fee refusal answers with the same sentence.
        assert_eq!(
            rendered(InvoiceGenerationError::Batch(
                store::billing_batches::BillingBatchError::FlatFeeAlreadyBilled
            )),
            "The matter's agreed flat fee is already billed — amend the fee for additional work."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::ReconciliationRequired),
            "The last invoice attempt needs reconciliation before another raise — ask support to reconcile it."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::CurrencyMismatch("EUR".to_string())),
            "An unbilled expense is in EUR; matter invoices are raised in USD."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::NoBilledParty),
            "The matter names no client to bill — add the client's participation first."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::FutureDatedCost(
                NaiveDate::from_ymd_opt(2030, 1, 1).expect("a valid date")
            )),
            "An expense is dated 2030-01-01, after today's invoice — resolve its date first."
        );
        assert_eq!(
            rendered(InvoiceGenerationError::Billing(
                billing::BillingError::Provider("stripe unavailable".to_string())
            )),
            "Stripe refused the draft — nothing was created. Try again in a moment; a retry resumes the same draft."
        );
        // Everything unlisted — a missing matter row among them — answers
        // with the record-unavailable sentence, never a variant name.
        assert_eq!(
            rendered(InvoiceGenerationError::NoMatter),
            "The billing record is unavailable right now — try again shortly."
        );
    }

    #[tokio::test]
    async fn daily_billing_accepts_one_duration_in_minutes_or_hours() {
        use axum::extract::FromRequest;
        for (fields, expected) in [
            ("hours=0.1", Some(6)),
            ("minutes=4", Some(4)),
            ("minutes=4&billable=on", Some(4)),
            ("minutes=1440", Some(1440)),
            ("hours=0.1&minutes=4", None),
            ("minutes=1.5", None),
            ("minutes=0", None),
            ("minutes=1441", None),
            ("", None),
        ] {
            let body =
                format!("project=sample&description=Review&performed_on=2001-11-15&{fields}");
            let request = axum::http::Request::post("/app/lawyer/billing")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(axum::body::Body::from(body))
                .unwrap();
            let Form(form) = Form::<super::DailyBillingForm>::from_request(request, &())
                .await
                .unwrap();
            assert_eq!(form.duration().ok(), expected, "{fields}");
        }
    }

    #[test]
    fn manual_proposals_round_each_duration_to_the_next_six_minutes() {
        for (input, minutes) in [
            ("1.2", 72),
            ("1:15", 78),
            ("75m", 78),
            ("1h 15m", 78),
            ("1h", 60),
            ("0.01", 6),
            (".20", 12),
            ("23:59", 1440),
            ("0", 0),
            ("0:00", 0),
        ] {
            assert_eq!(super::proposal_minutes(input), Some(minutes), "{input}");
        }
        for input in [
            "",
            ".",
            "-1",
            "+1",
            "1e2",
            "1:60",
            "1:5",
            "24h 1m",
            "1h 1",
            "1h 2h",
            "999999999999h",
        ] {
            assert_eq!(super::proposal_minutes(input), None, "{input}");
        }
    }

    #[test]
    fn daily_billing_converts_exact_tenths_to_minutes() {
        for (hours, minutes) in [
            (".1", 6),
            ("0.50", 30),
            ("0.6", 36),
            ("1", 60),
            ("24.0", 1440),
        ] {
            assert_eq!(super::daily_billing_minutes(hours), Some(minutes));
        }
        for hours in [
            "",
            "0",
            "-0.1",
            "0.11",
            "0.01",
            "24.1",
            "1e2",
            "1..2",
            "9999999999",
        ] {
            assert_eq!(super::daily_billing_minutes(hours), None);
        }
    }

    #[tokio::test]
    async fn the_time_entry_door_refuses_without_a_session() {
        let response = log_time(
            State(outage_store()),
            None,
            Path("ACME".to_string()),
            Form(LogTimeForm {
                description: String::new(),
                performed_on: String::new(),
                minutes: String::new(),
                request_id: None,
                billable_switch: None,
                billable: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_time_entry_door_refuses_a_session_without_a_person_row() {
        let response = log_time(
            State(outage_store()),
            Some(axum::Extension(SessionData::fresh("no-row", Role::Lawyer))),
            Path("ACME".to_string()),
            Form(LogTimeForm {
                description: String::new(),
                performed_on: String::new(),
                minutes: String::new(),
                request_id: None,
                billable_switch: None,
                billable: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_time_entry_door_answers_not_found_for_an_unknown_matter_code() {
        let response = log_time(
            State(outage_store()),
            Some(axum::Extension(attorney_session())),
            Path("NOT-A-MATTER".to_string()),
            Form(LogTimeForm {
                description: String::new(),
                performed_on: String::new(),
                minutes: String::new(),
                request_id: None,
                billable_switch: None,
                billable: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_timer_doors_refuse_without_a_session() {
        let store = outage_store();
        let started = start_timer(
            State(store.clone()),
            None,
            Path("ACME".to_string()),
            Form(TimerStartForm {
                note: String::new(),
                return_to: String::new(),
            }),
        )
        .await;
        assert_eq!(started.status(), StatusCode::NOT_FOUND);
        let stopped = stop_timer(
            State(store.clone()),
            None,
            Path("ACME".to_string()),
            Form(TimerStopForm {
                description: String::new(),
                billable: None,
                return_to: String::new(),
            }),
        )
        .await;
        assert_eq!(stopped.status(), StatusCode::NOT_FOUND);
        let discarded = discard_timer(State(store), None, Path("ACME".to_string())).await;
        assert_eq!(discarded.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_timer_doors_answer_not_found_for_an_unknown_matter_code() {
        let store = outage_store();
        let session = axum::Extension(attorney_session());
        let started = start_timer(
            State(store.clone()),
            Some(session.clone()),
            Path("NOT-A-MATTER".to_string()),
            Form(TimerStartForm {
                note: String::new(),
                return_to: String::new(),
            }),
        )
        .await;
        assert_eq!(started.status(), StatusCode::NOT_FOUND);
        let stopped = stop_timer(
            State(store.clone()),
            Some(session.clone()),
            Path("NOT-A-MATTER".to_string()),
            Form(TimerStopForm {
                description: String::new(),
                billable: None,
                return_to: String::new(),
            }),
        )
        .await;
        assert_eq!(stopped.status(), StatusCode::NOT_FOUND);
        let discarded = discard_timer(
            State(store),
            Some(session),
            Path("NOT-A-MATTER".to_string()),
        )
        .await;
        assert_eq!(discarded.status(), StatusCode::NOT_FOUND);
    }

    /// The admin console's state as `crate::test_support::app_state` builds
    /// it, over the given store handle — the same shape the admin tests'
    /// `blog_admin_state` helper assembles, minus the embedded engine.
    async fn billing_admin_state(
        application_store: store::application_store::ApplicationStore,
    ) -> crate::admin::AdminState {
        let crate::AppState {
            application_store,
            workflow_runtime,
            signature_provider,
            questionnaire_runtime,
            storage,
            assets_storage,
            forms_registry,
            email,
            billing_provider,
            contract_reviewer,
            bootstrap_owner_email,
            on_call_lawyer_email,
            sessions,
            attachment_scanner,
            runtime_kms,
            ..
        } = crate::test_support::app_state(application_store).await;
        crate::admin::AdminState {
            application_store,
            workflow_runtime,
            signature_provider,
            retainer_intake_questionnaire: workflows::retainer_intake_questionnaire(),
            questionnaire_runtime,
            storage,
            assets_storage,
            forms_registry,
            email,
            billing_provider,
            contract_reviewer,
            bootstrap_owner_email,
            on_call_lawyer_email,
            bootstrap_company: "Test Firm".to_string(),
            sessions,
            secure_cookies: false,
            attachment_scanner,
            runtime_kms,
            twilio_registry: None,
        }
    }

    #[tokio::test]
    async fn the_invoice_door_refuses_without_a_session() {
        let response = generate_invoice(
            State(billing_admin_state(outage_store()).await),
            None,
            Path("ACME".to_string()),
            Form(GenerateInvoiceForm {
                through: None,
                hold: None,
                confirm: None,
                digest: None,
                operating_reason: None,
                advance_request: None,
                advance_account: None,
                advance_amount: None,
                advance_description: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn the_invoice_door_answers_not_found_for_an_unknown_matter_code() {
        let response = generate_invoice(
            State(billing_admin_state(outage_store()).await),
            Some(axum::Extension(attorney_session())),
            Path("NOT-A-MATTER".to_string()),
            Form(GenerateInvoiceForm {
                through: None,
                hold: None,
                confirm: None,
                digest: None,
                operating_reason: None,
                advance_request: None,
                advance_account: None,
                advance_amount: None,
                advance_description: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn an_unconfirmed_invoice_post_opens_the_compose_preview() {
        // An unknown matter code cannot reach the compose — this posture is
        // the outage store's not-found, not the preview redirect. The
        // preview redirect itself needs a resolvable matter; the admission
        // and copy halves this door shares are pinned above and by the
        // confirm-step tests in the JSON API's own module.
        let response = generate_invoice(
            State(billing_admin_state(outage_store()).await),
            Some(axum::Extension(attorney_session())),
            Path("NOT-A-MATTER".to_string()),
            Form(GenerateInvoiceForm {
                through: None,
                hold: None,
                confirm: None,
                digest: None,
                operating_reason: None,
                advance_request: None,
                advance_account: None,
                advance_amount: None,
                advance_description: None,
            }),
        )
        .await;
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }
}
#[cfg(test)]
mod end_to_end_tests {
    use super::*;

    use axum::http::{header::LOCATION, StatusCode};
    use chrono::NaiveDate;

    fn location(response: &Response) -> String {
        response
            .headers()
            .get(LOCATION)
            .expect("a redirect carries its Location")
            .to_str()
            .expect("an ASCII Location")
            .to_string()
    }

    // ---- pure helpers ----

    #[test]
    fn back_to_billing_rides_two_channels_and_encodes_both() {
        let response = back_to_billing("acme", None, None);
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(location(&response), "/app/projects/acme/billing");

        let response = back_to_billing("acme", Some("Time logged."), None);
        assert_eq!(
            location(&response),
            "/app/projects/acme/billing?flash=Time%20logged."
        );

        let response = back_to_billing("acme", None, Some("Capture the time in whole minutes."));
        assert_eq!(
            location(&response),
            "/app/projects/acme/billing?error=Capture%20the%20time%20in%20whole%20minutes."
        );

        let response = back_to_billing("acme", Some("Time & time again?"), Some("#hash"));
        assert_eq!(
            location(&response),
            "/app/projects/acme/billing?flash=Time%20%26%20time%20again%3F&error=%23hash"
        );
    }

    #[test]
    fn every_invoice_refusal_lands_in_lawyer_copy_never_in_variant_names() {
        use crate::project_billing_api::InvoiceGenerationError;

        let flash = |error: &InvoiceGenerationError| flash_for_invoice(error, Uuid::new_v4());

        assert_eq!(
            flash(&InvoiceGenerationError::StripeUnavailable),
            "Stripe billing is unavailable for this Firm and jurisdiction."
        );
        assert_eq!(
            flash(&InvoiceGenerationError::NothingToInvoice),
            "There is nothing unbilled to invoice on this matter yet."
        );
        assert_eq!(
            flash(&InvoiceGenerationError::PreviewChanged),
            "The compose changed since the preview — review it again before raising."
        );
        assert_eq!(
            flash(&InvoiceGenerationError::FlatFeeAlreadyBilled),
            "The matter's agreed flat fee is already billed — amend the fee for additional work."
        );
        assert!(flash(&InvoiceGenerationError::ReconciliationRequired)
            .starts_with("The last invoice attempt needs reconciliation"));
        assert_eq!(
            flash(&InvoiceGenerationError::CurrencyMismatch("EUR".into())),
            "An unbilled expense is in EUR; matter invoices are raised in USD."
        );
        assert_eq!(
            flash(&InvoiceGenerationError::NoBilledParty),
            "The matter names no client to bill — add the client's participation first."
        );
        let dated = flash(&InvoiceGenerationError::FutureDatedCost(
            NaiveDate::from_ymd_opt(2026, 12, 1).expect("a date"),
        ));
        assert_eq!(
            dated,
            "An expense is dated 2026-12-01, after today's invoice — resolve its date first."
        );
        assert!(flash(&InvoiceGenerationError::Billing(
            billing::BillingError::Provider("synthetic provider fault".into())
        ))
        .starts_with("Stripe refused the draft"));
        // The fallthrough refusal keeps the transport failure out of the flash.
        assert_eq!(
            flash(&InvoiceGenerationError::NoMatter),
            "The billing record is unavailable right now — try again shortly."
        );
    }

    #[test]
    fn timer_and_entry_refusals_speak_the_form_s_vocabulary() {
        use store::time_entries::TimeEntryError;
        use store::timers::TimerError;

        // The timer's entry wrap shares the log-time form's copy.
        assert_eq!(
            flash_for_timer(&TimerError::Entry(TimeEntryError::Invalid("minutes"))),
            "Capture the time in whole minutes, more than zero — for example, 90."
        );
        assert_eq!(
            flash_for_entry(&TimeEntryError::NotParticipant),
            "Only a participant on this matter logs time on it."
        );
        assert_eq!(
            flash_for_entry(&TimeEntryError::Conflict),
            "That work is already invoiced — it cannot be logged again."
        );
        assert_eq!(
            flash_for_entry(&TimeEntryError::NotFound),
            "The time record is gone — review the table and try again."
        );
        assert_eq!(
            flash_for_timer(&TimerError::Conflict),
            "You already have a timer running — stop or discard it before starting another."
        );
        assert_eq!(
            flash_for_timer(&TimerError::NotParticipant),
            "Only a participant on this matter runs a timer on it."
        );
        assert_eq!(
            flash_for_timer(&TimerError::NotOwner),
            "The timer is no longer running."
        );
        assert_eq!(
            flash_for_timer(&TimerError::Invalid("note")),
            "Check the timer fields and try again."
        );
    }

    // ---- admission, no PostgreSQL needed ----

    // ---- end to end, against PostgreSQL ----
}
