use std::{collections::BTreeMap, process::ExitCode};

use anyhow::Result;
use chrono::{DateTime, Utc};
use comfy_table::Table;
use futures::{stream, StreamExt};
use model::billing_report::{BillingAction, BillingReport};
use model::projects::OnboardingAgreement;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::remote;

use super::super::{calendar, deadline_brief as deadlines};

#[derive(Deserialize)]
struct Project {
    id: Uuid,
    code: String,
    name: String,
    status: String,
    practice_area: Option<String>,
    firm_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct Inventory {
    projects: Vec<Project>,
}

pub(super) async fn run(host: Option<&str>, json: bool, group: bool) -> ExitCode {
    match report(host).await {
        Ok(mut report) => {
            if json {
                if group {
                    let by_practice: BTreeMap<_, Vec<_>> = practice_groups(&report)
                        .into_iter()
                        .map(|(practice, projects)| {
                            let codes =
                                projects.iter().filter_map(|p| p["code"].as_str()).collect();
                            (practice, codes)
                        })
                        .collect();
                    report["practice_groups"] = json!(by_practice);
                }
                println!("{report}");
            } else {
                print(&report, group);
            }
            crate::commands::passed(report["complete"] == true)
        }
        Err(error) => {
            eprintln!("navigator project status: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn report(host: Option<&str>) -> Result<Value> {
    let (base, token) = remote::resolve(host)?;
    read_report(&base, &token).await
}

async fn read_report(base: &str, token: &str) -> Result<Value> {
    let client = reqwest::Client::new();
    let now = Utc::now();
    let (projects, agreements) = tokio::join!(
        deadlines::list::<Inventory>(
            &client,
            format!("{base}{}?include_pitch=true", deadlines::INVENTORY_PATH),
            token,
        ),
        deadlines::list::<Vec<OnboardingAgreement>>(
            &client,
            format!("{base}/app/api/onboarding-agreements"),
            token,
        ),
    );
    let projects = projects?.projects;
    let expected = projects.len();
    let mut rows = stream::iter(projects.into_iter().map(|project| {
        read_project(
            &client,
            base,
            token,
            project,
            agreements.as_deref().ok(),
            now,
        )
    }))
    .buffer_unordered(deadlines::READ_CONCURRENCY)
    .collect::<Vec<_>>()
    .await;
    rows.sort_by(|a, b| {
        let stale = |value: &Value| value["client_update"]["stale"] == true;
        stale(b).cmp(&stale(a)).then_with(|| {
            (a["practice_area"].as_str(), a["code"].as_str())
                .cmp(&(b["practice_area"].as_str(), b["code"].as_str()))
        })
    });
    let calendar_gaps = calendar_access_gaps(base, token, &mut rows).await;
    let mut blockers = BTreeMap::new();
    let mut complete = agreements.is_ok();
    let mut week = Vec::new();
    let today = now.date_naive();
    for row in &rows {
        for deadline in row["deadlines"].as_array().into_iter().flatten() {
            let day = deadline["due_on"]["date"]
                .as_str()
                .and_then(|value| value.parse().ok())
                .or_else(|| {
                    deadline["due_at"]
                        .as_str()?
                        .parse::<DateTime<Utc>>()
                        .ok()
                        .map(|at| at.date_naive())
                });
            if let Some(day) =
                day.filter(|day| *day >= today && *day < today + chrono::Days::new(7))
            {
                week.push((day, deadline));
            }
        }
        for (field, reason) in source_gaps(row) {
            complete = false;
            let label = reason.replace('_', " ");
            *blockers.entry(format!("{field} {label}")).or_insert(0) += 1;
        }
        if let Some(reason) = calendar_gap(row).filter(|_| {
            row["calendar"].get("error").is_none() && row["status"].get("error").is_none()
        }) {
            complete = false;
            let label = if reason == "calendar_access_unverified" {
                "Project calendar access unverified".to_owned()
            } else {
                format!("Project calendar {reason}")
            };
            *blockers.entry(label).or_insert(0) += 1;
        }
    }
    week.sort_by_key(|(day, row)| {
        (
            *day,
            row["due_at"]
                .as_str()
                .and_then(|value| value.parse::<DateTime<Utc>>().ok()),
            row["project_code"].as_str(),
            row["id"].as_str(),
        )
    });
    Ok(json!({
        "week_deadlines": week.into_iter().map(|(_, row)| row).collect::<Vec<_>>(),
        "host": base,
        "as_of": now,
        "complete": complete,
        "projects_expected": expected,
        "agreement_error": agreements.err().map(|error| error.to_string()),
        "blockers": blockers,
        "calendar_gaps": calendar_gaps,
        "projects": rows,
    }))
}

async fn calendar_access_gaps(base: &str, token: &str, rows: &mut [Value]) -> Vec<Value> {
    let personal = if rows.iter().any(missing_shared_calendar_owner) {
        read_result(
            calendar::post(
                base,
                token,
                "/app/api/calendars/access/report",
                json!({"personal": true}),
            )
            .await,
        )
    } else {
        Value::Null
    };
    rows.iter_mut()
        .filter(|row| row["status"].get("error").is_none())
        .filter_map(|row| {
            // Personal access checks availability. Deadline sync requires the shared Project Calendar.
            if missing_shared_calendar_owner(row) {
                let gap = personal_calendar_gap(&personal);
                row["calendar"]["personal_calendar"] =
                    json!({"readable": gap.is_none(), "missing": gap});
            }
            let gap = calendar_gap(row)?;
            Some(json!({"firm_id": row["firm_id"], "project_code": row["code"], "reason": gap}))
        })
        .collect()
}

async fn read_project(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    project: Project,
    agreements: Option<&[OnboardingAgreement]>,
    now: DateTime<Utc>,
) -> Value {
    let route = format!("{base}/app/api/projects/{}", project.id);
    let mut row = json!({
        "code": project.code, "name": project.name, "project_status": project.status,
        "practice_area": project.practice_area,
        "firm_id": project.firm_id,
    });
    let status: Value = match deadlines::list(client, format!("{route}/status"), token).await {
        Ok(status) => status,
        Err(error) => {
            row["status"] = read_failure(&error);
            return row;
        }
    };
    row["client_update"] = status["client_update"].clone();
    row["lawyer_dris"] = status["lawyer_dris"].clone();
    row["shared_calendar_owner"] = status["firm_integrations"]["calendar"].clone();
    let calendar_access = async {
        if missing_shared_calendar_owner(&row) {
            Ok(json!({"project_calendar": {"readable": false, "missing": "firm_owner"}}))
        } else {
            calendar::post(
                base,
                token,
                "/app/api/calendars/access/report",
                json!({"project_code": project.code}),
            )
            .await
        }
    };
    let (billing, calendar, open, inventory) = tokio::join!(
        deadlines::list::<Value>(client, format!("{route}/billing"), token),
        calendar_access,
        deadlines::open_for_project(
            client,
            base,
            token,
            project.id,
            &project.code,
            &project.name,
            now
        ),
        deadlines::list::<Vec<remote::ProjectNotationRow>>(
            client,
            format!("{route}/notation-inventory"),
            token
        ),
    );
    let envelopes =
        agreements.map(|agreements| engagement_envelopes(&status, &project.code, agreements));
    row["status"] = json!({
        "onboarding": status["onboarding"],
        "missing": status["missing"],
        "agreements": agreements.map(|all| all.iter().filter(|row| row.project == project.code).collect::<Vec<_>>()),
        "engagement_envelopes": envelopes,
    });
    row["draft_index"] = read_result(inventory.map(|rows| Value::Array(rows.into_iter().filter_map(|draft| {
        let id = draft.notation_id?;
        Some(json!({
            "notation_id": id, "template": draft.template_code, "current_state": draft.current_state,
            "state_entered_at": draft.state_entered_at, "last_transition_at": draft.last_transition_at,
            "signature_state": draft.signature_state, "superseded": draft.superseded,
            "template_stale": draft.template_stale, "template_source_commit_sha": draft.template_source_commit_sha,
            "href": format!("{base}/app/lawyer/notations/{id}/review")
        }))
    }).collect())));
    row["billing"] = read_result(billing);
    row["calendar"] = read_result(calendar);
    row["deadlines"] = read_result(open.map(Value::Array));
    row
}

fn source_gaps(row: &Value) -> impl Iterator<Item = (&'static str, &str)> {
    [
        "status",
        "billing",
        "calendar",
        "deadlines",
        "draft_index",
        "client_update",
        "lawyer_dris",
    ]
    .into_iter()
    .filter_map(|field| {
        row[field].get("error")?;
        Some((
            field,
            row[field]["reason"].as_str().unwrap_or("read_failed"),
        ))
    })
}

fn missing_shared_calendar_owner(row: &Value) -> bool {
    row["firm_id"].is_string() && row["shared_calendar_owner"] == false
}

fn calendar_gap(row: &Value) -> Option<&str> {
    let shared = &row["calendar"]["project_calendar"];
    if shared["readable"] == true {
        return None;
    }
    Some(
        shared["missing"]
            .as_str()
            .or_else(|| row["calendar"]["reason"].as_str())
            .unwrap_or("calendar_access_unverified"),
    )
}

fn personal_calendar_gap(personal: &Value) -> Option<&str> {
    let primary = personal["attorneys"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|attorney| attorney["calendars"].as_array().into_iter().flatten())
        .find(|calendar| calendar["kind"] == "primary" || calendar["calendar_id"] == "primary");
    match primary {
        Some(calendar) if calendar["readable"] == true => None,
        Some(calendar) => Some(
            calendar["missing"]
                .as_str()
                .unwrap_or("personal_access_unverified"),
        ),
        None => Some(
            personal["reason"]
                .as_str()
                .unwrap_or("personal_access_unverified"),
        ),
    }
}

fn read_result(result: Result<Value>) -> Value {
    result.unwrap_or_else(|error| read_failure(&error))
}

fn read_failure(error: &anyhow::Error) -> Value {
    use reqwest::StatusCode;

    let reason = match error.downcast_ref::<reqwest::Error>() {
        Some(error) => match error.status() {
            Some(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => "access_denied",
            Some(StatusCode::NOT_FOUND) => "not_found",
            Some(status) if status.is_server_error() => "unavailable",
            None if error.is_timeout() || error.is_connect() => "unavailable",
            _ => "read_failed",
        },
        None => "read_failed",
    };
    json!({"error": error.to_string(), "reason": reason})
}

fn engagement_envelopes<'a>(
    status: &'a Value,
    code: &str,
    agreements: &[OnboardingAgreement],
) -> Vec<&'a Value> {
    status["envelopes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            agreements.iter().any(|agreement| {
                agreement.project == code
                    && (agreement
                        .notation_id
                        .is_some_and(|id| entry["notation_id"] == json!(id))
                        || agreement
                            .envelope_id
                            .as_deref()
                            .is_some_and(|id| entry["envelope"]["envelopeId"].as_str() == Some(id)))
            })
        })
        .map(|entry| &entry["envelope"])
        .collect()
}

fn next_deadline(project: &Value) -> String {
    deadline_summary(&project["deadlines"][0]).unwrap_or_else(|| {
        if project["deadlines"].is_array() {
            "None recorded".into()
        } else {
            "Unavailable".into()
        }
    })
}

fn deadline_summary(deadline: &Value) -> Option<String> {
    let when = if deadline["due_on"].is_object() {
        &deadline["due_local"]
    } else {
        &deadline["due_at"]
    };
    let due = when.as_str()?;
    Some(format!(
        "{}{} • {}",
        if deadline["overdue"] == true {
            "Overdue "
        } else {
            ""
        },
        due,
        deadline["title"].as_str().unwrap_or("Deadline")
    ))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum BillingException {
    PendingTime(Uuid),
    PendingProposals,
    UnallocatedWork,
    OutstandingClaim(Uuid),
}

fn billing_exceptions(code: &str, billing: &Value, lines: &mut Vec<String>) {
    let Ok(report) = BillingReport::deserialize(billing) else {
        lines.push(format!("{code} · Billing unavailable"));
        return;
    };

    // Prefer the action when the same annotation or claim also appears in the detail.
    let mut exceptions = BTreeMap::new();
    for action in report
        .needs_my_action
        .into_iter()
        .chain(report.other_claims.into_iter().map(BillingAction::Claim))
    {
        let (identity, line) = match action {
            BillingAction::PendingAnnotation {
                annotation_id,
                performed_on,
                next_action,
                ..
            } => (
                BillingException::PendingTime(annotation_id),
                format!("Pending time · {performed_on} · {next_action}"),
            ),
            BillingAction::PendingProposals {
                pending_proposals,
                next_action,
                ..
            } => (
                BillingException::PendingProposals,
                format!("{pending_proposals} pending Time Entry Proposals · {next_action}"),
            ),
            BillingAction::UnallocatedWork { next_action, .. } => (
                BillingException::UnallocatedWork,
                format!("Completed unallocated work · {next_action}"),
            ),
            BillingAction::Claim(claim) => {
                let Some(cents) = claim.approved_outstanding_cents.filter(|&cents| cents > 0)
                else {
                    continue;
                };
                let amount = crate::billing::money(Some(cents));
                let mut row = format!(
                    "Claim · {} · Approved outstanding {amount} · {}",
                    claim.benefit, claim.performed_on
                );
                if let Some(action) = claim.next_action {
                    row.push_str(" · ");
                    row.push_str(&action);
                }
                (BillingException::OutstandingClaim(claim.id), row)
            }
        };
        exceptions.entry(identity).or_insert(line);
    }
    for time in report
        .my_time
        .into_iter()
        .chain(report.project_time.into_iter().flatten())
    {
        if time.status == "pending_review" {
            exceptions
                .entry(BillingException::PendingTime(time.id))
                .or_insert_with(|| {
                    format!(
                        "Pending time · {} · {} min",
                        time.performed_on, time.minutes
                    )
                });
        }
    }
    lines.extend(
        exceptions
            .into_values()
            .map(|line| format!("{code} · {line}")),
    );
}

fn client_update_summary(update: &Value) -> String {
    let age = match update["days_since"].as_i64() {
        Some(days) if update["stale"] == true => format!("Overdue · {days} days"),
        Some(days) => format!("{days} days ago"),
        None if update["stale"] == true => "Overdue · no update on file".into(),
        None if update.is_object() && update.get("error").is_none() => "No update on file".into(),
        None => "Unavailable".into(),
    };
    match update["last_client_update_at"]
        .as_str()
        .and_then(|value| value.parse::<DateTime<Utc>>().ok())
    {
        Some(last) => format!("{} · {age}", last.date_naive()),
        None => age,
    }
}

fn billing_summary(billing: &Value) -> String {
    if billing.is_null() || billing.get("error").is_some() {
        return "Unavailable".into();
    }
    format!(
        "{} actions, {} fee projections, {} other claims",
        billing["needs_my_action"].as_array().map_or(0, Vec::len),
        billing["verified_projected_fees"]
            .as_array()
            .map_or(0, Vec::len),
        billing["other_claims"].as_array().map_or(0, Vec::len)
    )
}

fn owner_summary(owners: &Value) -> String {
    match owners.as_array() {
        Some(owners) if owners.is_empty() => "Unassigned".into(),
        Some(owners) => owners
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(", "),
        None => "Unavailable".into(),
    }
}

fn practice_groups(report: &Value) -> BTreeMap<&str, Vec<&Value>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for project in report["projects"].as_array().into_iter().flatten() {
        groups
            .entry(project["practice_area"].as_str().unwrap_or("Unassigned"))
            .or_default()
            .push(project);
    }
    groups
}

fn project_table(
    projects: &mut dyn Iterator<Item = &Value>,
    exceptions: &mut Vec<String>,
) -> Table {
    let mut table = Table::new();
    table.set_header([
        "Practice",
        "Project",
        "Lawyer DRI",
        "Next deadline",
        "Onboarding",
        "Envelope",
        "Calendar",
        "Billing",
        "Client update",
    ]);
    for project in projects {
        let next = next_deadline(project);
        let envelopes = project["status"]["engagement_envelopes"].as_array();
        let states = envelopes
            .into_iter()
            .flatten()
            .filter_map(|e| e["status"].as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let calendars = &project["calendar"];
        let shared = &calendars["project_calendar"];
        let calendar = if shared["readable"] == true {
            "Readable".to_owned()
        } else if let Some(personal) = calendars.get("personal_calendar") {
            let access = if personal["readable"] == true {
                "Personal calendar readable"
            } else {
                "Personal calendar access missing"
            };
            format!("No Firm calendar owner · {access}")
        } else {
            shared["missing"]
                .as_str()
                .unwrap_or("Unavailable")
                .to_owned()
        };
        let billing = &project["billing"];
        let code = project["code"].as_str().unwrap_or_default();
        billing_exceptions(code, billing, exceptions);
        let fees = billing_summary(billing);
        let update = client_update_summary(&project["client_update"]);
        let lawyer_dris = owner_summary(&project["lawyer_dris"]);
        table.add_row([
            project["practice_area"].as_str().unwrap_or("Unassigned"),
            code,
            &lawyer_dris,
            &next,
            project["status"]["onboarding"]["status"]
                .as_str()
                .unwrap_or("Unavailable"),
            if states.is_empty() {
                "Dispatch unverified"
            } else {
                &states
            },
            &calendar,
            &fees,
            &update,
        ]);
    }
    table
}

fn print_project_work(report: &Value) {
    let projects = report["projects"].as_array().into_iter().flatten();
    let deadlines = projects.clone().flat_map(|project| {
        let code = project["code"].as_str().unwrap_or_default();
        project["deadlines"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(deadline_summary)
            .map(move |deadline| format!("  {code} · {deadline}"))
    });
    print_rows("Open Deadlines by Project", deadlines);
    let actions = projects.flat_map(|project| {
        let code = project["code"].as_str().unwrap_or_default();
        let owners = owner_summary(&project["lawyer_dris"]);
        project["status"]["missing"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(move |action| format!("  {code} · {owners} · {action}"))
    });
    print_rows("Project readiness actions", actions);
}

fn print_rows(title: &str, lines: impl Iterator<Item = String>) {
    let mut lines = lines.peekable();
    if lines.peek().is_some() {
        println!("\n{title}");
        for line in lines {
            println!("{line}");
        }
    }
}

fn print(report: &Value, group: bool) {
    if let Some(as_of) = report["as_of"].as_str() {
        println!("Readiness as of {as_of}");
    }
    let mut exceptions = Vec::new();
    let mut projects = report["projects"].as_array().into_iter().flatten();
    if group && projects.clone().next().is_some() {
        for (practice, projects) in practice_groups(report) {
            let table = project_table(&mut projects.into_iter(), &mut exceptions);
            println!("{practice}\n{table}");
        }
    } else {
        println!("{}", project_table(&mut projects, &mut exceptions));
    }
    print_project_work(report);
    println!("\nDeadlines in the next seven days");
    for due in report["week_deadlines"].as_array().into_iter().flatten() {
        println!(
            "  {} · {} · {}",
            due["project_code"].as_str().unwrap_or_default(),
            due["due_local"].as_str().unwrap_or_default(),
            due["title"].as_str().unwrap_or("Deadline")
        );
    }
    if let Some(gaps) = report["calendar_gaps"]
        .as_array()
        .filter(|gaps| !gaps.is_empty())
    {
        println!("\nCalendar access gaps");
        for gap in gaps {
            println!(
                "  {} · {} · {}",
                gap["firm_id"].as_str().unwrap_or("Firm unavailable"),
                gap["project_code"].as_str().unwrap_or_default(),
                gap["reason"].as_str().unwrap_or_default()
            );
        }
    }
    println!("\nDraft index");
    for project in report["projects"].as_array().into_iter().flatten() {
        let code = project["code"].as_str().unwrap_or_default();
        for draft in project["draft_index"].as_array().into_iter().flatten() {
            println!(
                "  {code} · {} · {} · {} · {}",
                draft["template"].as_str().unwrap_or_default(),
                draft["current_state"]
                    .as_str()
                    .unwrap_or("State unavailable"),
                draft["last_transition_at"]
                    .as_str()
                    .unwrap_or("Transition time unavailable"),
                draft["href"].as_str().unwrap_or_default()
            );
        }
    }
    println!("\nDaily billing exceptions");
    if exceptions.is_empty() {
        println!("  None");
    }
    for line in exceptions {
        println!("  {line}");
    }
    let gaps: Vec<_> = report["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|project| {
            let code = project["code"].as_str().unwrap_or_default();
            source_gaps(project).map(move |(source, reason)| (code, source, reason))
        })
        .collect();
    if !gaps.is_empty() {
        println!("\nProject source gaps");
        for (code, source, reason) in gaps {
            println!(
                "  {code} · {} · {}",
                source.replace('_', " "),
                reason.replace('_', " ")
            );
        }
    }
    if let Some(error) = report["agreement_error"].as_str() {
        println!("Agreement evidence unavailable: {error}");
    }
    if let Some(blockers) = report["blockers"]
        .as_object()
        .filter(|rows| !rows.is_empty())
    {
        println!("\nShared blockers");
        for (blocker, count) in blockers {
            println!("  {blocker} · {count}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_update_labels_show_the_recorded_date_and_unavailable_reads() {
        let stale = json!({
            "last_client_update_at": "2028-07-01T16:30:00Z",
            "days_since": 8,
            "stale": true
        });
        assert_eq!(
            client_update_summary(&stale),
            "2028-07-01 · Overdue · 8 days"
        );
        assert_eq!(
            client_update_summary(&json!({"error": "unavailable"})),
            "Unavailable"
        );
    }

    #[test]
    fn personal_calendar_reads_distinguish_missing_scope_from_unverified_access() {
        let shared = json!({"calendar":{"project_calendar":{"readable":true}}});
        let readable = json!({"attorneys":[{"calendars":[{"kind":"primary","readable":true}]}]});
        let denied = json!({"attorneys":[{"calendars":[{"kind":"primary","readable":false,"missing":"scope"}]}]});
        assert_eq!(calendar_gap(&shared), None);
        assert_eq!(personal_calendar_gap(&readable), None);
        assert_eq!(personal_calendar_gap(&denied), Some("scope"));
        assert_eq!(
            personal_calendar_gap(&Value::Null),
            Some("personal_access_unverified")
        );
        assert_eq!(calendar_gap(&json!({})), Some("calendar_access_unverified"));
    }

    #[test]
    fn practice_groups_keep_report_order_within_each_group() {
        let report = json!({"projects": [
            {"code": "sample-stale", "practice_area": "estates"},
            {"code": "sample-unassigned"},
            {"code": "sample-current", "practice_area": "estates"}
        ]});
        let groups = practice_groups(&report);
        assert_eq!(
            groups["estates"],
            vec![&report["projects"][0], &report["projects"][2]]
        );
        assert_eq!(groups["Unassigned"], vec![&report["projects"][1]]);
    }

    #[test]
    fn next_deadline_labels_report_the_civil_date_with_its_recorded_cutoff() {
        let project = json!({"deadlines": [{
            "title":"Synthetic response", "due_at":"2028-07-13T06:59:00Z",
            "due_on":{"date":"2028-07-12","cutoff":"23:59:00","timezone":"America/Los_Angeles"},
            "due_local":"Wednesday, 12 Jul 2028 · 23:59:00 America/Los_Angeles"
        }]});
        assert_eq!(
            next_deadline(&project),
            "Wednesday, 12 Jul 2028 · 23:59:00 America/Los_Angeles • Synthetic response"
        );
    }

    #[test]
    fn the_open_only_inventory_cannot_look_like_an_empty_fleet() {
        assert!(serde_json::from_value::<Inventory>(json!([])).is_err());
        assert!(serde_json::from_value::<Inventory>(json!({"projects": []}))
            .unwrap()
            .projects
            .is_empty());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn readiness_keeps_other_projects_when_participation_is_revoked() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let open = Uuid::new_v4();
        let revoked = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path(deadlines::INVENTORY_PATH))
            .and(query_param("include_pitch", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"projects": [
                {"id": open, "code": "sample-open", "name": "Sample Open", "status": "pitch", "practice_area": "estates"},
                {"id": revoked, "code": "sample-revoked", "name": "Sample Revoked", "status": "open"}
            ]})))
            .mount(&server).await;
        let agreement = Uuid::new_v4();
        let proposed = Uuid::new_v4();
        let due = Utc::now() + chrono::Days::new(2);
        let upcoming = json!({"id": Uuid::new_v4(), "project_id": open,
            "due_at": due, "status": "open", "title": "Review supporting order"});
        let earlier = due - chrono::Days::new(1);
        let civil = json!({"date": earlier.date_naive(), "timezone": "UTC", "cutoff": "23:59:00"});
        let sooner = json!({"id": Uuid::new_v4(), "project_id": open,
            "due_at": earlier, "due_on": civil, "status": "open", "title": "File the sooner notice"});
        let notation_rows = json!([
            {"template_code":"second-scope","notation_id":proposed,"current_state":"lawyer_review",
             "workflow_states":["lawyer_review"],"state_entered_at":{},
             "last_transition_at":"2028-07-12T16:00:00Z","signature_state":"sent",
             "template_source_commit_sha":"0000000000000000000000000000000000000001"}
        ]);
        for (route, body) in [
            (
                "/app/api/onboarding-agreements".into(),
                json!([
                    {"project":"sample-open","title":"First engagement","state":"executed","document_id":agreement},
                    {"project":"sample-open","title":"Additional scope","state":"lawyer_review","notation_id":proposed}
                ]),
            ),
            (
                format!("/app/api/projects/{open}/notation-inventory"),
                notation_rows,
            ),
            (
                format!("/app/api/projects/{open}/status"),
                json!({"onboarding": {"status": "pitch"}, "lawyer_dris": ["Synthetic Lawyer"],
                    "missing": ["Verify execution of the onboarding letter."]}),
            ),
            (format!("/app/api/projects/{open}/billing"), json!({})),
            (
                format!("/app/api/projects/{open}/deadlines"),
                json!([sooner, upcoming]),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/access/report"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "project_calendar": {"readable": false}
            })))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{open}/billing")))
            .respond_with(ResponseTemplate::new(503))
            .with_priority(1)
            .mount(&server)
            .await;
        for _ in 0..2 {
            let report = read_report(&server.uri(), "fixture-token").await.unwrap();
            assert_eq!(report["complete"], false);
            assert_eq!(report["blockers"]["Project calendar access unverified"], 1);
            assert_eq!(report["calendar_gaps"].as_array().unwrap().len(), 1);
            assert_eq!(report["calendar_gaps"][0]["project_code"], "sample-open");
            assert_eq!(
                report["calendar_gaps"][0]["reason"],
                "calendar_access_unverified"
            );
            assert_eq!(report["projects"][0]["code"], "sample-revoked");
            assert!(report["projects"][0]["status"]["error"]
                .as_str()
                .unwrap()
                .contains("404"));
            assert_eq!(report["projects"][0]["status"]["reason"], "not_found");
            assert_eq!(report["projects"][1]["billing"]["reason"], "unavailable");
            assert_eq!(
                source_gaps(&report["projects"][0]).collect::<Vec<_>>(),
                [("status", "not_found")]
            );
            assert_eq!(
                source_gaps(&report["projects"][1]).collect::<Vec<_>>(),
                [("billing", "unavailable")]
            );
            assert_eq!(report["blockers"]["billing unavailable"], 1);
            assert_eq!(
                report["week_deadlines"][1]["title"],
                "Review supporting order"
            );
            assert_eq!(report["week_deadlines"], report["projects"][1]["deadlines"]);
            assert_eq!(
                report["projects"][1]["status"]["onboarding"]["status"],
                "pitch"
            );
            assert_project_readiness_evidence(&report["projects"][1], agreement, proposed);
        }
        assert_eq!(server.received_requests().await.unwrap().len(), 16);
    }

    fn assert_project_readiness_evidence(project: &Value, agreement: Uuid, proposed: Uuid) {
        assert_eq!(
            project["status"]["missing"],
            json!(["Verify execution of the onboarding letter."])
        );
        let owners = &project["lawyer_dris"];
        assert_eq!(owners, &json!(["Synthetic Lawyer"]));
        assert_eq!(owner_summary(owners), "Synthetic Lawyer");
        assert_eq!(owner_summary(&json!([])), "Unassigned");
        assert_eq!(owner_summary(&Value::Null), "Unavailable");
        let scopes = &project["status"]["agreements"];
        assert_eq!(scopes[0]["document_id"], agreement.to_string());
        assert_eq!(scopes[0]["state"], "executed");
        assert_eq!(scopes[1]["state"], "lawyer_review");
        let draft = &project["draft_index"][0];
        assert_eq!(draft["notation_id"], proposed.to_string());
        assert_eq!(draft["current_state"], "lawyer_review");
        assert_eq!(draft["last_transition_at"], "2028-07-12T16:00:00Z");
        assert_eq!(draft["signature_state"], "sent");
        assert_eq!(
            draft["template_source_commit_sha"],
            "0000000000000000000000000000000000000001"
        );
    }

    #[tokio::test]
    async fn a_firm_without_an_owner_uses_one_read_of_the_personal_calendar() {
        use wiremock::matchers::{body_json, method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let firm = Uuid::new_v4();
        let ids = [Uuid::new_v4(), Uuid::new_v4()];
        let projects: Vec<_> = ids
            .iter()
            .enumerate()
            .map(|(i, id)| {
                json!({"id": id, "code": format!("sample-{i}"), "name": "Synthetic Project",
                       "status": "open", "firm_id": firm})
            })
            .collect();
        Mock::given(method("GET"))
            .and(path(deadlines::INVENTORY_PATH))
            .and(query_param("include_pitch", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"projects": projects})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/onboarding-agreements"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        for id in ids {
            for (suffix, value) in [
                ("status", json!({"firm_integrations": {"calendar": false}})),
                ("billing", json!({})),
                ("deadlines", json!([])),
                ("notation-inventory", json!([])),
            ] {
                Mock::given(method("GET"))
                    .and(path(format!("/app/api/projects/{id}/{suffix}")))
                    .respond_with(ResponseTemplate::new(200).set_body_json(value))
                    .mount(&server)
                    .await;
            }
        }
        let host = server.uri();
        let _login = crate::projects::test_login::signed_in(&host).await;
        for (readable, missing) in [(true, None), (false, Some("scope"))] {
            let _probe = Mock::given(method("POST"))
                .and(path("/app/api/calendars/access/report"))
                .and(body_json(json!({"personal": true})))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "attorneys": [{"calendars": [
                        {"kind": "primary", "readable": readable, "missing": missing}
                    ]}]
                })))
                .expect(2)
                .mount_as_scoped(&server)
                .await;

            let report = read_report(&host, "fixture-token").await.unwrap();
            let gaps = report["calendar_gaps"].as_array().unwrap();
            let projects = report["projects"].as_array().unwrap();
            assert_eq!(
                report["blockers"],
                json!({"Project calendar firm_owner": 2})
            );
            assert_eq!(gaps.len(), 2);
            for (i, (gap, project)) in gaps.iter().zip(projects).enumerate() {
                assert_eq!(gap["firm_id"], firm.to_string());
                assert_eq!(gap["project_code"], format!("sample-{i}"));
                assert_eq!(gap["reason"], "firm_owner");
                assert_eq!(
                    project["calendar"]["personal_calendar"],
                    json!({"readable": readable, "missing": missing})
                );
            }
            assert_eq!(report["complete"], false);
            let mut exceptions = Vec::new();
            let table = project_table(&mut projects.iter(), &mut exceptions).to_string();
            assert!(table.contains("No Firm calendar owner"));
            assert!(table.contains(if readable {
                "Personal calendar readable"
            } else {
                "Personal calendar access missing"
            }));
            assert_eq!(run(Some(&host), !readable, false).await, ExitCode::FAILURE);
        }
    }

    #[test]
    fn engagement_evidence_excludes_unrelated_and_unidentified_envelopes() {
        let status = json!({"envelopes": [
            {"notation_id": null, "envelope": {"envelopeId": "unrelated", "status": "completed"}},
            {"notation_id": null, "envelope": {"envelopeId": "engagement", "status": "sent"}}
        ]});
        let agreements = [OnboardingAgreement {
            project: "sample-matter".into(),
            title: "Engagement".into(),
            state: "requested".into(),
            notation_id: None,
            document_id: None,
            envelope_id: Some("engagement".into()),
        }];
        let envelopes = engagement_envelopes(&status, "sample-matter", &agreements);
        assert_eq!(envelopes, vec![&status["envelopes"][1]["envelope"]]);
        assert!(engagement_envelopes(&status, "another-matter", &agreements).is_empty());

        // An agreement drafted as a Notation is matched by that Notation.
        let notation = Uuid::from_u128(5);
        let [mut drafted] = agreements;
        drafted.notation_id = Some(notation);
        drafted.envelope_id = None;
        let status = json!({"envelopes": [
            {"notation_id": notation, "envelope": {"envelopeId": "drafted", "status": "sent"}},
            {"notation_id": null, "envelope": {"envelopeId": "engagement", "status": "sent"}}
        ]});
        assert_eq!(
            engagement_envelopes(&status, "sample-matter", &[drafted]),
            [&status["envelopes"][0]["envelope"]]
        );
    }

    fn billing() -> Value {
        let annotation = Uuid::from_u128(1);
        let claim = |id: u128, cents: Option<i64>, action: Option<&str>| {
            json!({"project": "sample-matter", "id": Uuid::from_u128(id), "benefit": "Synthetic benefit",
                   "performed_on": "2028-07-01", "status": "completed", "next_action": action,
                   "projected_fee_cents": null, "filed_cents": null,
                   "approved_outstanding_cents": cents, "net_cash_received_cents": 0})
        };
        json!({
            "needs_my_action": [
                {"project": "sample-matter", "annotation_id": annotation, "change_id": "c1",
                 "performed_on": "2028-07-02", "next_action": "Approve the time"},
                {"project": "sample-matter", "pending_proposals": 2, "next_action": "Review proposals"},
                {"project": "sample-matter", "next_action": "Allocate the work"},
                claim(2, Some(12_500), Some("File the claim")),
            ],
            "my_time": [
                {"project": "sample-matter", "id": annotation, "performed_on": "2028-07-02",
                 "minutes": 30, "description": "Synthetic", "status": "pending_review"},
                {"project": "sample-matter", "id": Uuid::from_u128(3), "performed_on": "2028-07-03",
                 "minutes": 45, "description": "Synthetic", "status": "pending_review"},
                {"project": "sample-matter", "id": Uuid::from_u128(4), "performed_on": "2028-07-03",
                 "minutes": 15, "description": "Synthetic", "status": "approved"},
            ],
            "verified_projected_fees": [], "unverified_fees": [], "contingency": [],
            "other_claims": [claim(5, Some(0), None), claim(6, Some(900), None)],
        })
    }

    #[test]
    fn billing_exceptions_prefer_the_action_and_skip_settled_claims() {
        let mut lines = Vec::new();
        billing_exceptions("sample-matter", &billing(), &mut lines);
        assert_eq!(lines.len(), 6, "{lines:#?}");
        assert!(lines[0].ends_with("Pending time · 2028-07-02 · Approve the time"));
        assert!(lines
            .iter()
            .any(|line| line.ends_with("Pending time · 2028-07-03 · 45 min")));
        assert!(lines
            .iter()
            .any(|line| line.contains("2 pending Time Entry Proposals")));
        assert!(lines
            .iter()
            .any(|line| line.contains("Completed unallocated work")));
        assert!(lines
            .iter()
            .any(|line| line.contains("Claim · Synthetic benefit")
                && line.ends_with("File the claim")));
        let mut unavailable = Vec::new();
        billing_exceptions("sample-matter", &json!({"error": "x"}), &mut unavailable);
        assert_eq!(unavailable, ["sample-matter · Billing unavailable"]);
        assert_eq!(billing_summary(&Value::Null), "Unavailable");
        assert_eq!(
            billing_summary(&billing()),
            "4 actions, 0 fee projections, 2 other claims"
        );
    }

    #[test]
    fn labels_cover_missing_deadlines_and_updates() {
        assert_eq!(next_deadline(&json!({"deadlines": []})), "None recorded");
        assert_eq!(
            next_deadline(&json!({"deadlines": {"error": "x"}})),
            "Unavailable"
        );
        assert_eq!(
            next_deadline(
                &json!({"deadlines": [{"due_at": "2028-07-01T00:00:00Z", "overdue": true}]})
            ),
            "Overdue 2028-07-01T00:00:00Z • Deadline"
        );
        assert_eq!(
            client_update_summary(&json!({"days_since": 3})),
            "3 days ago"
        );
        assert_eq!(
            client_update_summary(&json!({"stale": true})),
            "Overdue · no update on file"
        );
        assert_eq!(client_update_summary(&json!({})), "No update on file");
    }

    #[test]
    fn the_table_report_renders_every_section() {
        let project = json!({
            "code": "sample-matter", "practice_area": "estates", "lawyer_dris": ["Synthetic Lawyer"],
            "deadlines": [{"title": "Respond", "overdue": true, "due_at": "2028-06-30T12:00:00Z"}],
            "billing": billing(), "client_update": {"days_since": 1},
            "status": {"onboarding": {"status": "open"}, "engagement_envelopes": [{"status": "sent"}],
                "missing": ["Verify the signed engagement."]},
            "calendar": {"project_calendar": {"readable": true}},
            "draft_index": [{"template": "letter", "current_state": "lawyer_review", "href": "https://example.test"}],
        });
        let failing = json!({"code": "sample-other", "status": {"error": "x", "reason": "not_found"},
                             "calendar": {"project_calendar": {"missing": "scope"}}});
        let report = json!({
            "as_of": "2028-07-01T00:00:00Z",
            "projects": [project.clone(), failing.clone()],
            "week_deadlines": [{"project_code": "sample-matter", "due_local": "Monday", "title": "Respond"}],
            "calendar_gaps": [{"project_code": "sample-other", "reason": "scope"}],
            "agreement_error": "unavailable",
            "blockers": {"status not found": 1},
        });
        print(&report, true);
        print(&report, false);
        print(&json!({"projects": []}), true);
        let mut exceptions = Vec::new();
        let table =
            project_table(&mut [&project, &failing].into_iter(), &mut exceptions).to_string();
        assert!(
            table.contains("Readable") && table.contains("scope"),
            "{table}"
        );
        for (readable, label) in [
            (true, "Personal calendar readable"),
            (false, "Personal calendar access missing"),
        ] {
            let unowned = json!({"code": "sample-unowned",
                "calendar": {"personal_calendar": {"readable": readable}}});
            let rows = project_table(&mut std::iter::once(&unowned), &mut Vec::new()).to_string();
            let words = rows.replace(['│', '┆'], " ");
            assert!(label.split(' ').all(|word| words.contains(word)), "{rows}");
        }
        assert!(table.contains("Dispatch unverified"), "{table}");
        assert!(table.contains("sent"), "{table}");
        assert!(exceptions
            .iter()
            .any(|line| line.starts_with("sample-other · Billing unavailable")));
    }

    #[tokio::test]
    async fn the_status_command_prints_the_report_and_fails_when_incomplete() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        Mock::given(method("GET"))
            .and(path(deadlines::INVENTORY_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"projects": []})))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/onboarding-agreements"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        let host = server.uri();
        assert_eq!(run(Some(&host), true, true).await, ExitCode::SUCCESS);
        assert_eq!(run(Some(&host), false, false).await, ExitCode::SUCCESS);
        server.reset().await;
        assert_eq!(run(Some(&host), true, false).await, ExitCode::FAILURE);

        // A listed Project whose sources cannot be read is grouped and reported incomplete.
        let project = json!({"id": Uuid::new_v4(), "code": "sample-0", "name": "Synthetic Project",
                             "status": "open", "firm_id": Uuid::new_v4()});
        Mock::given(method("GET"))
            .and(path(deadlines::INVENTORY_PATH))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"projects": [project]})))
            .mount(&server)
            .await;
        assert_eq!(run(Some(&host), true, true).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_failed_read_says_whether_the_site_was_reachable() {
        let refused = reqwest::Client::new()
            .get("http://127.0.0.1:1/")
            .send()
            .await;
        let refused = read_failure(&refused.unwrap_err().into());
        assert_eq!(refused["reason"], "unavailable");
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::any())
            .respond_with(wiremock::ResponseTemplate::new(418))
            .mount(&server)
            .await;
        let refused = reqwest::get(server.uri()).await.unwrap().error_for_status();
        let refused = read_failure(&refused.unwrap_err().into());
        assert_eq!(refused["reason"], "read_failed");
        let other = read_failure(&anyhow::anyhow!("synthetic"));
        assert_eq!(
            (&other["reason"], &other["error"]),
            (&json!("read_failed"), &json!("synthetic"))
        );
    }
}
