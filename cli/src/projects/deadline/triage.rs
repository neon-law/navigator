//! Resolve overdue Deadlines across the caller's participating Projects, and
//! complete a court-filing Deadline early with the accepted filing that
//! satisfied it.

use std::{collections::HashSet, path::Path, process::ExitCode};

use anyhow::{anyhow, ensure, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{deadline_brief, manifest, remote, Deadline, Project};

const SHORT_ID_LEN: usize = 12;

pub(super) fn short_id(id: Uuid) -> String {
    let id = id.simple().to_string();
    id[id.len() - SHORT_ID_LEN..].to_owned()
}

#[derive(Clone, Copy)]
pub(crate) enum Action<'a> {
    /// Complete; naming an accepted e-filing lets a filing Deadline close before it is due.
    Complete(Option<&'a str>),
    Cancel,
    Defer(DeferTarget),
}

#[derive(Clone, Copy, Debug)]
pub enum DeferTarget {
    On(NaiveDate),
    After(u64),
}

impl std::str::FromStr for DeferTarget {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        if let Ok(date) = value.parse() {
            return Ok(Self::On(date));
        }
        value
            .strip_prefix('+')
            .and_then(|days| days.strip_suffix('d'))
            .and_then(|days| days.parse::<u64>().ok())
            .filter(|days| *days > 0)
            .map(Self::After)
            .ok_or_else(|| "use YYYY-MM-DD or a positive relative date such as +3d".into())
    }
}

impl DeferTarget {
    fn preview(self, expected: &str) -> Value {
        let mut request = json!({"action":"defer", "expected_due_at":expected, "preview":true});
        match self {
            Self::On(date) => request["target_due_on"] = json!(date),
            Self::After(days) => request["relative_days"] = json!(days),
        }
        request
    }
}

#[derive(serde::Deserialize)]
struct DeferralPlan {
    target_due_on: NaiveDate,
    target_due_at: DateTime<FixedOffset>,
    already_applied: bool,
    requires_court_review: bool,
    confirmation_needed: bool,
}

fn triage_url(base: &str, project: &Project, row: &Deadline) -> String {
    format!(
        "{base}/app/api/projects/{}/deadlines/{}/triage",
        project.id, row.id
    )
}

impl Action<'_> {
    const fn verb(self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Cancel => "cancel",
            Self::Defer(_) => "defer",
        }
    }

    const fn target(self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Cancel => "cancelled",
            Self::Defer(_) => "open",
        }
    }
}

pub(crate) async fn run(
    host: Option<&str>,
    project: Option<&str>,
    ids: &[String],
    dry_run: bool,
    confirmed: bool,
    action: Action<'_>,
) -> ExitCode {
    let local = manifest::read(Path::new("."));
    if let [id] = ids {
        if let Ok(id) = id.parse::<Uuid>() {
            if !dry_run
                && !confirmed
                && (project.is_some() || local.as_ref().is_some_and(|row| row.project.is_some()))
            {
                match action {
                    Action::Complete(None) => return super::complete(host, project, id).await,
                    Action::Cancel => return super::cancel(host, project, id).await,
                    Action::Complete(Some(_)) | Action::Defer(_) => {}
                }
            }
        }
    }
    let host = host.or_else(|| local.as_ref().and_then(|row| row.host.as_deref()));
    match apply(host, project, ids, dry_run, confirmed, action).await {
        Ok(report) => {
            println!("{report}");
            if report["complete"] == true {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("navigator project deadline: {error:#}");
            ExitCode::FAILURE
        }
    }
}

struct Planned<'a> {
    project: &'a Project,
    row: &'a Deadline,
    already: bool,
    confirmation_needed: bool,
    deferral: Option<DeferralPlan>,
}

async fn apply(
    host: Option<&str>,
    project: Option<&str>,
    ids: &[String],
    dry_run: bool,
    confirmed: bool,
    action: Action<'_>,
) -> Result<Value> {
    let (base, token) = remote::resolve(host)?;
    let client = remote::authenticated_client_builder(&base)?.build()?;
    let batch: deadline_brief::DeadlineBatch = deadline_brief::list(
        &client,
        format!("{base}{}?scope=participating&include_deadlines=true&status=open&status=complete&status=cancelled",
            deadline_brief::INVENTORY_PATH),
        &token,
    ).await.context("read the participating Deadline inventory")?;
    ensure!(
        batch.confirms_participation_scope(),
        "the site did not confirm participation-wide Deadline coverage"
    );
    let groups = deadline_brief::partition_batch(batch)?;
    let now = Utc::now();
    let mut seen = HashSet::new();
    let mut planned = Vec::new();
    for input in ids {
        let (project, row) = resolve(&groups, project, input)?;
        if !seen.insert(row.id) {
            continue;
        }
        let deferral = if let Action::Defer(target) = action {
            let request = client
                .post(triage_url(&base, project, row))
                .bearer_auth(&token)
                .json(&target.preview(&row.due_at));
            let plan: DeferralPlan =
                serde_json::from_value(super::call(request, "preview deferral").await?)
                    .context("read the deferral preview")?;
            Some(plan)
        } else {
            None
        };
        let already = deferral
            .as_ref()
            .map_or(row.status == action.target(), |plan| plan.already_applied);
        let filed = matches!(action, Action::Complete(Some(_)));
        ensure!(
            already
                || (row.status == "open"
                    && (filed || deadline_brief::due_utc(row).is_some_and(|due| due < now))),
            "Deadline {} is not open and overdue; complete a filing Deadline early with --filing",
            short_id(row.id),
        );
        let confirmation_needed = deferral.as_ref().map_or_else(
            || {
                !already
                    && matches!(
                        row.authority_kind.as_str(),
                        "court_order" | "court_setting" | "contract"
                    )
            },
            |plan| plan.confirmation_needed,
        );
        let court_review = deferral
            .as_ref()
            .is_some_and(|plan| plan.requires_court_review);
        ensure!(
            dry_run || already || !court_review,
            "queue the revised court date for evidence-backed Lawyer Review"
        );
        ensure!(
            dry_run || confirmed || !confirmation_needed,
            "Deadline {} requires --confirm; use --dry-run to review the complete plan",
            short_id(row.id),
        );
        planned.push(Planned {
            project,
            row,
            already,
            confirmation_needed,
            deferral,
        });
    }

    let mut results = Vec::new();
    for plan in planned {
        results.push(apply_plan(&client, &base, &token, plan, dry_run, confirmed, action).await);
    }
    Ok(
        json!({"dry_run": dry_run, "complete": results.iter().all(|row| row["outcome"] != "failed"), "results": results}),
    )
}

async fn apply_plan(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    plan: Planned<'_>,
    dry_run: bool,
    confirmed: bool,
    action: Action<'_>,
) -> Value {
    let Planned {
        project,
        row,
        already,
        confirmation_needed,
        deferral,
    } = plan;
    let mut result = json!({"id": row.id, "short_id": short_id(row.id), "project_code": project.code,
        "title": row.title, "authority_kind": row.authority_kind, "due_at": row.due_at,
        "current_status": row.status, "target_status": action.target(),
        "confirmation_needed": confirmation_needed && !confirmed});
    if let Some(plan) = &deferral {
        result["target_due_on"] = json!(plan.target_due_on);
        result["target_due_at"] = json!(plan.target_due_at);
        result["requires_court_review"] = json!(plan.requires_court_review);
    }
    result["outcome"] = if already {
        json!("already_applied")
    } else if dry_run {
        json!("planned")
    } else {
        let mut body = json!({"action": action.verb(), "confirmed": confirmed});
        if let Action::Complete(Some(filing)) = action {
            body["filing"] = json!(filing);
        }
        if let Some(plan) = &deferral {
            body["expected_due_at"] = json!(row.due_at);
            body["target_due_on"] = json!(plan.target_due_on);
        }
        let request = client
            .post(triage_url(base, project, row))
            .bearer_auth(token)
            .json(&body);
        match super::call(request, action.verb()).await {
            Ok(saved)
                if saved["id"] == json!(row.id)
                    && saved["status"] == action.target()
                    && deferral.as_ref().is_none_or(|plan| {
                        saved["due_at"]
                            .as_str()
                            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                            == Some(plan.target_due_at)
                    }) =>
            {
                result["deadline"] = saved;
                json!("applied")
            }
            Ok(_) => {
                result["error"] =
                    json!("the response did not verify the requested Deadline change");
                json!("failed")
            }
            Err(error) => {
                result["error"] = json!(format!("{error:#}"));
                json!("failed")
            }
        }
    };
    result
}

fn resolve<'a>(
    groups: &'a [(Project, Vec<Deadline>)],
    project: Option<&str>,
    input: &str,
) -> Result<(&'a Project, &'a Deadline)> {
    let full = input.parse::<Uuid>().ok();
    ensure!(
        full.is_some()
            || (input.len() == SHORT_ID_LEN && input.bytes().all(|b| b.is_ascii_hexdigit())),
        "use a full Deadline UUID or a {SHORT_ID_LEN}-digit ID from deadline list"
    );
    let prefix = input.to_ascii_lowercase();
    let mut candidates = groups
        .iter()
        .filter(|(row, _)| project.is_none_or(|code| row.code == code))
        .flat_map(|(project, rows)| rows.iter().map(move |row| (project, row)))
        .filter(|(_, row)| full.map_or_else(|| short_id(row.id) == prefix, |id| row.id == id));
    let row = candidates
        .next()
        .ok_or_else(|| anyhow!("no visible Deadline matches `{input}`"))?;
    ensure!(
        candidates.next().is_none(),
        "ambiguous Deadline ID `{input}`; use the full UUID"
    );
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferral_preview_sends_the_target_without_local_time_zone_conversions() {
        let start = "2030-12-31T16:00:00-05:00";
        let relative = "+2d".parse::<DeferTarget>().unwrap();
        assert_eq!(relative.preview(start)["relative_days"], 2);
        let absolute = "2031-02-01".parse::<DeferTarget>().unwrap();
        assert_eq!(absolute.preview(start)["target_due_on"], "2031-02-01");
        assert!("+0d".parse::<DeferTarget>().is_err());
        assert!("-2d".parse::<DeferTarget>().is_err());
    }
}
