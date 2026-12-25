//! `navigator project deadline` — list, create, update, complete, cancel, and reopen
//! a Project Deadline through the portal API. Each write prints the row the
//! store read back. `ics` prints the whole Project as one calendar.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use chrono_tz::Tz;
use comfy_table::{presets::UTF8_FULL, Cell, ContentArrangement, Table};
use serde_json::{json, Value};
use uuid::Uuid;

pub(crate) mod appearance;
pub(crate) mod hearing_work;
pub(crate) mod triage;

pub use triage::DeferTarget;

use super::deadline_brief::{self, Deadline, DeadlineBatch, Project, INVENTORY_PATH};
use crate::{
    projects::{ics, manifest, surfaces},
    remote,
};

pub(super) async fn coordinates(
    host: Option<&str>,
    project: Option<&str>,
) -> Result<(String, String, Uuid)> {
    let (base, token, id, _) = coordinates_with_code(host, project).await?;
    Ok((base, token, id))
}

async fn coordinates_with_code(
    host: Option<&str>,
    project: Option<&str>,
) -> Result<(String, String, Uuid, String)> {
    let (base, token, code) = project_context(host, project)?;
    let id = surfaces::resolve_project_id(&base, &token, &code).await?;
    Ok((base, token, id, code))
}

fn project_context(host: Option<&str>, project: Option<&str>) -> Result<(String, String, String)> {
    let local = manifest::read(Path::new("."));
    let project = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?;
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let (base, token) = remote::resolve(host)?;
    Ok((base, token, project.to_string()))
}

pub(super) async fn call(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = crate::remote::send(request.timeout(Duration::from_secs(30)))
        .await
        .with_context(|| format!("{action} deadline"))?;
    deadline_response(response, action).await
}

async fn deadline_response(response: reqwest::Response, action: &str) -> Result<Value> {
    let status = response.status();
    let body = response.text().await.context("read deadline response")?;
    if !status.is_success() {
        return Err(anyhow!("deadline {action} refused: {status} {body}"));
    }
    serde_json::from_str(&body).context("parse deadline response")
}

fn annotate_row(row: &mut Value) {
    if let Some(rows) = row.as_array_mut() {
        for row in rows {
            annotate_row(row);
        }
    } else if let Some(object) = row.as_object_mut() {
        if let Some(category) = object.get("category") {
            object.insert("category_review_required".into(), json!(category.is_null()));
        }
        if let Some(lead) = object.get("client_lead_days") {
            let visibility = if lead.is_null() { "internal" } else { "client" };
            object.insert("visibility".into(), json!(visibility));
        }
    }
}

pub(super) fn finish(result: Result<Value>) -> ExitCode {
    match result {
        Ok(mut row) => {
            annotate_row(&mut row);
            println!("{row}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project deadline: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Which stored hosts one list reads — every signed-in session by default,
/// or exactly one narrowed host.
#[derive(Clone, Debug)]
pub enum ListHosts {
    AllStored,
    Selected(String),
}

/// Options for `navigator project deadline list` — the flat, due-sorted row
/// view across every visible open matter the stored hosts expose.
pub struct ListOptions {
    /// Which stored hosts to read; the default set is every stored session.
    pub hosts: ListHosts,
    /// Narrow to one Project code; absent reads every visible open matter,
    /// with the checkout manifest as the fallback single Project.
    pub project: Option<String>,
    /// Include only deadlines due before the end of this lawyer-local date.
    pub due_by: Option<String>,
    /// Include only deadlines due before the end of the current local date.
    pub today: bool,
    /// Include only deadlines whose due instant is before the as-of instant.
    pub overdue: bool,
    /// Deadline statuses to include; defaults to open.
    pub status: Vec<String>,
    /// IANA time zone for local-date semantics; defaults to TZ, the system
    /// time zone, or UTC.
    pub timezone: Option<String>,
    /// Print rows and coverage as JSON instead of a table.
    pub as_json: bool,
}

/// The filters as instants: statuses named exactly, and the exclusive upper
/// due bound the viewer's flags describe.
#[derive(Clone, Debug)]
struct ListFilter {
    statuses: Vec<String>,
    due_to: Option<DateTime<Utc>>,
}

/// The same predicate the server applies, re-evaluated on every row the
/// batch returns. With a server that ignores the filter parameters (a
/// version-skewed deployment) this pass alone keeps the output correct.
fn selected(row: &Deadline, filter: &ListFilter) -> bool {
    if !filter.statuses.iter().any(|status| status == &row.status) {
        return false;
    }
    let Some(due) = deadline_brief::due_utc(row) else {
        return false;
    };
    filter.due_to.is_none_or(|to| due < to)
}

/// End of a local date as a UTC instant: the next midnight in `zone`.
fn end_of_local_date(date: NaiveDate, zone: Tz) -> Option<DateTime<Utc>> {
    match (date + chrono::Duration::days(1))
        .and_hms_opt(0, 0, 0)?
        .and_local_timezone(zone)
    {
        chrono::LocalResult::Single(at) | chrono::LocalResult::Ambiguous(at, _) => {
            Some(at.with_timezone(&Utc))
        }
        chrono::LocalResult::None => None,
    }
}

/// The exclusive upper due bound for the batch request: the tightest of the
/// end-of-local-date bounds (`--due-by`, `--today`) and the as-of instant
/// (`--overdue`), all in the viewer's zone.
fn due_upper_bound(
    due_by: Option<NaiveDate>,
    today: bool,
    overdue: bool,
    now: DateTime<Utc>,
    zone: Tz,
) -> Result<Option<DateTime<Utc>>> {
    let mut bound = due_by
        .map(|date| {
            end_of_local_date(date, zone)
                .ok_or_else(|| anyhow!("`{date}` has no midnight in {zone}"))
        })
        .transpose()?;
    if today {
        let today_end = end_of_local_date(now.with_timezone(&zone).date_naive(), zone)
            .ok_or_else(|| anyhow!("today has no midnight in {zone}"))?;
        bound = bound.map_or(Some(today_end), |seen| Some(seen.min(today_end)));
    }
    if overdue {
        bound = bound.map_or(Some(now), |seen| Some(seen.min(now)));
    }
    Ok(bound)
}

/// One flat output row: the four table columns plus the instant and id that
/// order them.
#[derive(Clone, Debug)]
struct ListRow {
    project_code: String,
    project_status: String,
    due_at: String,
    due: DateTime<Utc>,
    id: Uuid,
    due_local: String,
    category: String,
    title: String,
    status: String,
}

/// Flatten one host's grouped batch through the client-side filter pass,
/// sorted by due instant then id, and count the Projects with no matching
/// rows.
fn collect_rows(
    grouped: &[(Project, Vec<Deadline>)],
    filter: &ListFilter,
    zone: Tz,
) -> (Vec<ListRow>, usize) {
    let mut rows = Vec::new();
    let mut no_match = 0usize;
    for (project, deadlines) in grouped {
        let matching = deadlines
            .iter()
            .filter(|row| selected(row, filter))
            .collect::<Vec<_>>();
        if matching.is_empty() {
            no_match += 1;
        }
        rows.extend(matching.into_iter().map(|row| {
            ListRow {
                project_code: project.code.clone(),
                project_status: project.status.clone(),
                due_at: row.due_at.clone(),
                due: deadline_brief::due_utc(row).unwrap_or(DateTime::<Utc>::UNIX_EPOCH),
                id: row.id,
                due_local: deadline_brief::format_due(row, zone),
                category: row
                    .category
                    .clone()
                    .unwrap_or_else(|| "uncategorized".into()),
                title: row
                    .title
                    .clone()
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| "Deadline".into()),
                status: row.status.clone(),
            }
        }));
    }
    rows.sort_by_key(|row| (row.due, row.id));
    (rows, no_match)
}

fn render_list_table(rows: &[ListRow]) -> String {
    let mut table = Table::new();
    table
        .load_style(UTF8_FULL)
        .set_content_arrangement(ContentArrangement::Dynamic);
    table.set_header(["ID", "Project", "Due (local)", "Category", "Title"]);
    for row in rows {
        table.add_row([
            Cell::new(triage::short_id(row.id)),
            Cell::new(deadline_brief::project_label(
                &row.project_code,
                &row.project_status,
            )),
            Cell::new(&row.due_local),
            Cell::new(&row.category),
            Cell::new(&row.title),
        ]);
    }
    table.to_string()
}

fn list_row_value(row: &ListRow) -> Value {
    json!({
        "id": row.id,
        "short_id": triage::short_id(row.id),
        "project_code": row.project_code,
        "project_status": row.project_status,
        "due_at": row.due_at,
        "due_local": row.due_local,
        "category": row.category,
        "title": row.title,
        "status": row.status,
    })
}

/// Read one stored host's batch and group its rows under their Projects.
/// The inventory guard inside `partition_batch` rejects any deadline whose
/// Project is outside the returned inventory.
async fn read_host_batch(
    host: &str,
    filter: &ListFilter,
    zone: Tz,
) -> Result<Vec<(Project, Vec<Deadline>)>> {
    let (base, token) = remote::resolve(Some(host))?;
    let mut query: Vec<(&str, String)> = vec![
        ("include_deadlines", "true".into()),
        ("deadline_schedule_timezone", zone.name().into()),
    ];
    for status in &filter.statuses {
        query.push(("status", status.clone()));
    }
    if let Some(to) = filter.due_to {
        query.push(("due_to", to.to_rfc3339()));
    }
    let response = reqwest::Client::new()
        .get(format!("{base}{INVENTORY_PATH}"))
        .query(&query)
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .send()
        .await?;
    let status = response.status();
    let body = response.text().await?;
    if !status.is_success() {
        return Err(anyhow!(
            "HTTP {status}: {}",
            body.trim().chars().take(200).collect::<String>()
        ));
    }
    let batch: DeadlineBatch =
        serde_json::from_str(&body).context("parse Navigator read response")?;
    deadline_brief::partition_batch(batch)
}

/// The stored hosts the lawyer is signed in to.
pub(super) fn stored_hosts() -> Result<Vec<String>> {
    let credentials = crate::credentials::load(&crate::credentials::default_credentials_path())?;
    anyhow::ensure!(
        !credentials.hosts.is_empty(),
        "no stored Navigator sessions"
    );
    Ok(credentials.hosts.into_keys().collect())
}

/// List deadlines across every visible matter and exit 0 on a complete
/// read (even with zero rows), 1 when any host could not be read.
pub async fn list(options: ListOptions) -> ExitCode {
    match cross_matter_list(options).await {
        Ok(complete) if complete => ExitCode::SUCCESS,
        Ok(_) => ExitCode::from(1),
        Err(error) => {
            eprintln!("navigator project deadline list: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn cross_matter_list(options: ListOptions) -> Result<bool> {
    let ListOptions {
        hosts,
        project,
        due_by,
        today,
        overdue,
        status,
        timezone,
        as_json,
    } = options;
    let due_by = due_by
        .map(|value| {
            NaiveDate::parse_from_str(&value, "%Y-%m-%d")
                .with_context(|| format!("--due-by must be YYYY-MM-DD, got `{value}`"))
        })
        .transpose()?;
    let zone = deadline_brief::local_zone(timezone.as_deref())?;
    let now = Utc::now();
    let statuses = if status.is_empty() {
        vec!["open".to_owned()]
    } else {
        status
    };
    let filter = ListFilter {
        due_to: due_upper_bound(due_by, today, overdue, now, zone)?,
        statuses,
    };
    // --project wins over the checkout manifest; with neither the list spans
    // every visible open matter and no per-Project route is ever called.
    let project =
        project.or_else(|| manifest::read(Path::new(".")).and_then(|local| local.project.clone()));

    let host_names = match hosts {
        ListHosts::Selected(host) => vec![host],
        ListHosts::AllStored => stored_hosts()?,
    };
    let mut host_results = Vec::new();
    for host in &host_names {
        host_results.push((host.clone(), read_host_batch(host, &filter, zone).await));
    }
    let (text, complete) = cross_matter_report(
        host_names.len(),
        host_results,
        &filter,
        zone,
        project.as_deref(),
        as_json,
    )?;
    println!("{text}");
    Ok(complete)
}

/// One host's batch read: either the grouped rows or the failure reason.
type HostBatch = Result<Vec<(Project, Vec<Deadline>)>>;

/// Narrow, merge, and render one cross-matter read: the narrowed table or
/// rows object plus whether every host was read. A failed host is named in
/// the report and keeps `complete` false — never a silent all-clear.
fn cross_matter_report(
    hosts_expected: usize,
    host_results: Vec<(String, HostBatch)>,
    filter: &ListFilter,
    zone: Tz,
    project: Option<&str>,
    as_json: bool,
) -> Result<(String, bool)> {
    let mut host_results = host_results;
    // Narrow each readable host to the named Project, then insist the code
    // named something somewhere.
    if let Some(code) = project {
        for (_, result) in &mut host_results {
            if let Ok(grouped) = result {
                grouped.retain(|(row, _)| row.code == code);
            }
        }
        anyhow::ensure!(
            host_results
                .iter()
                .any(|(_, result)| matches!(result, Ok(grouped) if !grouped.is_empty())),
            "no visible Project has code `{code}`"
        );
    }

    let mut rows = Vec::new();
    let mut projects_read = 0usize;
    let mut no_match_projects = 0usize;
    let mut project_codes_read = Vec::new();
    let mut host_values = Vec::new();
    let mut failed_hosts = Vec::new();
    for (host, result) in host_results {
        match result {
            Ok(grouped) => {
                projects_read += grouped.len();
                project_codes_read.extend(grouped.iter().map(|(project, _)| project.code.clone()));
                let (host_rows, no_match) = collect_rows(&grouped, filter, zone);
                no_match_projects += no_match;
                if as_json {
                    host_values.push(json!({
                        "host": host,
                        "rows": host_rows.iter().map(list_row_value).collect::<Vec<_>>(),
                    }));
                }
                rows.extend(host_rows);
            }
            Err(error) => failed_hosts.push((host, format!("{error:#}"))),
        }
    }

    let complete = failed_hosts.is_empty();
    let text = if as_json {
        json!({
            "complete": complete,
            "coverage": {
                "hosts_expected": hosts_expected,
                "hosts_read": host_values.len(),
                "projects_read": projects_read,
                "projects_with_no_matching_deadlines": no_match_projects,
                "project_codes_read": project_codes_read,
            },
            "failed_hosts": failed_hosts
                .iter()
                .map(|(host, error)| json!({"host": host, "error": error}))
                .collect::<Vec<_>>(),
            "hosts": host_values,
        })
        .to_string()
    } else {
        let mut lines = vec![format!(
            "Coverage: {projects_read} Projects read across {}/{} hosts; {no_match_projects} with no matching deadlines.",
            hosts_expected - failed_hosts.len(),
            hosts_expected
        )];
        for (host, error) in &failed_hosts {
            lines.push(format!("  FAILED {host}: {error}"));
        }
        if complete && rows.is_empty() {
            lines.push("No deadlines match the selected filters.".into());
        }
        lines.push(render_list_table(&rows));
        lines.join("\n")
    };
    Ok((text, complete))
}

/// Print the Project's Deadlines as one RFC 5545 `VCALENDAR`. Nothing is
/// written: the calendar is rendered from the rows the portal returns.
pub async fn ics(host: Option<&str>, project: Option<&str>) -> ExitCode {
    let rendered = async {
        let (base, token, id, code) = coordinates_with_code(host, project).await?;
        let rows = call(
            reqwest::Client::new()
                .get(format!("{base}/app/api/projects/{id}/deadlines"))
                .bearer_auth(token),
            "list",
        )
        .await?;
        let rows = rows
            .as_array()
            .ok_or_else(|| anyhow!("deadline list is not an array"))?;
        let site = reqwest::Url::parse(&base)?;
        ics::render(
            &ics::Calendar {
                host: site.host_str().unwrap_or("navigator"),
                base_url: &base,
                project_code: &code,
            },
            rows,
        )
        .map_err(|error| anyhow!(error))
    }
    .await;
    match rendered {
        Ok(calendar) => {
            print!("{calendar}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project deadline: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Reconcile the Project's mirrored Google Calendar events to its Deadline
/// rows through the portal door — the portal owns the Firm's calendar
/// credential. `dry_run` plans the same writes without making them.
pub async fn sync(host: Option<&str>, project: Option<&str>, dry_run: bool) -> ExitCode {
    let mirrored: anyhow::Result<ExitCode> = async {
        let (base, token, code) = project_context(host, project)?;
        let client = reqwest::Client::new();
        let request = |dry_run| {
            client
                .post(format!(
                    "{base}/app/api/integrations/calendar/deadline-mirror"
                ))
                .bearer_auth(&token)
                .json(&json!({"project_code": code, "all": false, "dry_run": dry_run}))
        };
        let report = match request(dry_run)
            .timeout(Duration::from_secs(30))
            .send()
            .await
        {
            Ok(response) if !dry_run && matches!(response.status().as_u16(), 502..=504) => {
                return verify_mirror(request(true), &code)
                    .await
                    .map(|()| ExitCode::SUCCESS);
            }
            Ok(response) if response.status() == reqwest::StatusCode::UNPROCESSABLE_ENTITY => {
                let body = response.text().await.context("read deadline response")?;
                if let Ok(gap) = serde_json::from_str::<Value>(&body) {
                    if gap["error"] == "calendar_owner_missing" {
                        if let Some(message) = gap["message"].as_str() {
                            eprintln!("navigator project deadline: {message}");
                            return Ok(ExitCode::from(2));
                        }
                    }
                }
                return Err(anyhow!(
                    "deadline sync refused: 422 Unprocessable Entity {body}"
                ));
            }
            sent => {
                let answered = match sent {
                    Ok(response) => deadline_response(response, "sync").await,
                    Err(error) => Err(error).context("sync deadline"),
                };
                match answered {
                    Err(error) if !dry_run && timed_out(&error) => {
                        return verify_mirror(request(true), &code)
                            .await
                            .map(|()| ExitCode::SUCCESS);
                    }
                    answered => answered?,
                }
            }
        };
        let results = report["results"]
            .as_array()
            .ok_or_else(|| anyhow!("mirror report is not an array"))?;
        let mut accepted = !results.is_empty();
        for result in results {
            let outcome = result["outcome"].as_str().unwrap_or("?");
            accepted &= result["project_code"].as_str() == Some(code.as_str())
                && matches!(outcome, "mirrored" | "planned" | "skipped_closed");
            let line = match result["detail"].as_str() {
                Some(detail) => format!(" — {detail}"),
                None => String::new(),
            };
            let code = result["project_code"].as_str().unwrap_or("?");
            let recorded = if result["calendar_target"] == "personal" {
                "; personal calendar"
            } else {
                match result["calendar_recorded"].as_bool() {
                    Some(true) => "; calendar recorded",
                    Some(false) => "; no calendar recorded",
                    None => "",
                }
            };
            println!("{code}: {outcome}{line}{recorded}");
            if dry_run {
                print_calendar_review(result);
            }
            let reason = result["provider_reason"].as_str();
            if let (Some(reason), Some(action)) = (reason, result["provider_action"].as_str()) {
                eprintln!("{code}: {reason} while {action}");
            }
            if let Some(remedy) = sync_remedy(outcome, reason, code) {
                eprintln!("{code}: {remedy}");
            }
        }
        anyhow::ensure!(
            accepted,
            "calendar mirror did not report a successful outcome"
        );
        Ok(ExitCode::SUCCESS)
    }
    .await;
    match mirrored {
        Ok(code) => code,
        Err(error) => {
            eprintln!("navigator project deadline: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn print_calendar_review(result: &Value) {
    for event in result["event_review"].as_array().into_iter().flatten() {
        let id = event["event_id"].as_str().unwrap_or("unknown");
        let verification = event["verification"].as_str().unwrap_or("unknown");
        let deadline = event["deadline_id"].as_str().unwrap_or("unlinked");
        let guests = event["managed_guest_copies"].as_u64().unwrap_or_default();
        println!("  {id}: {verification}, Deadline {deadline}, {guests} managed guest copies");
    }
}

fn timed_out(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<reqwest::Error>()
        .is_some_and(reqwest::Error::is_timeout)
}

/// A lost response can follow a committed write. Only a fresh read can distinguish the cases.
async fn verify_mirror(preview: reqwest::RequestBuilder, code: &str) -> Result<()> {
    let retry = format!("navigator project deadline sync --project {code}");
    let report = call(preview, "verify after timeout")
        .await
        .with_context(|| {
            format!("{code}: sync response lost; verification pending. Run `{retry} --dry-run`")
        })?;
    let results = report["results"].as_array().map(Vec::as_slice);
    if let Some([result]) = results.filter(|rows| {
        rows.first().is_some_and(|result| {
            result["project_code"].as_str() == Some(code) && result["outcome"] == "mirrored"
        })
    }) {
        if result["calendar_target"] == "personal" && result["pending_changes"].as_u64() == Some(0)
        {
            println!("{code}: personal Deadline events verified in sync after timeout");
            return Ok(());
        }
        match (result["calendar_recorded"].as_bool(), result["pending_changes"].as_u64()) {
            (Some(true), Some(0)) => {
                println!("{code}: calendar recorded and Deadline events verified in sync after timeout");
                return Ok(());
            }
            (Some(true), Some(pending)) => anyhow::bail!(
                "{code}: calendar recorded with {pending} pending event changes. Run `{retry}` to resume"
            ),
            (Some(false), _) => anyhow::bail!(
                "{code}: no calendar is recorded. Run `{retry}` to adopt or provision it and resume"
            ),
            _ => {}
        }
    }
    anyhow::bail!("{code}: sync response lost; verification pending. Run `{retry} --dry-run`")
}

fn sync_remedy(outcome: &str, provider_reason: Option<&str>, code: &str) -> Option<String> {
    let retry = format!("navigator project deadline sync --project {code}");
    Some(match outcome {
        "calendar_unprovisioned"
            if matches!(
                provider_reason,
                None | Some(
                    "authentication_failed"
                        | "credential_rejected"
                        | "provider_forbidden"
                        | "missing_configuration"
                )
            ) =>
        {
            format!(
                "the Project has no calendar yet; choose the Firm's Workspace calendar owner and \
             authorize its calendar delegation (docs/third-party-integrations.md), then `{retry}`"
            )
        }
        "provider_unauthorized" => format!(
            "Google Workspace refused the Firm's calendar owner; check its domain-wide \
             delegation for the calendar scope, then `{retry}`"
        ),
        "calendar_unprovisioned" | "provider_unavailable" | "mirror_incomplete" => {
            format!("check the current state with `{retry} --dry-run`, then `{retry}` to resume")
        }
        "recorded_resource_missing" => format!(
            "preserve the recorded calendar ID and check the delegated owner's access with \
             `{retry} --dry-run`"
        ),
        _ => return None,
    })
}

fn apply_visibility(
    object: &mut serde_json::Map<String, Value>,
    visibility: Option<&str>,
    client_lead: Option<i64>,
    creating: bool,
) -> Result<()> {
    match visibility {
        Some("internal") => {
            object.insert("client_lead_days".into(), Value::Null);
        }
        Some("client") if client_lead.is_none() => {
            return Err(anyhow!(
                "client visibility requires --client-lead-days and --internal-lead-days"
            ))
        }
        None if creating => {
            object.insert("client_lead_days".into(), Value::Null);
        }
        Some("client") | None => {}
        Some(_) => return Err(anyhow!("visibility must be internal or client")),
    }
    Ok(())
}

/// The `category` a create or update body carries. An empty value clears it;
/// the portal settles a cleared category from the calendar role and authority
/// kind on create and refuses when neither does. Validation fails fast here
/// so a typo never reaches the store.
fn category_field(category: Option<&str>) -> Result<Option<String>> {
    let category = category.map(str::trim).filter(|value| !value.is_empty());
    if category.is_some_and(|value| !model::project_deadlines::CATEGORIES.contains(&value)) {
        return Err(anyhow!(
            "--category must be one of {}",
            model::project_deadlines::CATEGORIES.join(", ")
        ));
    }
    Ok(category.map(str::to_string))
}

fn insert<T: serde::Serialize>(
    object: &mut serde_json::Map<String, Value>,
    key: &str,
    value: Option<T>,
) {
    if let Some(value) = value {
        object.insert(key.into(), json!(value));
    }
}

/// The filing record of the paper a Deadline or Task tracks.
#[derive(clap::Args, Debug, Default)]
pub struct FilingOpts {
    /// E-filing system the paper goes through, such as efilenv, nyscef, cm-ecf, serv-u, or none.
    #[arg(long, value_parser = efiling_system)]
    efiling_system: Option<String>,
    /// The court's filing code for the paper, such as a motion code.
    #[arg(long, requires = "efiling_system")]
    filing_code: Option<String>,
    /// The court-filing Agent Skill that documents the court, such as clark-county-nv-efiling.
    #[arg(long, requires = "efiling_system")]
    court_skill: Option<String>,
}

impl FilingOpts {
    /// The `filing` field of a request body; `clear` sends `null` to remove the stored record.
    pub(crate) fn field(self, clear: bool) -> Result<Option<Value>> {
        if clear {
            return Ok(Some(Value::Null));
        }
        self.efiling_system
            .map(|efiling_system| {
                model::project_deadlines::FilingRecord {
                    efiling_system,
                    filing_code: self.filing_code,
                    court_skill: self.court_skill,
                }
                .validate()
                .map(|record| json!(record))
                .map_err(|reason| anyhow!("filing: {reason}"))
            })
            .transpose()
    }
}

fn efiling_system(value: &str) -> std::result::Result<String, String> {
    if rules::court_filing::is_efiling_system(value) {
        return Ok(value.to_string());
    }
    let allowed: Vec<_> = rules::court_filing::EFILING_SYSTEMS
        .iter()
        .map(|(id, _)| *id)
        .collect();
    Err(format!("must be one of {}", allowed.join(", ")))
}

fn export_row(base: &str, code: &str, row: &Value, location: Option<&str>) -> Result<String> {
    let url = reqwest::Url::parse(base)?;
    let mut row = row.clone();
    if let Some(location) = location {
        row["location"] = json!(location);
    }
    ics::render(
        &ics::Calendar {
            host: url.host_str().unwrap_or("navigator"),
            base_url: base,
            project_code: code,
        },
        &[row],
    )
    .map_err(|error| anyhow!(error))
}

fn finish_write(
    row: Value,
    base: &str,
    code: &str,
    path: Option<&Path>,
    location: Option<&str>,
) -> Result<Value> {
    if let Some(path) = path {
        let calendar = export_row(base, code, &row, location)?;
        std::fs::write(path, calendar).with_context(|| {
            format!(
                "deadline {} was saved, but calendar export to {} failed",
                row["id"],
                path.display()
            )
        })?;
    }
    Ok(row)
}

/// Replay keys identify a row across edits. Confirm this payload as well as
/// its identity so a lost update cannot be mistaken for an earlier create.
fn matches_create(row: &Value, project: Uuid, key: &str, body: &Value) -> bool {
    let timestamp = |value: &Value| {
        value
            .as_str()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(s.trim()).ok())
    };
    row["project_id"] == json!(project)
        && row["replay_key"] == key
        && row["status"] != "cancelled"
        && row["id"].as_str().is_some_and(|id| !id.is_empty())
        && body.as_object().is_some_and(|fields| {
            fields.iter().all(|(field, requested)| {
                let stored = &row[field];
                match (field.as_str(), requested.as_str().map(str::trim)) {
                    ("due_at", _) => {
                        row["due_on"].is_null()
                            && timestamp(requested).is_some()
                            && timestamp(requested) == timestamp(stored)
                    }
                    ("due_on", _) => {
                        let Ok(saved) = serde_json::from_value::<model::project_deadlines::DueOn>(
                            stored.clone(),
                        ) else {
                            return false;
                        };
                        serde_json::from_value::<model::project_deadlines::DueOnInput>(
                            requested.clone(),
                        )
                        .is_ok_and(|input| {
                            input.date == saved.date
                                && input.cutoff == saved.cutoff
                                && input.timezone.is_none_or(|zone| zone == saved.timezone)
                        })
                    }
                    ("description", Some("")) => stored.is_null(),
                    ("source", Some("")) => stored == "lawyer",
                    (_, Some(text)) => stored == text,
                    _ => stored == requested,
                }
            })
        })
}

/// A response can disappear after the transaction commits. Both attempts use
/// the same Project URL and normalized key, including the final read-back.
async fn create_confirmed(
    client: &reqwest::Client,
    url: &str,
    token: &str,
    project: Uuid,
    body: &Value,
    key: &str,
    timeout: Duration,
) -> Result<Value> {
    for attempt in 0..2 {
        let response = client
            .post(url)
            .bearer_auth(token)
            .json(body)
            .timeout(timeout)
            .send()
            .await;
        if let Ok(response) = response {
            let status = response.status();
            if status.is_success() {
                if let Ok(row) = response.json::<Value>().await {
                    if row["id"].as_str().is_some_and(|id| !id.is_empty()) {
                        return Ok(row);
                    }
                }
            } else if !status.is_server_error() && status != reqwest::StatusCode::REQUEST_TIMEOUT {
                let detail = response.text().await.unwrap_or_default();
                if attempt == 0 {
                    anyhow::bail!("deadline create refused: {status} {detail}");
                }
                // An earlier request might still have committed.
            }
        }
        if let Ok(rows) = call(client.get(url).bearer_auth(token), "verify create").await {
            if let Some(row) = rows.as_array().and_then(|rows| {
                rows.iter()
                    .find(|row| matches_create(row, project, key, body))
            }) {
                return Ok(row.clone());
            }
        }
    }
    anyhow::bail!(
        "deadline create unconfirmed for Project {project}; retry with --replay-key {key}"
    )
}

/// `--owner` takes a Person email or Person UUID.
pub(crate) fn owner_person(input: &str) -> std::result::Result<String, String> {
    let input = input.trim();
    if Uuid::parse_str(input).is_ok() || input.contains('@') {
        return Ok(input.to_string());
    }
    Err("pass a Person email or Person id".into())
}

async fn resolve_owner(base: &str, token: &str, owner: Option<&str>) -> Result<Option<Uuid>> {
    let Some(owner) = owner.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    if let Ok(id) = Uuid::parse_str(owner) {
        return Ok(Some(id));
    }
    remote::find_visible_person(&reqwest::Client::new(), base, token, owner)
        .await?
        .map(|person| person.id)
        .ok_or_else(|| anyhow!("no Person with email `{owner}` — pass a Person email or Person id"))
        .map(Some)
}

pub(crate) fn effort_minutes(input: &str) -> std::result::Result<i32, String> {
    if input == "0" {
        return Ok(0);
    }
    let units = [("m", 1), ("h", 60), ("d", 480)];
    units
        .into_iter()
        .find_map(|(suffix, minutes)| {
            input.strip_suffix(suffix).and_then(|value| {
                value
                    .parse::<i32>()
                    .ok()
                    .filter(|value| *value >= 0)
                    .and_then(|value| value.checked_mul(minutes))
            })
        })
        .ok_or_else(|| {
            "effort must be a nonnegative whole duration such as 30m, 4h, 3d, or 0".into()
        })
}

pub(crate) fn hearing_details(
    duration_minutes: Option<std::num::NonZeroU32>,
    location: Option<String>,
    timezone: Option<chrono_tz::Tz>,
) -> Option<model::project_deadlines::Hearing> {
    (duration_minutes.is_some() || location.is_some() || timezone.is_some()).then_some(
        model::project_deadlines::Hearing {
            duration_minutes,
            location,
            timezone,
            ..Default::default()
        },
    )
}

#[derive(Default)]
pub struct DepositionOptions {
    pub role: Option<model::project_deadlines::DeponentRole>,
    pub taken_by: Option<model::project_deadlines::TakenBy>,
    pub confirm: bool,
    pub prep_file: Option<std::path::PathBuf>,
}

fn prepare_deposition(
    options: DepositionOptions,
    hearing: &mut Option<model::project_deadlines::Hearing>,
    due_at: Option<&str>,
    category: Option<&str>,
) -> Result<Option<Value>> {
    use model::project_deadlines::{Appearance, Category, PreparationDeadline};
    if category != Some("deposition") {
        anyhow::ensure!(
            options.role.is_none() && !options.confirm && options.prep_file.is_none(),
            "use deposition options with --category deposition"
        );
        return Ok(None);
    }
    let start =
        chrono::DateTime::parse_from_rfc3339(due_at.context("a deposition requires --due-at")?)?;
    let details = hearing
        .as_mut()
        .context("specify --hearing-minutes and --hearing-location")?;
    details.appearance = Some(Appearance::Deposition {
        deponent_role: options.role.context("specify --deponent-role")?,
        taken_by: options.taken_by.context("specify --taken-by")?,
    });
    let prep: Vec<PreparationDeadline> = if let Some(path) = options.prep_file {
        serde_json::from_slice(&std::fs::read(path).context("read preparation Tasks")?)
            .context("parse preparation Tasks")?
    } else {
        details.preparation(start)
    };
    details.prep = Some(prep);
    details
        .validate_appearance(Some(Category::Deposition), start)
        .map_err(|error| anyhow!(error))?;
    Ok((!options.confirm).then(|| {
        json!({
            "status": "proposed",
            "due_at": start,
            "hearing": details,
            "next": "Use --confirm to save. Use --prep-file to edit or drop proposed preparation.",
        })
    }))
}

#[allow(clippy::too_many_arguments)]
pub async fn create(
    host: Option<&str>,
    project: Option<&str>,
    title: Option<String>,
    description: Option<String>,
    visibility: Option<String>,
    due_at: Option<String>,
    due_on: Option<model::project_deadlines::DueOnInput>,
    mut hearing: Option<model::project_deadlines::Hearing>,
    deposition: DepositionOptions,
    effort_minutes: Option<i32>,
    filing: FilingOpts,
    authority_kind: String,
    authority: Option<String>,
    source: Option<String>,
    source_document: Option<Uuid>,
    owner: Option<String>,
    calendar_role: String,
    category: Option<String>,
    internal_lead_days: Option<i64>,
    client_lead_days: Option<i64>,
    reminders: Option<String>,
    replay_key: Option<String>,
    ics_path: Option<&Path>,
    location: Option<&str>,
) -> ExitCode {
    finish(
        async {
            if title.as_deref().is_none_or(|title| title.trim().is_empty()) {
                return Err(anyhow!("--title must name what is due"));
            }
            if let Some(preview) = prepare_deposition(
                deposition,
                &mut hearing,
                due_at.as_deref(),
                category.as_deref(),
            )? {
                return Ok(preview);
            }
            let (base, token, id, code) = coordinates_with_code(host, project).await?;
            let owner = resolve_owner(&base, &token, owner.as_deref()).await?;
            let mut body = serde_json::Map::new();
            let object = &mut body;
            insert(object, "due_at", due_at);
            insert(object, "due_on", due_on);
            insert(object, "hearing", hearing);
            insert(object, "effort_minutes", effort_minutes);
            insert(object, "filing", filing.field(false)?);
            insert(object, "authority_kind", Some(authority_kind));
            insert(object, "calendar_role", Some(calendar_role));
            insert(object, "title", title);
            insert(object, "description", description);
            insert(object, "category", category_field(category.as_deref())?);
            insert(object, "authority", authority);
            insert(object, "source", source);
            insert(object, "source_document_id", source_document);
            insert(object, "owner_person_id", owner);
            insert(object, "internal_lead_days", internal_lead_days);
            insert(object, "client_lead_days", client_lead_days);
            if let Some(raw) = reminders.as_deref() {
                object.insert("reminder_minutes".into(), reminder_field(raw, false)?);
            }
            let key = replay_key
                .as_deref()
                .map(str::trim)
                .filter(|key| !key.is_empty())
                .map_or_else(|| Uuid::now_v7().to_string(), str::to_owned);
            insert(object, "replay_key", Some(&key));
            apply_visibility(object, visibility.as_deref(), client_lead_days, true)?;
            let row = create_confirmed(
                &reqwest::Client::new(),
                &format!("{base}/app/api/projects/{id}/deadlines"),
                &token,
                id,
                &Value::Object(body),
                &key,
                Duration::from_secs(30),
            )
            .await?;
            finish_write(row, &base, &code, ics_path, location)
        }
        .await,
    )
}

/// `--reminders` as the API takes it: `1w,4d,1d,5h,30m` or bare minutes, `none` for no reminder, and on update
/// `default` (null) for the deadline kind's default.
fn reminder_field(raw: &str, update: bool) -> anyhow::Result<Value> {
    let raw = raw.trim();
    if raw.eq_ignore_ascii_case("default") {
        return if update {
            Ok(Value::Null)
        } else {
            Err(anyhow!("--reminders default is the same as leaving it out"))
        };
    }
    if raw.eq_ignore_ascii_case("none") {
        return Ok(json!([]));
    }
    let mut minutes = Vec::new();
    for part in raw.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (number, unit) = part.split_at(
            part.find(|c: char| !c.is_ascii_digit())
                .unwrap_or(part.len()),
        );
        let n: i64 = number
            .parse()
            .map_err(|_| anyhow!("--reminders: {part:?} is not like 1w, 4d, 5h or 30m"))?;
        let unit = match unit.trim() {
            "" | "m" | "min" => "minutes",
            "h" => "hours",
            "d" => "days",
            "w" => "weeks",
            _ => {
                return Err(anyhow!(
                    "--reminders: {part:?} is not like 1w, 4d, 5h or 30m"
                ))
            }
        };
        minutes.push(
            model::reminders::from_amount(n, unit)
                .ok_or_else(|| anyhow!("--reminders: {part:?} is too large"))?,
        );
    }
    let list =
        model::reminders::clean(&minutes).map_err(|reason| anyhow!("--reminders: {reason}"))?;
    Ok(json!(list))
}

#[allow(clippy::too_many_arguments)]
pub async fn update(
    host: Option<&str>,
    project: Option<&str>,
    id: Uuid,
    title: Option<String>,
    description: Option<String>,
    visibility: Option<String>,
    due_at: Option<String>,
    due_on: Option<model::project_deadlines::DueOnInput>,
    hearing: Option<model::project_deadlines::Hearing>,
    effort_minutes: Option<i32>,
    filing: FilingOpts,
    clear_filing: bool,
    authority_kind: Option<String>,
    authority: Option<String>,
    source: Option<String>,
    source_document: Option<Uuid>,
    owner: Option<String>,
    calendar_role: Option<String>,
    category: Option<String>,
    internal_lead_days: Option<i64>,
    client_lead_days: Option<i64>,
    reminders: Option<String>,
    ics_path: Option<&Path>,
    location: Option<&str>,
) -> ExitCode {
    finish(
        async {
            let (base, token, project_id, code) = coordinates_with_code(host, project).await?;
            let owner = resolve_owner(&base, &token, owner.as_deref()).await?;
            let mut body = serde_json::Map::new();
            let object = &mut body;
            insert(object, "title", title);
            insert(object, "due_at", due_at);
            insert(object, "due_on", due_on);
            insert(object, "hearing", hearing);
            insert(object, "effort_minutes", effort_minutes);
            insert(object, "filing", filing.field(clear_filing)?);
            insert(object, "authority_kind", authority_kind);
            insert(object, "authority", authority);
            insert(object, "source", source);
            insert(object, "source_document_id", source_document);
            insert(object, "owner_person_id", owner);
            insert(object, "calendar_role", calendar_role);
            // Absent flag preserves the stored category; an empty value
            // clears it. The portal's double-Option carries the difference.
            if let Some(raw) = category.as_deref() {
                object.insert("category".into(), json!(category_field(Some(raw))?));
            }
            insert(object, "internal_lead_days", internal_lead_days);
            insert(object, "client_lead_days", client_lead_days);
            insert(object, "description", description);
            if let Some(raw) = reminders.as_deref() {
                object.insert("reminder_minutes".into(), reminder_field(raw, true)?);
            }
            apply_visibility(object, visibility.as_deref(), client_lead_days, false)?;
            let row = call(
                reqwest::Client::new()
                    .patch(format!(
                        "{base}/app/api/projects/{project_id}/deadlines/{id}"
                    ))
                    .bearer_auth(token)
                    .json(&body),
                "update",
            )
            .await?;
            finish_write(row, &base, &code, ics_path, location)
        }
        .await,
    )
}

/// One open Deadline a close has to resolve.
pub(crate) struct OpenDeadline {
    pub id: Uuid,
    pub title: String,
}

/// What `project close` does with each open Deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DeadlineChoice {
    Complete,
    Cancel,
    Keep,
}

impl DeadlineChoice {
    fn verb(self) -> Option<&'static str> {
        match self {
            Self::Complete => Some("complete"),
            Self::Cancel => Some("cancel"),
            Self::Keep => None,
        }
    }

    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Complete => "complete",
            Self::Cancel => "cancel",
            Self::Keep => "keep",
        }
    }
}

/// Open rows from a Project deadline list. Other statuses are already resolved.
pub(crate) fn open_deadlines_from(rows: &[Value]) -> Vec<OpenDeadline> {
    rows.iter()
        .filter(|row| row.get("status").and_then(Value::as_str) == Some("open"))
        .filter_map(|row| {
            let id = row
                .get("id")
                .and_then(Value::as_str)
                .and_then(|value| Uuid::parse_str(value).ok())?;
            let title = row
                .get("title")
                .and_then(Value::as_str)
                .filter(|title| !title.is_empty())
                .unwrap_or("Deadline")
                .to_string();
            Some(OpenDeadline { id, title })
        })
        .collect()
}

/// A non-interactive close applies one choice to every open Deadline. With no
/// choice, the close is refused and the open rows are named.
pub(crate) fn scripted_deadline_plan(
    open: &[OpenDeadline],
    choice: Option<DeadlineChoice>,
) -> Result<Vec<(Uuid, DeadlineChoice)>> {
    if open.is_empty() {
        return Ok(Vec::new());
    }
    let Some(choice) = choice else {
        let listed = open
            .iter()
            .map(|row| format!("  {} {}", row.id, row.title))
            .collect::<Vec<_>>()
            .join("\n");
        anyhow::bail!(
            "open Deadlines need a choice before this Project can close. Pass --deadlines complete, --deadlines cancel, or --deadlines keep.\n{listed}"
        );
    };
    Ok(open.iter().map(|row| (row.id, choice)).collect())
}

pub(crate) async fn fetch_open_deadlines(
    host: Option<&str>,
    code: &str,
) -> Result<Vec<OpenDeadline>> {
    let (base, token, id, _) = coordinates_with_code(host, Some(code)).await?;
    let rows = call(
        reqwest::Client::new()
            .get(format!("{base}/app/api/projects/{id}/deadlines"))
            .bearer_auth(token),
        "list",
    )
    .await?;
    let rows = rows
        .as_array()
        .ok_or_else(|| anyhow!("deadline list is not an array"))?;
    Ok(open_deadlines_from(rows))
}

pub(crate) async fn apply_deadline_plan(
    host: Option<&str>,
    code: &str,
    plan: &[(Uuid, DeadlineChoice)],
) -> Result<()> {
    if plan.iter().all(|(_, choice)| choice.verb().is_none()) {
        return Ok(());
    }
    let (base, token, project_id, _) = coordinates_with_code(host, Some(code)).await?;
    for (id, choice) in plan {
        if let Some(verb) = choice.verb() {
            post_transition(&base, &token, project_id, *id, verb).await?;
        }
    }
    Ok(())
}

/// Ask for complete, cancel, or keep on each open Deadline.
pub(crate) fn prompt_deadline_plan(open: &[OpenDeadline]) -> Result<Vec<(Uuid, DeadlineChoice)>> {
    read_deadline_plan(open, &mut std::io::stdin().lock())
}

fn read_deadline_plan(
    open: &[OpenDeadline],
    input: &mut impl std::io::BufRead,
) -> Result<Vec<(Uuid, DeadlineChoice)>> {
    use std::io::Write;
    let mut plan = Vec::new();
    for row in open {
        eprint!(
            "Deadline {} {} is open. complete, cancel, or keep? ",
            row.id, row.title
        );
        std::io::stderr().flush()?;
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            anyhow::bail!("deadline choice ended before {}", row.id);
        }
        let choice = match line.trim() {
            "complete" => DeadlineChoice::Complete,
            "cancel" => DeadlineChoice::Cancel,
            "keep" => DeadlineChoice::Keep,
            other => anyhow::bail!("deadline choice `{other}` is not complete, cancel, or keep"),
        };
        plan.push((row.id, choice));
    }
    Ok(plan)
}

pub async fn complete(host: Option<&str>, project: Option<&str>, id: Uuid) -> ExitCode {
    transition(host, project, id, "complete").await
}

pub async fn cancel(host: Option<&str>, project: Option<&str>, id: Uuid) -> ExitCode {
    transition(host, project, id, "cancel").await
}

pub async fn reopen(host: Option<&str>, project: Option<&str>, id: Uuid) -> ExitCode {
    transition(host, project, id, "reopen").await
}

async fn transition(host: Option<&str>, project: Option<&str>, id: Uuid, verb: &str) -> ExitCode {
    finish(
        async {
            let (base, token, project_id) = coordinates(host, project).await?;
            post_transition(&base, &token, project_id, id, verb).await
        }
        .await,
    )
}

/// `POST …/deadlines/{id}/{complete|cancel|reopen}`. The handler takes no body, but
/// the production load balancer answers a bodyless POST with
/// `411 Length Required`, so the request says `Content-Length: 0` outright.
async fn post_transition(
    base: &str,
    token: &str,
    project_id: Uuid,
    id: Uuid,
    verb: &str,
) -> Result<Value> {
    call(
        reqwest::Client::new()
            .post(format!(
                "{base}/app/api/projects/{project_id}/deadlines/{id}/{verb}"
            ))
            .bearer_auth(token),
        verb,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::{annotate_row, apply_visibility, export_row, finish_write, post_transition};
    use uuid::Uuid;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn only_a_request_timeout_counts_as_a_lost_sync_response() {
        assert!(!super::timed_out(&anyhow::anyhow!("refused")));
        let refused = reqwest::Client::new()
            .get("http://127.0.0.1:9/")
            .send()
            .await
            .unwrap_err();
        assert!(!super::timed_out(&refused.into()));
    }

    #[test]
    fn a_scripted_close_names_open_deadlines_until_a_choice_is_given() {
        let id = Uuid::now_v7();
        let rows = vec![
            serde_json::json!({"id": id, "status": "open", "title": "Answer"}),
            serde_json::json!({"id": Uuid::now_v7(), "status": "complete", "title": "Done"}),
        ];
        let open = super::open_deadlines_from(&rows);
        assert_eq!(open.len(), 1);
        let error = super::scripted_deadline_plan(&open, None).unwrap_err();
        let message = error.to_string();
        assert!(
            message.contains(&id.to_string())
                && message.contains("Answer")
                && message.contains("--deadlines"),
            "{message}"
        );
        let plan = super::scripted_deadline_plan(&open, Some(super::DeadlineChoice::Keep)).unwrap();
        assert_eq!(plan, vec![(id, super::DeadlineChoice::Keep)]);
        assert!(super::scripted_deadline_plan(&[], None).unwrap().is_empty());
    }

    #[test]
    fn an_interactive_close_reads_one_choice_per_open_deadline() {
        use super::DeadlineChoice::{Cancel, Complete, Keep};
        let open: Vec<_> = (0..3)
            .map(|_| super::OpenDeadline {
                id: Uuid::now_v7(),
                title: "Synthetic deadline".into(),
            })
            .collect();
        let read = |answers: &str| super::read_deadline_plan(&open, &mut answers.as_bytes());
        assert_eq!(
            read("complete\n cancel \nkeep\n").unwrap(),
            vec![
                (open[0].id, Complete),
                (open[1].id, Cancel),
                (open[2].id, Keep)
            ]
        );
        assert!(read("complete\n")
            .unwrap_err()
            .to_string()
            .contains("ended before"));
        assert!(read("archive\n")
            .unwrap_err()
            .to_string()
            .contains("`archive` is not complete, cancel, or keep"));
    }

    /// Standard input that ends leaves every Deadline undecided. The fresh
    /// process has no terminal to read.
    #[test]
    fn a_close_prompt_reads_standard_input() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_close_prompt_reads_standard_input"
        )) {
            return;
        }
        assert!(super::prompt_deadline_plan(&[]).unwrap().is_empty());
        let id = Uuid::new_v4();
        let open = super::open_deadlines_from(&[
            serde_json::json!({"id": id, "status": "open", "title": "File the reply"}),
        ]);
        let error = super::prompt_deadline_plan(&open).unwrap_err().to_string();
        assert_eq!(error, format!("deadline choice ended before {id}"));
    }

    /// A front end that refuses a POST without `Content-Length`, the way the
    /// production load balancer does, must still let every transition through.
    #[tokio::test]
    async fn transitions_pass_a_front_end_that_requires_content_length() {
        let server = MockServer::start().await;
        let project_id = Uuid::new_v4();
        let id = Uuid::new_v4();
        for verb in ["complete", "cancel", "reopen"] {
            let route = format!("/app/api/projects/{project_id}/deadlines/{id}/{verb}");
            Mock::given(method("POST"))
                .and(path(route.clone()))
                .and(header("content-length", "0"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({ "status": verb })),
                )
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(411).set_body_string("Length Required"))
                .with_priority(10)
                .mount(&server)
                .await;
        }

        for verb in ["complete", "cancel", "reopen"] {
            let row = post_transition(&server.uri(), "a-token", project_id, id, verb)
                .await
                .expect(verb);
            assert_eq!(row["status"], verb);
        }
    }

    #[test]
    fn effort_is_a_whole_duration_and_a_deposition_proposal_names_the_deponent() {
        use model::project_deadlines::{DeponentRole, Hearing, TakenBy};
        use std::num::NonZeroU32;

        assert_eq!(super::effort_minutes("0").unwrap(), 0);
        assert_eq!(super::effort_minutes("30m").unwrap(), 30);
        assert_eq!(super::effort_minutes("4h").unwrap(), 240);
        assert_eq!(super::effort_minutes("3d").unwrap(), 1440);
        assert!(super::effort_minutes("2w")
            .unwrap_err()
            .contains("nonnegative whole duration"));
        assert!(super::effort_minutes("-1m").is_err());

        let refused = super::prepare_deposition(
            super::DepositionOptions {
                role: Some(DeponentRole::Party),
                ..super::DepositionOptions::default()
            },
            &mut None,
            None,
            Some("hearing"),
        )
        .unwrap_err();
        assert!(refused.to_string().contains("use deposition options"));

        let mut hearing = Some(Hearing {
            duration_minutes: NonZeroU32::new(90),
            location: Some("Zoom".into()),
            ..Hearing::default()
        });
        let proposed = super::prepare_deposition(
            super::DepositionOptions {
                role: Some(DeponentRole::Party),
                taken_by: Some(TakenBy::Firm),
                confirm: false,
                prep_file: None,
            },
            &mut hearing,
            Some("2026-06-01T15:00:00Z"),
            Some("deposition"),
        )
        .unwrap()
        .expect("proposal");
        assert_eq!(proposed["status"], "proposed");
        assert!(proposed["hearing"]["prep"]
            .as_array()
            .is_some_and(|prep| !prep.is_empty()));

        let prep = tempfile::NamedTempFile::new().expect("prep file");
        std::fs::write(
            prep.path(),
            r#"[{"title":"Outline","due_at":"2026-05-01T15:00:00Z","effort_minutes":30}]"#,
        )
        .expect("write prep");
        let saved = super::prepare_deposition(
            super::DepositionOptions {
                role: Some(DeponentRole::Expert),
                taken_by: Some(TakenBy::Opponent),
                confirm: true,
                prep_file: Some(prep.path().to_path_buf()),
            },
            &mut hearing,
            Some("2026-06-01T15:00:00Z"),
            Some("deposition"),
        )
        .unwrap();
        assert!(saved.is_none());
        let details = hearing.expect("hearing");
        assert_eq!(details.prep.expect("prep")[0].title, "Outline");

        // A deposition with no place to attend cannot be proposed.
        let mut nowhere = Some(Hearing {
            duration_minutes: NonZeroU32::new(90),
            ..Hearing::default()
        });
        let refused = super::prepare_deposition(
            super::DepositionOptions {
                role: Some(DeponentRole::Party),
                taken_by: Some(TakenBy::Firm),
                confirm: false,
                prep_file: None,
            },
            &mut nowhere,
            Some("2026-06-01T15:00:00Z"),
            Some("deposition"),
        )
        .unwrap_err();
        assert!(refused.to_string().contains("duration and location"));
    }

    #[test]
    fn row_export_preserves_the_event_and_ephemeral_location() {
        let row = serde_json::json!({"id":"deadline-1", "due_at":"2026-11-02T17:00:00-08:00", "updated_at":"2026-10-26T00:00:00Z", "status":"open", "title":"Response"});
        let calendar = export_row(
            "https://example.test",
            "sample",
            &row,
            Some("https://court.test/join?a=1,b=2"),
        )
        .unwrap();
        assert!(calendar.contains("UID:deadline-1@example.test\r\n"));
        assert!(calendar.contains("LOCATION:https://court.test/join?a=1\\,b=2\r\n"));
        assert_eq!(calendar.matches("BEGIN:VEVENT").count(), 1);
        assert!(row.get("location").is_none());
    }
    #[test]
    fn failed_export_reports_that_the_deadline_was_saved() {
        let row = serde_json::json!({"id":"saved-row", "due_at":"2026-11-02T17:00:00-08:00"});
        let directory = tempfile::tempdir().unwrap();
        let missing_parent = directory.path().join("missing/event.ics");
        let error = finish_write(
            row,
            "https://example.test",
            "sample",
            Some(&missing_parent),
            None,
        )
        .unwrap_err();
        assert!(error.to_string().contains("saved-row"));
        assert!(error.to_string().contains("was saved"));
    }
    #[test]
    fn visibility_is_a_projection_of_the_client_lead() {
        let mut body = serde_json::json!({"client_lead_days": 3});
        apply_visibility(
            body.as_object_mut().unwrap(),
            Some("internal"),
            Some(3),
            false,
        )
        .unwrap();
        assert!(body["client_lead_days"].is_null());
        annotate_row(&mut body);
        assert_eq!(body["visibility"], "internal");
        assert!(
            apply_visibility(body.as_object_mut().unwrap(), Some("client"), None, false).is_err()
        );
        let mut client = serde_json::json!({"client_lead_days": 3});
        apply_visibility(
            client.as_object_mut().unwrap(),
            Some("client"),
            Some(3),
            true,
        )
        .unwrap();
        annotate_row(&mut client);
        assert_eq!(client["visibility"], "client");
        apply_visibility(client.as_object_mut().unwrap(), None, Some(3), true).unwrap();
        assert!(client["client_lead_days"].is_null());
        let error = apply_visibility(client.as_object_mut().unwrap(), Some("public"), None, true)
            .unwrap_err();
        assert_eq!(error.to_string(), "visibility must be internal or client");
        let mut rows = serde_json::json!([{"category": null, "client_lead_days": 3}]);
        annotate_row(&mut rows);
        assert_eq!(rows[0]["category_review_required"], true);
        assert_eq!(rows[0]["visibility"], "client");
    }

    use crate::projects::test_login::{answer, site};
    use serde_json::json;
    use std::process::ExitCode;
    use wiremock::matchers::{body_json, query_param};

    const CODE: &str = "sample-matter";

    #[test]
    fn civil_date_recovery_accepts_the_inherited_zone_and_preserves_the_due_kind() {
        let project = Uuid::now_v7();
        let row = json!({"id":"saved", "project_id":project, "replay_key":"retry",
            "due_at":"2030-07-17T04:00:00Z",
            "due_on":{"date":"2030-07-16","timezone":"America/New_York"}});
        let matches = |body| super::matches_create(&row, project, "retry", &body);
        assert!(matches(json!({"due_on":{"date":"2030-07-16"}})));
        assert!(!matches(
            json!({"due_on":{"date":"2030-07-16","timezone":"America/Chicago"}})
        ));
        assert!(!matches(json!({"due_at":"2030-07-17T04:00:00Z"})));
    }

    #[test]
    fn a_replayed_create_matches_only_its_own_saved_fields() {
        let project = Uuid::now_v7();
        let row = json!({"id": "saved", "project_id": project, "replay_key": "retry",
            "status": "open", "due_at": "2030-07-17T04:00:00Z", "due_on": null,
            "description": null, "source": "lawyer", "title": "Answer due", "reminder_minutes": [60]});
        let matches = |body| super::matches_create(&row, project, "retry", &body);
        assert!(matches(json!({"due_at": " 2030-07-17T04:00:00+00:00 ",
            "description": "", "source": "", "title": "Answer due", "reminder_minutes": [60]})));
        assert!(!matches(json!({"due_at": "not a time"})));
        assert!(!matches(json!({"due_on": {"date": "2030-07-16"}})));
        assert!(!matches(json!({"title": "Reply due"})));
        assert!(!matches(json!({"reminder_minutes": [30]})));
        assert!(!super::matches_create(&row, project, "other", &json!({})));
    }

    async fn matter() -> (MockServer, crate::projects::test_login::Login, String) {
        let id = Uuid::new_v4();
        let (server, login) = site(json!([{"id": id, "code": CODE}])).await;
        (server, login, format!("/app/api/projects/{id}/deadlines"))
    }

    #[tokio::test]
    async fn list_and_ics_read_the_project_rows_and_refuse_a_failed_read() {
        let (server, _login, door) = matter().await;
        let host = server.uri();
        // `list` reads the cross-matter batch: an unreadable batch is named
        // and exits 1, never an all-clear.
        let mut narrowed = options(Some(host.clone()), false);
        narrowed.project = Some(CODE.into());
        assert_eq!(super::list(narrowed).await, ExitCode::from(1));
        let id = Uuid::new_v4();
        answer(
            &server,
            "GET",
            deadline_brief::INVENTORY_PATH,
            200,
            json!({
                "projects": [{"id": id, "code": CODE, "name": "Synthetic", "status": "open"}],
                "deadlines": [{"id": Uuid::new_v4(), "project_id": id,
                    "due_at": "2026-11-02T17:00:00-08:00", "status": "open"}],
            }),
        )
        .await;
        let mut narrowed = options(Some(host.clone()), false);
        narrowed.project = Some(CODE.into());
        assert_eq!(super::list(narrowed).await, ExitCode::SUCCESS);
        // `ics` still reads the one Project's rows through its own door.
        let rows = json!([{
            "id": "deadline-1", "due_at": "2026-11-02T17:00:00-08:00",
            "updated_at": "2026-10-26T00:00:00Z", "status": "open", "title": "Response",
            "category": null, "client_lead_days": null,
        }]);
        answer(&server, "GET", &door, 200, rows).await;
        assert_eq!(super::ics(Some(&host), Some(CODE)).await, ExitCode::SUCCESS);
        assert_eq!(
            super::ics(Some(&host), Some("absent")).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn ics_refuses_a_deadline_list_that_is_not_an_array() {
        let (server, _login, door) = matter().await;
        let host = server.uri();
        // A row with no id cannot be named in a calendar either.
        for rows in [json!({"rows": []}), json!([{"title": "Reply"}])] {
            let _rows = Mock::given(method("GET"))
                .and(path(door.as_str()))
                .respond_with(ResponseTemplate::new(200).set_body_json(rows))
                .mount_as_scoped(&server)
                .await;
            assert_eq!(super::ics(Some(&host), Some(CODE)).await, ExitCode::FAILURE);
        }
        let error = export_row(&host, CODE, &json!({}), None).unwrap_err();
        assert_eq!(error.to_string(), "a deadline row has no id");
    }

    #[tokio::test]
    async fn ambiguous_create_reconciles_the_project_key_before_retrying() {
        use std::sync::{Arc, Mutex};
        use std::time::Duration;

        let id = Uuid::new_v4();
        let project = Uuid::new_v4();
        let client = reqwest::Client::new();
        let row = json!({"id": id, "project_id": project, "replay_key": "retry"});
        let body = json!({"replay_key": "retry"});
        for commit_first in [true, false] {
            let server = MockServer::start().await;
            let url = format!("{}/app/api/projects/{project}/deadlines", server.uri());
            let rows = Arc::new(Mutex::new(Vec::new()));
            let stored = rows.clone();
            let saved = row.clone();
            Mock::given(method("POST"))
                .and(body_json(body.clone()))
                .respond_with(move |_: &wiremock::Request| {
                    if commit_first {
                        stored.lock().unwrap().push(saved.clone());
                    }
                    ResponseTemplate::new(201).set_delay(Duration::from_secs(2))
                })
                .up_to_n_times(1)
                .mount(&server)
                .await;
            let stored = rows.clone();
            let saved = row.clone();
            Mock::given(method("POST"))
                .and(body_json(body.clone()))
                .respond_with(move |_: &wiremock::Request| {
                    let mut rows = stored.lock().unwrap();
                    if rows.is_empty() {
                        rows.push(saved.clone());
                    }
                    ResponseTemplate::new(201).set_body_json(&rows[0])
                })
                .mount(&server)
                .await;
            let stored = rows.clone();
            Mock::given(method("GET"))
                .respond_with(move |_: &wiremock::Request| {
                    ResponseTemplate::new(200).set_body_json(&*stored.lock().unwrap())
                })
                .mount(&server)
                .await;
            let create = || {
                super::create_confirmed(
                    &client,
                    &url,
                    "token",
                    project,
                    &body,
                    "retry",
                    Duration::from_millis(200),
                )
            };
            assert_eq!(create().await.unwrap(), row);
            assert_eq!(rows.lock().unwrap().len(), 1);
            let requests = server.received_requests().await.unwrap();
            assert_eq!(requests.len(), if commit_first { 2 } else { 3 });
            let (first, second) = tokio::join!(create(), create());
            assert_eq!(first.unwrap(), row);
            assert_eq!(second.unwrap(), row);
            assert_eq!(rows.lock().unwrap().len(), 1);
        }
    }

    #[tokio::test]
    async fn unavailable_verification_returns_the_same_key_after_two_attempts() {
        let server = MockServer::start().await;
        let project = Uuid::now_v7();
        let url = format!("{}/app/api/projects/{project}/deadlines", server.uri());
        let body = json!({"replay_key":"retry","title":"Synthetic deadline"});
        Mock::given(method("POST"))
            .and(body_json(&body))
            .respond_with(ResponseTemplate::new(504))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .expect(2)
            .mount(&server)
            .await;
        let error = super::create_confirmed(
            &reqwest::Client::new(),
            &url,
            "token",
            project,
            &body,
            "retry",
            std::time::Duration::from_secs(1),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("unconfirmed"));
        assert!(error.to_string().contains("--replay-key retry"));
    }

    /// An answer that names no row is not a saved Deadline, and a refusal of
    /// the retry does not prove that the first request was lost.
    #[tokio::test]
    async fn an_unnamed_row_and_a_refused_retry_leave_the_create_unconfirmed() {
        let server = MockServer::start().await;
        let project = Uuid::now_v7();
        let url = format!("{}/app/api/projects/{project}/deadlines", server.uri());
        for (first, retried) in [
            (
                ResponseTemplate::new(200).set_body_json(json!({"id": ""})),
                409,
            ),
            (ResponseTemplate::new(200).set_body_string("saved"), 200),
        ] {
            server.reset().await;
            Mock::given(method("POST"))
                .respond_with(first)
                .up_to_n_times(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(retried))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .expect(2)
                .mount(&server)
                .await;
            let error = super::create_confirmed(
                &reqwest::Client::new(),
                &url,
                "token",
                project,
                &json!({"replay_key": "retry", "title": "Synthetic deadline"}),
                "retry",
                std::time::Duration::from_secs(5),
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains("unconfirmed"));
            server.verify().await;
        }
    }

    #[tokio::test]
    async fn create_sends_only_supplied_fields_and_exports_the_saved_row() {
        let (server, _login, door) = matter().await;
        let (document, owner) = (Uuid::new_v4(), Uuid::new_v4());
        Mock::given(method("POST"))
            .and(path(door))
            .and(body_json(json!({
                "due_at": "2026-11-02T17:00:00-08:00",
                "authority_kind": "contract",
                "calendar_role": "firm",
                "title": "Response",
                "description": "Served by mail",
                "category": "internal",
                "authority": "Synthetic agreement",
                "source": "lawyer",
                "source_document_id": document,
                "owner_person_id": owner,
                "internal_lead_days": 7,
                "client_lead_days": 3,
                "reminder_minutes": [1440, 60],
                "replay_key": "replay-1",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "deadline-1", "due_at": "2026-11-02T17:00:00-08:00",
                "updated_at": "2026-10-26T00:00:00Z", "status": "open", "title": "Response",
            })))
            .mount(&server)
            .await;
        let host = server.uri();
        let directory = tempfile::tempdir().unwrap();
        let calendar = directory.path().join("event.ics");
        let create = |title: Option<&str>, category: &str, visibility: &str| {
            super::create(
                Some(&host),
                Some(CODE),
                title.map(str::to_owned),
                Some("Served by mail".into()),
                Some(visibility.into()),
                Some("2026-11-02T17:00:00-08:00".into()),
                None,
                None,
                super::DepositionOptions::default(),
                None,
                super::FilingOpts::default(),
                "contract".into(),
                Some("Synthetic agreement".into()),
                Some("lawyer".into()),
                Some(document),
                Some(owner.to_string()),
                "firm".into(),
                Some(category.into()),
                Some(7),
                Some(3),
                Some("1h, 1d".into()),
                Some("replay-1".into()),
                Some(&calendar),
                Some("Courtroom 4"),
            )
        };
        assert_eq!(
            create(Some("  "), "internal", "client").await,
            ExitCode::FAILURE
        );
        assert_eq!(
            create(Some("Response"), "nonsense", "client").await,
            ExitCode::FAILURE
        );
        assert_eq!(
            create(Some("Response"), "internal", "public").await,
            ExitCode::FAILURE
        );
        // A refusal the site gives on the first attempt is final.
        assert_eq!(
            create(Some("Response"), "court", "client").await,
            ExitCode::FAILURE
        );
        assert!(!calendar.exists());
        assert_eq!(
            create(Some("Response"), "internal", "client").await,
            ExitCode::SUCCESS
        );
        let exported = std::fs::read_to_string(&calendar).unwrap();
        assert!(exported.contains("LOCATION:Courtroom 4\r\n"), "{exported}");
    }

    /// A deposition without its duration and location is refused; one that is
    /// not confirmed prints its proposal. Neither reaches the site.
    #[tokio::test]
    async fn an_unconfirmed_deposition_never_reaches_the_site() {
        let (server, _login, _door) = matter().await;
        let host = server.uri();
        let deposition = |hearing| {
            super::create(
                Some(&host),
                Some(CODE),
                Some("Deposition of the records custodian".into()),
                None,
                None,
                Some("2026-11-02T09:00:00-08:00".into()),
                None,
                hearing,
                super::DepositionOptions {
                    role: Some(model::project_deadlines::DeponentRole::NonParty),
                    taken_by: Some(model::project_deadlines::TakenBy::Firm),
                    ..super::DepositionOptions::default()
                },
                None,
                super::FilingOpts::default(),
                "contract".into(),
                None,
                None,
                None,
                None,
                "firm".into(),
                Some("deposition".into()),
                None,
                None,
                None,
                None,
                None,
                None,
            )
        };
        let sent = server.received_requests().await.unwrap().len();
        assert_eq!(deposition(None).await, ExitCode::FAILURE);
        let hearing = serde_json::from_value(json!({
            "duration_minutes": 60, "location": "Conference room", "timezone": "America/Los_Angeles",
        }));
        assert_eq!(deposition(Some(hearing.unwrap())).await, ExitCode::SUCCESS);
        assert_eq!(server.received_requests().await.unwrap().len(), sent);
    }

    #[tokio::test]
    async fn update_patches_named_fields_and_an_empty_category_clears_it() {
        let (server, _login, door) = matter().await;
        let id = Uuid::new_v4();
        let (document, owner) = (Uuid::new_v4(), Uuid::new_v4());
        let named = json!({
                "title": "Reply",
                "due_at": "2026-11-09T17:00:00-08:00",
                "authority_kind": "rule",
                "authority": "Local rule 7",
                "source": "lawyer",
                "effort_minutes": 45,
                "source_document_id": document,
                "owner_person_id": owner,
                "calendar_role": "client",
                "category": null,
                "internal_lead_days": 5,
                "client_lead_days": null,
                "reminder_minutes": null,
                "description": "Moved by stipulation",
        });
        let mut kept = named.clone();
        for unnamed in ["category", "reminder_minutes"] {
            kept.as_object_mut().unwrap().remove(unnamed);
        }
        for body in [named, kept] {
            Mock::given(method("PATCH"))
                .and(path(format!("{door}/{id}")))
                .and(body_json(body))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": id})))
                .expect(1)
                .mount(&server)
                .await;
        }
        let host = server.uri();
        let update = |category: Option<&str>, reminders: Option<&str>| {
            super::update(
                Some(&host),
                Some(CODE),
                id,
                Some("Reply".into()),
                Some("Moved by stipulation".into()),
                Some("internal".into()),
                Some("2026-11-09T17:00:00-08:00".into()),
                None,
                None,
                Some(45),
                super::FilingOpts::default(),
                false,
                Some("rule".into()),
                Some("Local rule 7".into()),
                Some("lawyer".into()),
                Some(document),
                Some(owner.to_string()),
                Some("client".into()),
                category.map(str::to_owned),
                Some(5),
                Some(2),
                reminders.map(str::to_owned),
                None,
                None,
            )
        };
        assert_eq!(update(Some(""), Some("default")).await, ExitCode::SUCCESS);
        assert_eq!(update(None, None).await, ExitCode::SUCCESS);
        assert_eq!(
            update(Some("nonsense"), Some("default")).await,
            ExitCode::FAILURE
        );
        assert_eq!(update(Some(""), Some("sometimes")).await, ExitCode::FAILURE);
    }

    #[test]
    fn owner_person_accepts_an_email_or_id() {
        let id = Uuid::new_v4().to_string();
        assert_eq!(
            super::owner_person("lawyer@example.test").unwrap(),
            "lawyer@example.test"
        );
        assert_eq!(super::owner_person(&id).unwrap(), id);
        let refused = super::owner_person("not-an-id").unwrap_err();
        assert!(
            refused.contains("Person email") && refused.contains("Person id"),
            "{refused}"
        );
    }

    #[tokio::test]
    async fn resolve_owner_looks_up_a_person_email() {
        let server = MockServer::start().await;
        let owner = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .and(query_param("filter[email]", "lawyer@example.test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "id": owner,
                "email": "lawyer@example.test",
                "name": "Synthetic Lawyer",
                "role": "lawyer",
            }])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .and(query_param("filter[email]", "missing@example.test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        assert_eq!(
            super::resolve_owner(&server.uri(), "token", Some("lawyer@example.test"))
                .await
                .unwrap(),
            Some(owner)
        );
        assert_eq!(
            super::resolve_owner(&server.uri(), "token", Some(&owner.to_string()))
                .await
                .unwrap(),
            Some(owner)
        );
        assert_eq!(
            super::resolve_owner(&server.uri(), "token", None)
                .await
                .unwrap(),
            None
        );
        let missing = super::resolve_owner(&server.uri(), "token", Some("missing@example.test"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            missing.contains("no Person with email `missing@example.test`"),
            "{missing}"
        );
    }

    #[tokio::test]
    async fn create_resolves_an_owner_email_to_the_person_id() {
        let (server, _login, door) = matter().await;
        let owner = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .and(query_param("filter[email]", "lawyer@example.test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "id": owner,
                "email": "lawyer@example.test",
                "name": "Synthetic Lawyer",
                "role": "lawyer",
            }])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(door))
            .and(body_json(json!({
                "authority_kind": "internal",
                "calendar_role": "firm",
                "title": "Follow up",
                "owner_person_id": owner,
                "replay_key": "owner-email",
                "client_lead_days": null,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": "deadline-1"})))
            .mount(&server)
            .await;
        assert_eq!(
            super::create(
                Some(&server.uri()),
                Some(CODE),
                Some("Follow up".into()),
                None,
                None,
                None,
                None,
                None,
                super::DepositionOptions::default(),
                None,
                super::FilingOpts::default(),
                "internal".into(),
                None,
                None,
                None,
                Some("lawyer@example.test".into()),
                "firm".into(),
                None,
                None,
                None,
                None,
                Some("owner-email".into()),
                None,
                None,
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn each_transition_verb_posts_to_its_own_door() {
        let (server, _login, door) = matter().await;
        let id = Uuid::new_v4();
        let host = server.uri();
        let host = Some(host.as_str());
        for verb in ["complete", "cancel"] {
            let route = format!("{door}/{id}/{verb}");
            answer(&server, "POST", &route, 200, json!({"status": verb})).await;
        }
        assert_eq!(
            super::complete(host, Some(CODE), id).await,
            ExitCode::SUCCESS
        );
        assert_eq!(super::cancel(host, Some(CODE), id).await, ExitCode::SUCCESS);
        assert_eq!(super::reopen(host, Some(CODE), id).await, ExitCode::FAILURE);
    }

    /// A host that refuses the connection fails the sync outright.
    #[tokio::test]
    async fn a_sync_that_cannot_reach_its_host_fails() {
        let host = "http://127.0.0.1:9";
        let _login = crate::projects::test_login::signed_in(host).await;
        assert_eq!(
            super::sync(Some(host), Some(CODE), false).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn sync_succeeds_only_when_every_result_is_an_accepted_outcome() {
        let (server, _login, _door) = matter().await;
        let host = server.uri();
        let door = "/app/api/integrations/calendar/deadline-mirror";
        assert_eq!(
            super::sync(Some(&host), Some(CODE), true).await,
            ExitCode::FAILURE
        );
        for (results, expected) in [
            (json!({"results": {}}), ExitCode::FAILURE),
            (json!({"results": []}), ExitCode::FAILURE),
            (
                json!({"results": [
                    {"project_code": CODE, "outcome": "mirrored", "detail": "2 events"},
                    {"project_code": CODE, "outcome": "calendar_unprovisioned"},
                ]}),
                ExitCode::FAILURE,
            ),
            (
                json!({"results": [{"project_code": CODE, "outcome": "planned"}]}),
                ExitCode::SUCCESS,
            ),
        ] {
            server.reset().await;
            answer(
                &server,
                "GET",
                "/app/api/projects",
                200,
                json!([{"id": Uuid::new_v4(), "code": CODE}]),
            )
            .await;
            Mock::given(method("POST"))
                .and(path(door))
                .and(body_json(
                    json!({"project_code": CODE, "all": false, "dry_run": true}),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(results))
                .mount(&server)
                .await;
            assert_eq!(super::sync(Some(&host), Some(CODE), true).await, expected);
        }
    }

    /// Answer the mirror door: the write with `write`, the dry-run preview with `preview`.
    async fn mirror(server: &MockServer, write: ResponseTemplate, preview: serde_json::Value) {
        let door = "/app/api/integrations/calendar/deadline-mirror";
        server.reset().await;
        answer(
            server,
            "GET",
            "/app/api/projects",
            200,
            json!([{"id": Uuid::new_v4(), "code": CODE}]),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(door))
            .and(body_json(
                json!({"project_code": CODE, "all": false, "dry_run": false}),
            ))
            .respond_with(write)
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path(door))
            .and(body_json(
                json!({"project_code": CODE, "all": false, "dry_run": true}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(preview))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn a_lost_sync_response_is_verified_by_a_fresh_preview() {
        let (server, _login, _door) = matter().await;
        let host = server.uri();
        let gateway = || ResponseTemplate::new(502);
        let row = |extra: serde_json::Value| {
            let mut row = json!({"project_code": CODE, "outcome": "mirrored"});
            row.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            json!({"results": [row]})
        };
        for (preview, expected) in [
            (
                row(json!({"calendar_recorded": true, "pending_changes": 0})),
                ExitCode::SUCCESS,
            ),
            (
                row(json!({"calendar_target": "personal", "pending_changes": 0})),
                ExitCode::SUCCESS,
            ),
            (
                row(json!({"calendar_recorded": true, "pending_changes": 3})),
                ExitCode::FAILURE,
            ),
            (row(json!({"calendar_recorded": false})), ExitCode::FAILURE),
            (row(json!({})), ExitCode::FAILURE),
            (json!({"results": []}), ExitCode::FAILURE),
        ] {
            mirror(&server, gateway(), preview).await;
            assert_eq!(super::sync(Some(&host), Some(CODE), false).await, expected);
        }

        // A missing calendar owner exits 2 with the site's message; any other
        // refusal fails.
        let owner = json!({"error": "calendar_owner_missing", "message": "Name a calendar owner"});
        mirror(
            &server,
            ResponseTemplate::new(422).set_body_json(owner),
            json!({}),
        )
        .await;
        assert_eq!(
            super::sync(Some(&host), Some(CODE), false).await,
            ExitCode::from(2)
        );
        mirror(
            &server,
            ResponseTemplate::new(422).set_body_json(json!({"error": "other"})),
            json!({}),
        )
        .await;
        assert_eq!(
            super::sync(Some(&host), Some(CODE), false).await,
            ExitCode::FAILURE
        );
    }

    /// A sync the site takes longer than the timeout to answer is checked by a
    /// fresh preview, not reported as a refusal.
    #[tokio::test]
    async fn a_sync_that_times_out_is_verified_by_a_fresh_preview() {
        let (server, _login, _door) = matter().await;
        let host = server.uri();
        let synced = json!({"results": [
            {"project_code": CODE, "outcome": "mirrored", "calendar_recorded": true, "pending_changes": 0}
        ]});
        let slow = ResponseTemplate::new(200).set_delay(std::time::Duration::from_mins(10));
        mirror(&server, slow, synced).await;
        let expire = async {
            let sent = || async {
                let requests = server.received_requests().await.unwrap();
                requests.iter().any(|call| call.method.as_str() == "POST")
            };
            while !sent().await {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            tokio::time::pause();
            tokio::time::advance(std::time::Duration::from_mins(1)).await;
            tokio::time::resume();
        };
        let (outcome, ()) = tokio::join!(super::sync(Some(&host), Some(CODE), false), expire);
        assert_eq!(outcome, ExitCode::SUCCESS);

        // A refusal that is not JSON, or names no owner gap, is a failed sync.
        for body in ["not JSON", "{\"error\":\"calendar_owner_missing\"}"] {
            let refusal = ResponseTemplate::new(422).set_body_string(body);
            mirror(&server, refusal, json!({})).await;
            let outcome = super::sync(Some(&host), Some(CODE), false).await;
            assert_eq!(outcome, ExitCode::FAILURE);
        }
    }

    #[tokio::test]
    async fn a_dry_run_prints_each_planned_calendar_event() {
        let (server, _login, _door) = matter().await;
        let host = server.uri();
        let preview = json!({"results": [
            {"project_code": CODE, "outcome": "planned", "calendar_target": "personal",
             "event_review": [{"event_id": "evt-1", "verification": "matches",
                               "deadline_id": "dl-1", "managed_guest_copies": 2}]},
            {"project_code": CODE, "outcome": "skipped_closed", "calendar_recorded": false,
             "provider_reason": "rate_limited", "provider_action": "listing events"},
            {"project_code": CODE, "outcome": "planned", "calendar_recorded": true},
        ]});
        mirror(&server, ResponseTemplate::new(500), preview).await;
        assert_eq!(
            super::sync(Some(&host), Some(CODE), true).await,
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn reminders_read_as_minutes_largest_first() {
        assert_eq!(
            super::reminder_field("1w, 4d,1d,5h,30", false).unwrap(),
            json!([10_080, 5_760, 1_440, 300, 30])
        );
        assert_eq!(super::reminder_field("NONE", false).unwrap(), json!([]));
        assert_eq!(
            super::reminder_field("default", true).unwrap(),
            serde_json::Value::Null
        );
        for refused in ["default", "2 fortnights", "x", "5w", "1m,2m,3m,4m,5m,6m"] {
            assert!(super::reminder_field(refused, false).is_err(), "{refused}");
        }
        assert!(super::reminder_field("999999999999999w", false)
            .unwrap_err()
            .to_string()
            .contains("too large"));
    }

    #[tokio::test]
    async fn a_close_plan_reads_open_rows_and_posts_only_the_chosen_transitions() {
        use super::DeadlineChoice::{Cancel, Complete, Keep};
        let id = Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": CODE}])).await;
        let host = server.uri();
        let door = format!("/app/api/projects/{id}/deadlines");
        let (first, second, kept) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        answer(
            &server,
            "GET",
            &door,
            200,
            json!([
                {"id": first, "status": "open", "title": "Answer due"},
                {"id": second, "status": "open", "title": ""},
                {"id": kept, "status": "completed", "title": "Done"},
                {"id": "not-a-uuid", "status": "open"},
            ]),
        )
        .await;
        let open = super::fetch_open_deadlines(Some(&host), CODE)
            .await
            .unwrap();
        assert_eq!(
            open.iter()
                .map(|row| (row.id, row.title.as_str()))
                .collect::<Vec<_>>(),
            [(first, "Answer due"), (second, "Deadline")]
        );
        for (row, verb) in [(first, "complete"), (second, "cancel")] {
            Mock::given(method("POST"))
                .and(path(format!("{door}/{row}/{verb}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": row})))
                .expect(1)
                .mount(&server)
                .await;
        }
        super::apply_deadline_plan(
            Some(&host),
            CODE,
            &[(first, Complete), (second, Cancel), (kept, Keep)],
        )
        .await
        .unwrap();
        // Keeping every row needs no site at all.
        super::apply_deadline_plan(Some("http://127.0.0.1:9"), CODE, &[(kept, Keep)])
            .await
            .unwrap();
        assert_eq!(Complete.as_str(), "complete");
        assert_eq!(Keep.as_str(), "keep");

        server.reset().await;
        answer(
            &server,
            "GET",
            "/app/api/projects",
            200,
            json!([{"id": id, "code": CODE}]),
        )
        .await;
        answer(&server, "GET", &door, 200, json!({"rows": []})).await;
        assert!(super::fetch_open_deadlines(Some(&host), CODE)
            .await
            .is_err());
    }

    #[test]
    fn each_incomplete_sync_outcome_names_its_next_step() {
        for (outcome, expected) in [
            ("calendar_unprovisioned", "has no calendar yet"),
            ("provider_unauthorized", "domain-wide"),
            ("provider_unavailable", "check the current state"),
            ("mirror_incomplete", "check the current state"),
            (
                "recorded_resource_missing",
                "navigator project deadline sync --project sample --dry-run",
            ),
        ] {
            let remedy = super::sync_remedy(outcome, None, "sample").unwrap();
            assert!(remedy.contains(expected), "{remedy}");
            assert!(remedy.contains("navigator project deadline sync --project sample"));
        }
        assert_eq!(super::sync_remedy("mirrored", None, "sample"), None);
    }

    /// Only a credential or configuration refusal means the calendar was
    /// never set up; any other provider reason points at a resumable sync.
    #[test]
    fn an_unprovisioned_calendar_names_setup_only_for_a_credential_reason() {
        let remedy = |reason| super::sync_remedy("calendar_unprovisioned", reason, "sample");
        let setup = remedy(Some("credential_rejected")).unwrap();
        assert!(setup.contains("has no calendar yet"), "{setup}");
        let resume = remedy(Some("rate_limited")).unwrap();
        assert!(resume.contains("check the current state"), "{resume}");
    }

    #[tokio::test]
    async fn a_sync_that_cannot_be_answered_or_verified_fails() {
        let (server, _login, _door) = matter().await;
        let host = server.uri();
        let door = "/app/api/integrations/calendar/deadline-mirror";
        let refusal = Mock::given(method("POST"))
            .and(path(door))
            .respond_with(
                ResponseTemplate::new(422)
                    .set_body_json(json!({"error": "calendar_owner_missing"})),
            )
            .mount_as_scoped(&server)
            .await;
        assert_eq!(
            super::sync(Some(&host), Some(CODE), false).await,
            ExitCode::FAILURE
        );
        drop(refusal);
        {
            let _refusal = Mock::given(method("POST"))
                .and(path(door))
                .respond_with(ResponseTemplate::new(422).set_body_json(json!({"error": "other"})))
                .expect(1)
                .mount_as_scoped(&server)
                .await;
            assert_eq!(
                super::sync(Some(&host), Some(CODE), false).await,
                ExitCode::FAILURE
            );
        }

        // The write is lost and the fresh preview that would verify it fails.
        let preview = json!({"project_code": CODE, "all": false, "dry_run": true});
        Mock::given(method("POST"))
            .and(path(door))
            .and(body_json(preview.clone()))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(door))
            .respond_with(ResponseTemplate::new(502))
            .with_priority(9)
            .mount(&server)
            .await;
        assert_eq!(
            super::sync(Some(&host), Some(CODE), false).await,
            ExitCode::FAILURE
        );
        let requests = server.received_requests().await.unwrap();
        let previews = requests
            .iter()
            .filter(|request| {
                request.body_json::<serde_json::Value>().ok() == Some(preview.clone())
            })
            .count();
        assert_eq!(previews, 1, "the lost write is checked by one preview");

        // A site that cannot be reached is a failed sync, never a lost write.
        drop(server);
        assert_eq!(
            super::sync(Some(&host), Some(CODE), false).await,
            ExitCode::FAILURE
        );
    }

    #[test]
    fn a_category_is_trimmed_validated_and_cleared_when_blank() {
        let known = model::project_deadlines::CATEGORIES[0];
        assert_eq!(
            super::category_field(Some(&format!(" {known} ")))
                .unwrap()
                .as_deref(),
            Some(known)
        );
        assert_eq!(super::category_field(Some("  ")).unwrap(), None);
        assert_eq!(super::category_field(None).unwrap(), None);
        let error = super::category_field(Some("nonsense")).unwrap_err();
        assert!(error.to_string().starts_with("--category must be one of "));
    }

    // ---- cross-matter `list` ----

    use super::{
        cross_matter_report, due_upper_bound, list, selected, ListFilter, ListHosts, ListOptions,
    };
    use crate::projects::{deadline_brief, test_login};
    use chrono::{DateTime, Utc};

    fn list_project(code: &str) -> deadline_brief::Project {
        deadline_brief::Project {
            id: Uuid::new_v4(),
            code: code.into(),
            name: format!("Synthetic {code}"),
            status: "open".into(),
        }
    }

    fn list_deadline(due_at: &str, status: &str) -> deadline_brief::Deadline {
        deadline_brief::Deadline {
            id: Uuid::new_v4(),
            project_id: Uuid::nil(),
            due_at: due_at.into(),
            due_on: None,
            status: status.into(),
            title: Some("Synthetic filing".into()),
            description: None,
            authority: String::new(),
            authority_kind: "internal".into(),
            source: "lawyer".into(),
            source_document_id: None,
            owner_person_id: None,
            calendar_role: "firm".into(),
            category: Some("court".into()),
            hearing: None,
            replay_key: None,
            effort_minutes: 0,
            effort_source: None,
            scheduling_policy: model::project_deadlines::SchedulingPolicy::default(),
            hearing_policy: None,
        }
    }

    fn pacific_cutoff() -> deadline_brief::Deadline {
        let mut row = list_deadline("2028-07-13T06:59:00Z", "open");
        row.due_on = Some(model::project_deadlines::DueOn {
            date: "2028-07-12".parse().unwrap(),
            timezone: chrono_tz::America::Los_Angeles,
            cutoff: Some("23:59:00".parse().unwrap()),
        });
        row
    }

    fn open_filter(due_to: Option<DateTime<Utc>>) -> ListFilter {
        ListFilter {
            statuses: vec!["open".into()],
            due_to,
        }
    }

    #[test]
    fn an_undated_row_never_matches_and_a_skipped_midnight_bounds_nothing() {
        assert!(!super::selected(
            &list_deadline("undated", "open"),
            &open_filter(None)
        ));
        // Havana springs forward at midnight, so March 8, 2026 has no 00:00.
        assert_eq!(
            super::end_of_local_date("2026-03-07".parse().unwrap(), chrono_tz::America::Havana),
            None
        );
    }

    #[test]
    fn a_closed_project_stays_on_the_deadline_list_and_is_marked() {
        let mut project = list_project("sample-estate");
        project.status = "closed".into();
        let deadline = list_deadline("2026-06-01T15:00:00Z", "open");
        let (rows, no_match) = super::collect_rows(
            &[(project, vec![deadline])],
            &open_filter(None),
            chrono_tz::UTC,
        );
        assert_eq!(no_match, 0);
        let table = super::render_list_table(&rows);
        assert!(table.contains("sample-estate (closed Project)"), "{table}");
        assert_eq!(super::list_row_value(&rows[0])["project_status"], "closed");
    }

    fn options(host: Option<String>, as_json: bool) -> ListOptions {
        ListOptions {
            hosts: match host {
                Some(host) => ListHosts::Selected(host),
                None => ListHosts::AllStored,
            },
            project: None,
            due_by: None,
            today: false,
            overdue: false,
            status: vec!["open".into()],
            timezone: Some("UTC".into()),
            as_json,
        }
    }

    async fn inventory_site(body: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(deadline_brief::INVENTORY_PATH))
            .and(wiremock::matchers::query_param("include_deadlines", "true"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    #[test]
    fn a_today_filter_keeps_a_still_open_pacific_cutoff_after_eastern_midnight() {
        let row = pacific_cutoff();
        let zone = chrono_tz::America::New_York;
        let midnight = "2028-07-13T04:00:00Z".parse::<DateTime<Utc>>().unwrap();
        // Eastern midnight: the Pacific civil deadline (due 06:59Z) is still
        // inside the end of the Eastern viewer's local day.
        let bound = due_upper_bound(None, true, false, midnight, zone).unwrap();
        assert_eq!(bound, Some("2028-07-14T04:00:00Z".parse().unwrap()));
        assert!(selected(&row, &open_filter(bound)));

        // The same row is outside a `--due-by` of its civil date for an
        // Eastern viewer, whose 12 July ended hours earlier.
        let eastern = due_upper_bound(
            Some("2028-07-12".parse().unwrap()),
            false,
            false,
            midnight,
            zone,
        )
        .unwrap();
        assert_eq!(eastern, Some("2028-07-13T04:00:00Z".parse().unwrap()));
        assert!(!selected(&row, &open_filter(eastern)));

        // For a Pacific viewer the civil date keeps the row in scope.
        let pacific = due_upper_bound(
            Some("2028-07-12".parse().unwrap()),
            false,
            false,
            midnight,
            chrono_tz::America::Los_Angeles,
        )
        .unwrap();
        assert!(selected(&row, &open_filter(pacific)));
    }

    #[test]
    fn overdue_and_due_by_bounds_compare_instants_not_strings() {
        let now: DateTime<Utc> = "2028-05-02T12:00:00Z".parse().unwrap();
        let zone = chrono_tz::UTC;
        let overdue = due_upper_bound(None, false, true, now, zone).unwrap();
        assert_eq!(overdue, Some(now));
        assert!(selected(
            &list_deadline("2028-05-01T00:00:00+14:00", "open"),
            &open_filter(overdue)
        ));
        assert!(!selected(
            &list_deadline("2028-05-02T12:00:00Z", "open"),
            &open_filter(overdue)
        ));
        // The window is exclusive at the upper bound.
        let end_of_first =
            due_upper_bound(Some("2028-05-01".parse().unwrap()), false, false, now, zone).unwrap();
        assert!(selected(
            &list_deadline("2028-05-01T23:59:59Z", "open"),
            &open_filter(end_of_first)
        ));
        assert!(!selected(
            &list_deadline("2028-05-02T00:00:00Z", "open"),
            &open_filter(end_of_first)
        ));
        // A cancelled row falls outside the open default even inside the window.
        assert!(!selected(
            &list_deadline("2028-05-01T12:00:00Z", "cancelled"),
            &open_filter(end_of_first)
        ));
    }

    #[test]
    fn the_json_report_carries_rows_coverage_and_failed_hosts() {
        let here = list_project("synthetic-here");
        let mut early = list_deadline("2028-05-01T12:00:00Z", "open");
        early.id = Uuid::now_v7();
        let mut late = list_deadline("2028-05-03T12:00:00Z", "open");
        late.id = Uuid::now_v7();
        let quiet = list_project("synthetic-quiet");
        let filter = open_filter(None);
        let (text, complete) = cross_matter_report(
            2,
            vec![
                (
                    "https://one.example".into(),
                    Ok(vec![
                        (here.clone(), vec![late.clone(), early.clone()]),
                        (quiet.clone(), Vec::new()),
                    ]),
                ),
                (
                    "https://two.example".into(),
                    Err(anyhow::anyhow!("session expired")),
                ),
            ],
            &filter,
            chrono_tz::UTC,
            None,
            true,
        )
        .unwrap();
        assert!(!complete);
        let report: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(report["complete"], false);
        assert_eq!(report["coverage"]["hosts_expected"], 2);
        assert_eq!(report["coverage"]["hosts_read"], 1);
        assert_eq!(report["coverage"]["projects_read"], 2);
        assert_eq!(report["coverage"]["projects_with_no_matching_deadlines"], 1);
        assert_eq!(
            report["failed_hosts"][0],
            serde_json::json!({"host": "https://two.example", "error": "session expired"})
        );
        let rows = report["hosts"][0]["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        // Sorted by due instant, not by the order the host returned.
        assert_eq!(rows[0]["project_code"], "synthetic-here");
        assert_eq!(rows[0]["due_at"], "2028-05-01T12:00:00Z");
        assert_eq!(rows[0]["due_local"], "2028-05-01 12:00 +00:00");
        assert_eq!(rows[0]["category"], "court");
        assert_eq!(rows[0]["title"], "Synthetic filing");
        assert_eq!(rows[0]["status"], "open");
        assert_eq!(rows[1]["due_at"], "2028-05-03T12:00:00Z");
    }

    #[test]
    fn the_table_names_failed_hosts_and_counts_projects_with_no_matches() {
        let here = list_project("synthetic-here");
        let row = list_deadline("2028-05-01T12:00:00Z", "open");
        let (text, complete) = cross_matter_report(
            2,
            vec![
                ("https://one.example".into(), Ok(vec![(here, vec![row])])),
                (
                    "https://two.example".into(),
                    Err(anyhow::anyhow!("HTTP 503 Service Unavailable")),
                ),
            ],
            &open_filter(None),
            chrono_tz::UTC,
            None,
            false,
        )
        .unwrap();
        assert!(!complete);
        for expected in [
            "Coverage: 1 Projects read across 1/2 hosts; 0 with no matching deadlines.",
            "  FAILED https://two.example: HTTP 503 Service Unavailable",
        ] {
            assert!(text.contains(expected), "missing `{expected}` in:\n{text}");
        }
        assert!(
            text.lines().any(|line| {
                line.split(['│', '┆'])
                    .map(str::trim)
                    .filter(|cell| !cell.is_empty())
                    .eq(["ID", "Project", "Due (local)", "Category", "Title"])
            }),
            "missing deadline columns in:\n{text}"
        );
    }

    #[tokio::test]
    async fn list_reads_every_stored_host_and_sorts_rows_across_matters() {
        let (alpha, beta) = (Uuid::new_v4(), Uuid::new_v4());
        let first = inventory_site(serde_json::json!({
            "projects": [{"id": alpha, "code": "synthetic-alpha", "name": "Alpha", "status": "open"}],
            "deadlines": [{"id": Uuid::new_v4(), "project_id": alpha, "due_at": "2028-05-03T12:00:00Z", "status": "open"}],
        }))
        .await;
        let second = inventory_site(serde_json::json!({
            "projects": [{"id": beta, "code": "synthetic-beta", "name": "Beta", "status": "open"}],
            "deadlines": [{"id": Uuid::new_v4(), "project_id": beta, "due_at": "2028-05-01T12:00:00Z", "status": "open"}],
        }))
        .await;
        let _login = test_login::signed_in(&first.uri()).await;
        let path = crate::credentials::default_credentials_path();
        let mut credentials = crate::credentials::load(&path).unwrap();
        credentials.set(
            second.uri(),
            crate::credentials::HostCredential {
                token: "test-token".to_owned(),
                person_email: Some("lawyer@example.test".into()),
                role: Some("lawyer".into()),
                expires_at: i64::MAX,
            },
        );
        crate::credentials::save(&path, &credentials).unwrap();

        // Both hosts are read by default: two calls (text and JSON), two hosts each.
        for as_json in [false, true] {
            assert!(super::cross_matter_list(options(None, as_json))
                .await
                .unwrap());
        }
        let requests = first.received_requests().await.unwrap().len()
            + second.received_requests().await.unwrap().len();
        assert_eq!(requests, 4);

        // --host narrows to one stored host.
        assert!(super::cross_matter_list(options(Some(second.uri()), true))
            .await
            .unwrap());
        let requests = first.received_requests().await.unwrap().len()
            + second.received_requests().await.unwrap().len();
        assert_eq!(requests, 5);
    }

    #[tokio::test]
    async fn a_project_filter_narrows_and_an_unknown_code_is_refused() {
        let (alpha, beta) = (Uuid::new_v4(), Uuid::new_v4());
        let server = inventory_site(serde_json::json!({
            "projects": [
                {"id": alpha, "code": "synthetic-alpha", "name": "Alpha", "status": "open"},
                {"id": beta, "code": "synthetic-beta", "name": "Beta", "status": "open"},
            ],
            "deadlines": [
                {"id": Uuid::new_v4(), "project_id": alpha, "due_at": "2028-05-03T12:00:00Z", "status": "open"},
                {"id": Uuid::new_v4(), "project_id": beta, "due_at": "2028-05-01T12:00:00Z", "status": "open"},
            ],
        }))
        .await;
        let _login = test_login::signed_in(&server.uri()).await;
        let mut narrowed = options(Some(server.uri()), true);
        narrowed.project = Some("synthetic-alpha".into());
        assert!(super::cross_matter_list(narrowed).await.unwrap());
        let mut absent = options(Some(server.uri()), true);
        absent.project = Some("synthetic-absent".into());
        let error = super::cross_matter_list(absent).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("no visible Project has code `synthetic-absent`"));
    }

    #[tokio::test]
    async fn a_failed_host_cannot_report_an_all_clear() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(deadline_brief::INVENTORY_PATH))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let login = test_login::signed_in(&server.uri()).await;
        for as_json in [false, true] {
            assert_eq!(
                list(options(Some(server.uri()), as_json)).await,
                std::process::ExitCode::from(1)
            );
        }
        drop(login);
        // A complete read with zero rows still exits 0.
        let quiet = inventory_site(serde_json::json!({"projects": [], "deadlines": []})).await;
        let _login = test_login::signed_in(&quiet.uri()).await;
        assert_eq!(
            list(options(Some(quiet.uri()), false)).await,
            std::process::ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn the_client_pass_filters_when_the_server_ignores_the_parameters() {
        // The skew site answers every batch with rows of every status and
        // window, as a version-skewed server that ignores filter parameters
        // would.
        let (alpha, beta) = (Uuid::new_v4(), Uuid::new_v4());
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(deadline_brief::INVENTORY_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "projects": [
                    {"id": alpha, "code": "synthetic-alpha", "name": "Alpha", "status": "open"},
                    {"id": beta, "code": "synthetic-beta", "name": "Beta", "status": "open"},
                ],
                "deadlines": [
                    {"id": Uuid::new_v4(), "project_id": alpha, "due_at": "2028-05-01T12:00:00Z", "status": "open"},
                    {"id": Uuid::new_v4(), "project_id": alpha, "due_at": "2028-05-02T12:00:00Z", "status": "complete"},
                    {"id": Uuid::new_v4(), "project_id": beta, "due_at": "2028-05-09T12:00:00Z", "status": "open"},
                ],
            })))
            .mount(&server)
            .await;
        let _login = test_login::signed_in(&server.uri()).await;
        let mut windowed = options(Some(server.uri()), true);
        windowed.due_by = Some("2028-05-03".into());
        assert!(super::cross_matter_list(windowed).await.unwrap());
        let requests = server.received_requests().await.unwrap();
        let asked = requests[0].url.query().unwrap().to_string();
        // The window and status were sent for the server's benefit…
        assert!(asked.contains("due_to="));
        assert!(asked.contains("status=open"));
        // …and the client-side pass alone produced the correctly filtered rows.
        let batch: deadline_brief::DeadlineBatch = serde_json::from_value(serde_json::json!({
            "projects": [
                {"id": alpha, "code": "synthetic-alpha", "name": "Alpha", "status": "open"},
                {"id": beta, "code": "synthetic-beta", "name": "Beta", "status": "open"},
            ],
            "deadlines": [
                {"id": Uuid::new_v4(), "project_id": alpha, "due_at": "2028-05-01T12:00:00Z", "status": "open"},
                {"id": Uuid::new_v4(), "project_id": alpha, "due_at": "2028-05-02T12:00:00Z", "status": "complete"},
                {"id": Uuid::new_v4(), "project_id": beta, "due_at": "2028-05-09T12:00:00Z", "status": "open"},
            ],
        }))
        .unwrap();
        let grouped = deadline_brief::partition_batch(batch).unwrap();
        let (rows, no_match) = super::collect_rows(
            &grouped,
            &ListFilter {
                statuses: vec!["open".into()],
                due_to: Some("2028-05-04T00:00:00Z".parse().unwrap()),
            },
            chrono_tz::UTC,
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].due_at, "2028-05-01T12:00:00Z");
        assert_eq!(no_match, 1);
    }

    #[test]
    fn hearing_details_exist_only_when_a_duration_location_or_zone_is_given() {
        assert!(super::hearing_details(None, None, None).is_none());
        let zone = Some(chrono_tz::America::Los_Angeles);
        assert_eq!(
            serde_json::json!(super::hearing_details(None, None, zone)),
            serde_json::json!({"duration_minutes": null, "location": null, "timezone": "America/Los_Angeles"})
        );
        let minutes = std::num::NonZeroU32::new(30);
        let hearing = super::hearing_details(minutes, Some("Department 1".into()), None).unwrap();
        assert_eq!(hearing.duration_minutes, minutes);
        assert_eq!(hearing.location.as_deref(), Some("Department 1"));
    }

    /// The tightest bound wins, and a date with no midnight in the viewer's zone
    /// is refused by name.
    #[test]
    fn each_due_bound_tightens_the_last_and_a_missing_midnight_is_named() {
        let at = |value: &str| value.parse::<DateTime<Utc>>().unwrap();
        let date = |value: &str| Some(value.parse().unwrap());
        let bound = |due_by, today, overdue, now: &str| {
            super::due_upper_bound(due_by, today, overdue, at(now), chrono_tz::America::Havana)
        };
        let noon = "2026-01-10T17:00:00Z";
        let by_date = bound(date("2026-01-20"), false, false, noon).unwrap();
        let by_today = bound(date("2026-01-20"), true, false, noon).unwrap();
        let by_now = bound(date("2026-01-20"), true, true, noon).unwrap();
        assert_eq!(by_date, Some(at("2026-01-21T05:00:00Z")));
        assert_eq!(by_today, Some(at("2026-01-11T05:00:00Z")));
        assert_eq!(by_now, Some(at(noon)));
        let refused = |bound: anyhow::Result<_>| bound.unwrap_err().to_string();
        let named = refused(bound(date("2026-03-07"), false, false, noon));
        assert_eq!(named, "`2026-03-07` has no midnight in America/Havana");
        let named = refused(bound(None, true, false, "2026-03-07T17:00:00Z"));
        assert_eq!(named, "today has no midnight in America/Havana");
    }

    /// Without `--project` the list spans every matter, and an empty status
    /// filter means open rows.
    #[tokio::test]
    async fn a_list_without_a_project_or_status_reads_every_open_row() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_list_without_a_project_or_status_reads_every_open_row"
        )) {
            return;
        }
        let server = inventory_site(serde_json::json!({"projects": [], "deadlines": []})).await;
        let _login = test_login::signed_in(&server.uri()).await;
        let mut every = options(Some(server.uri()), true);
        every.status = Vec::new();
        assert_eq!(super::list(every).await, std::process::ExitCode::SUCCESS);
        // In a checkout the list is that Project's, which this site lacks.
        let checkout = tempfile::tempdir().unwrap();
        std::env::set_current_dir(checkout.path()).unwrap();
        std::fs::write(
            "navigator.yaml",
            "project:\n  host: site.example.test\n  name: elsewhere\n",
        )
        .unwrap();
        let narrowed = super::list(options(Some(server.uri()), true)).await;
        assert_eq!(narrowed, std::process::ExitCode::FAILURE);
        let mut unreadable = options(Some(server.uri()), true);
        unreadable.due_by = Some("tomorrow".into());
        let error = super::cross_matter_list(unreadable).await.unwrap_err();
        assert!(
            error.to_string().contains("--due-by must be YYYY-MM-DD"),
            "{error:#}"
        );
        let request = reqwest::Client::new().get("http://127.0.0.1:1");
        let error = super::call(request, "list").await.unwrap_err();
        assert_eq!(error.to_string(), "list deadline");
        let mut unnamed = serde_json::json!("no row");
        annotate_row(&mut unnamed);
        assert_eq!(unnamed, "no row");
        let choices = [
            super::DeadlineChoice::Complete,
            super::DeadlineChoice::Cancel,
        ];
        assert_eq!(
            choices.map(super::DeadlineChoice::as_str),
            ["complete", "cancel"]
        );
    }
}
