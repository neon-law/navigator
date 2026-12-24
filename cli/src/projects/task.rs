//! Operate on the same Project Tasks as the Navigator portal.

use std::{path::Path, process::ExitCode, time::Duration};

use anyhow::{bail, Context, Result};
use chrono::{NaiveDate, Utc};
use clap::{Args, Subcommand};
use reqwest::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

use super::deadline::FilingOpts;
use super::{deadline_brief, manifest};
use crate::{commands::parse_calendar_date, legal_plans, remote};

#[derive(Subcommand)]
pub enum TaskCmd {
    /// List Tasks across visible open Projects, or on one Project with --project.
    List(TaskList),
    /// Read one Task by UUID.
    Show { id: Uuid },
    /// Create a Task in todo.
    Create {
        #[arg(long)]
        title: String,
        /// The calendar date the work is due (YYYY-MM-DD).
        #[arg(long, value_parser = parse_calendar_date)]
        due_on: NaiveDate,
        /// Optional details for the Task.
        #[arg(long)]
        body: Option<String>,
        /// The participant to assign: an email address, `me` for the signed-in lawyer, or a Person UUID.
        #[arg(long, value_parser = parse_assignee)]
        assignee: Option<Assignee>,
        #[command(flatten)]
        filing: FilingOpts,
    },
    /// Edit the title, details, calendar due date, or filing record of a Task.
    #[command(group(clap::ArgGroup::new("changes").required(true).multiple(true)
        .args(["title", "body", "clear_body", "due_on", "efiling_system", "clear_filing"])))]
    Update {
        id: Uuid,
        #[arg(long)]
        title: Option<String>,
        #[arg(long, conflicts_with = "clear_body")]
        body: Option<String>,
        #[arg(long)]
        clear_body: bool,
        /// The new calendar date (YYYY-MM-DD).
        #[arg(long, value_parser = parse_calendar_date)]
        due_on: Option<NaiveDate>,
        #[command(flatten)]
        filing: FilingOpts,
        /// Remove the filing record.
        #[arg(long, conflicts_with = "efiling_system")]
        clear_filing: bool,
    },
    /// Remove a Task from working views and retain its audit history.
    Delete { id: Uuid },
    /// Set or clear a Task's assignee.
    Assign {
        /// Task UUID from the list.
        id: Uuid,
        /// The participant to assign: an email address, `me` for the signed-in lawyer, or a Person UUID.
        #[arg(long, value_parser = parse_assignee, required_unless_present = "clear", conflicts_with = "clear")]
        assignee: Option<Assignee>,
        /// Clear the current assignment.
        #[arg(long)]
        clear: bool,
    },
    /// Move a Task from todo to in progress.
    Start {
        /// Task UUID from the list.
        id: Uuid,
    },
    /// Move a Task from in progress to done, optionally with its Resolution.
    Complete {
        /// Task UUID from the list.
        id: Uuid,
        #[command(flatten)]
        resolution: ResolutionOpts,
    },
    /// Correct the Resolution of a done Task. The Task history keeps the one it replaces.
    Resolve {
        /// Task UUID from the list.
        id: Uuid,
        #[command(flatten)]
        resolution: ResolutionOpts,
    },
    /// Record or clear what blocks an open Task and the next action, leaving its state and due date alone.
    Block {
        /// Task UUID from the list.
        id: Uuid,
        /// What still blocks the Task.
        #[arg(long, required_unless_present = "clear", conflicts_with = "clear")]
        note: Option<String>,
        /// The next step that clears the blocker.
        #[arg(long, requires = "note")]
        next_action: Option<String>,
        /// Clear the current blocker note.
        #[arg(long)]
        clear: bool,
    },
}

/// Whom `--assignee` names. Every form resolves to a Person who participates on the Project.
#[derive(Clone, Debug)]
pub enum Assignee {
    /// The signed-in lawyer.
    Me,
    Email(String),
    Person(Uuid),
}

fn parse_assignee(raw: &str) -> Result<Assignee, String> {
    if raw == "me" {
        return Ok(Assignee::Me);
    }
    if let Ok(id) = raw.parse() {
        return Ok(Assignee::Person(id));
    }
    if raw.contains('@') {
        return Ok(Assignee::Email(raw.to_owned()));
    }
    Err(format!(
        "`{raw}` is not an email address, `me`, or a Person UUID"
    ))
}

impl std::fmt::Display for Assignee {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Me => f.write_str("me"),
            Self::Email(email) => f.write_str(email),
            Self::Person(id) => write!(f, "{id}"),
        }
    }
}

impl Assignee {
    fn id(&self) -> Result<Uuid> {
        match self {
            Self::Person(id) => Ok(*id),
            _ => bail!("`{self}` is not resolved to a Person"),
        }
    }

    /// The Person UUID of the participant on the Project at `route` this names, or a refusal naming `project`.
    async fn resolve(
        &self,
        client: &reqwest::Client,
        route: &str,
        token: &str,
        project: &str,
    ) -> Result<Uuid> {
        let base = &route[..route
            .find("/app/api/projects/")
            .context("read the Project route")?];
        let email = match self {
            Self::Person(_) => None,
            Self::Email(email) => Some(email.clone()),
            Self::Me => Some(
                crate::login::fetch_whoami(base, token)
                    .await?
                    .email
                    .context("the signed-in session names no email address")?,
            ),
        };
        let id = match email {
            None => self.id()?,
            Some(email) => {
                let request = client
                    .post(format!("{base}/app/api/people/resolve"))
                    .json(&json!({"email": email}));
                match read(request, token).await? {
                    Some(person) => person["id"]
                        .as_str()
                        .and_then(|id| id.parse().ok())
                        .context("the Person response has no id")?,
                    None => bail!("`{self}` is not a participant on Project {project}"),
                }
            }
        };
        let participants = read(client.get(format!("{route}/participants")), token)
            .await?
            .context("the Project participants are not readable")?;
        let participating = participants
            .as_array()
            .is_some_and(|rows| rows.iter().any(|row| row["person_id"] == json!(id)));
        if !participating {
            bail!("`{self}` is not a participant on Project {project}");
        }
        Ok(id)
    }
}

/// Send an authenticated read; `None` when the site answers 404.
async fn read(request: reqwest::RequestBuilder, token: &str) -> Result<Option<Value>> {
    let response = request
        .bearer_auth(token)
        .send()
        .await
        .context("resolve the assignee")?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let body = response.text().await.context("read the assignee lookup")?;
    if !status.is_success() {
        bail!("{}", remote::server_error(status, &body));
    }
    serde_json::from_str(&body)
        .map(Some)
        .context("parse the assignee lookup")
}

/// A Task's Resolution: why it is done and the records on the same Project that show it.
#[derive(Args, Default)]
pub struct ResolutionOpts {
    /// How the Task came to be done.
    #[arg(long, value_parser = ["completed", "already_done", "superseded", "no_action_needed"])]
    outcome: Option<String>,
    /// A short explanation of the outcome.
    #[arg(long, requires = "outcome")]
    explanation: Option<String>,
    /// Evidence on the same Project as KIND:UUID, where KIND is document, notation, deadline, or communication.
    /// Repeat for each record.
    #[arg(long, requires = "outcome", value_parser = parse_evidence)]
    evidence: Vec<Value>,
}

impl ResolutionOpts {
    fn field(self) -> Result<Option<Value>> {
        let Some(outcome) = self.outcome else {
            return Ok(None);
        };
        let Some(explanation) = self.explanation else {
            bail!("--outcome needs --explanation");
        };
        Ok(Some(
            json!({"outcome": outcome, "explanation": explanation, "evidence": self.evidence}),
        ))
    }
}

fn parse_evidence(raw: &str) -> Result<Value, String> {
    let (kind, id) = raw
        .split_once(':')
        .ok_or_else(|| "use KIND:UUID".to_string())?;
    if !["document", "notation", "deadline", "communication"].contains(&kind) {
        return Err(format!(
            "unknown evidence kind `{kind}`; use document, notation, deadline, or communication"
        ));
    }
    let id: Uuid = id.parse().map_err(|_| format!("`{id}` is not a UUID"))?;
    Ok(json!({"kind": kind, "id": id}))
}

#[derive(Args, Default)]
pub struct TaskList {
    /// Task state to include.
    #[arg(long, value_parser = ["todo", "in_progress", "done"], conflicts_with = "open")]
    state: Option<String>,
    /// Include only todo and in-progress Tasks.
    #[arg(long)]
    open: bool,
    #[command(flatten)]
    date: TaskDateFilter,
    /// IANA time zone for today's date. Defaults to the local zone.
    #[arg(long)]
    timezone: Option<String>,
    /// Read all hosts with stored Navigator sessions.
    #[arg(long, conflicts_with = "host")]
    all_hosts: bool,
}

#[derive(Args, Default)]
struct TaskDateFilter {
    /// Include only Tasks due on or before this date (YYYY-MM-DD).
    #[arg(long, value_parser = parse_calendar_date)]
    due_by: Option<NaiveDate>,
    /// Include only open Tasks due before today.
    #[arg(long)]
    overdue: bool,
    /// Include only Tasks without a due date.
    #[arg(long, conflicts_with_all = ["due_by", "overdue"])]
    no_due_date: bool,
}

impl TaskList {
    fn includes(&self, row: &Value, today: NaiveDate) -> bool {
        if (self.open || self.date.overdue) && !is_open(row) {
            return false;
        }
        if self
            .state
            .as_deref()
            .is_some_and(|state| row["state"] != state)
        {
            return false;
        }
        self.date.includes(row, today)
    }
}

impl TaskDateFilter {
    fn includes(&self, row: &Value, today: NaiveDate) -> bool {
        let due = due_date(row);
        (!self.no_due_date || row["due_on"].is_null())
            && self
                .due_by
                .is_none_or(|limit| due.is_some_and(|date| date <= limit))
            && (!self.overdue || due.is_some_and(|date| date < today))
    }
}

pub(super) fn is_open(row: &Value) -> bool {
    matches!(row["state"].as_str(), Some("todo" | "in_progress"))
}

pub(super) fn due_date(row: &Value) -> Option<NaiveDate> {
    row["due_on"].as_str()?.parse().ok()
}

impl TaskCmd {
    fn request(self) -> Result<(Method, String, Option<Value>)> {
        Ok(match self {
            Self::List(_) => (Method::GET, "tasks".into(), None),
            Self::Show { id } => (Method::GET, format!("tasks/{id}"), None),
            Self::Create {
                title,
                due_on,
                body,
                assignee,
                filing,
            } => {
                let assignee = assignee.as_ref().map(Assignee::id).transpose()?;
                let mut task = json!({"title": title, "due_on": due_on, "body": body, "assignee_id": assignee});
                if let Some(filing) = filing.field(false)? {
                    task["filing"] = filing;
                }
                (Method::POST, "tasks".into(), Some(task))
            }
            Self::Update {
                id,
                title,
                body,
                clear_body,
                due_on,
                filing,
                clear_filing,
            } => {
                let mut changes = serde_json::Map::new();
                if let Some(filing) = filing.field(clear_filing)? {
                    changes.insert("filing".into(), filing);
                }
                if let Some(title) = title {
                    changes.insert("title".into(), json!(title));
                }
                if let Some(body) = body.or_else(|| clear_body.then(String::new)) {
                    changes.insert("body".into(), json!(body));
                }
                if let Some(due_on) = due_on {
                    changes.insert("due_on".into(), json!(due_on));
                }
                (
                    Method::PATCH,
                    format!("tasks/{id}"),
                    Some(Value::Object(changes)),
                )
            }
            Self::Delete { id } => (Method::DELETE, format!("tasks/{id}"), None),
            Self::Assign { id, assignee, .. } => (
                Method::POST,
                format!("tasks/{id}/assign"),
                Some(json!({"assignee_id": assignee.as_ref().map(Assignee::id).transpose()?})),
            ),
            Self::Start { id } => (
                Method::POST,
                format!("tasks/{id}/transition"),
                Some(json!({"state": "in_progress"})),
            ),
            Self::Complete { id, resolution } => {
                let mut body = json!({"state": "done"});
                if let Some(resolution) = resolution.field()? {
                    body["resolution"] = resolution;
                }
                (Method::POST, format!("tasks/{id}/transition"), Some(body))
            }
            Self::Resolve { id, resolution } => (
                Method::POST,
                format!("tasks/{id}/resolution"),
                Some(
                    resolution
                        .field()?
                        .context("give the corrected Resolution with --outcome")?,
                ),
            ),
            Self::Block {
                id,
                note,
                next_action,
                ..
            } => (
                Method::POST,
                format!("tasks/{id}/blocker"),
                Some(
                    json!({"blocker": note.map(|note| json!({"note": note, "next_action": next_action}))}),
                ),
            ),
        })
    }
}

pub async fn run(host: Option<&str>, project: Option<&str>, action: TaskCmd) -> ExitCode {
    let report = match action {
        TaskCmd::List(options) => list(host, project, options).await,
        action => execute(host, project, action)
            .await
            .map(|value| (value, true)),
    };
    match report.and_then(|(value, complete)| Ok((serde_json::to_string_pretty(&value)?, complete)))
    {
        Ok((value, complete)) => {
            println!("{value}");
            if complete {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("navigator project task: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub(super) async fn execute(
    host: Option<&str>,
    project: Option<&str>,
    mut action: TaskCmd,
) -> Result<Value> {
    let (route, token, _) = legal_plans::project_route(host, project).await?;
    let client = remote::authenticated_client_builder(&route)?
        .timeout(Duration::from_secs(30))
        .build()?;
    if let TaskCmd::Create {
        assignee: Some(assignee),
        ..
    }
    | TaskCmd::Assign {
        assignee: Some(assignee),
        ..
    } = &mut action
    {
        let (_, code) = super::project_target(host, project)?;
        *assignee = Assignee::Person(assignee.resolve(&client, &route, &token, &code).await?);
    }
    send(&client, &route, &token, action, &mut std::io::stderr()).await
}

/// Send `action` to the Project Task door at `route`. Before a create, write a warning to `warnings` for each open
/// Task on the Project whose title matches, and create anyway.
async fn send(
    client: &reqwest::Client,
    route: &str,
    token: &str,
    action: TaskCmd,
    warnings: &mut (dyn std::io::Write + Send),
) -> Result<Value> {
    if let TaskCmd::Create { title, .. } = &action {
        let title = title.trim().to_lowercase();
        if let Ok(Some(rows)) = read(client.get(format!("{route}/tasks")), token).await {
            for row in rows["tasks"].as_array().into_iter().flatten() {
                if is_open(row)
                    && row["title"]
                        .as_str()
                        .is_some_and(|other| other.trim().to_lowercase() == title)
                {
                    writeln!(
                        warnings,
                        "navigator project task: open Task {} already has this title; creating another",
                        row["id"].as_str().unwrap_or("?")
                    )?;
                }
            }
        }
    }
    let (method, path, body) = action.request()?;
    let url = format!("{route}/{path}");
    let mut request = client.request(method, url);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = remote::send(request.bearer_auth(token))
        .await
        .context("send the Project Task request")?;
    let status = response.status();
    if status == StatusCode::NO_CONTENT {
        return Ok(Value::Null);
    }
    let body = response
        .text()
        .await
        .context("read the Project Task response")?;
    if !status.is_success() {
        bail!("{}", remote::server_error(status, &body));
    }
    serde_json::from_str(&body).context("parse the Project Task response")
}

#[derive(serde::Deserialize)]
struct TaskRows {
    tasks: Vec<serde_json::Map<String, Value>>,
}

#[derive(serde::Deserialize)]
struct ProjectInventory {
    scope: String,
    projects: Vec<deadline_brief::Project>,
}

#[derive(Default)]
pub(super) struct HostTasks {
    pub rows: Vec<Value>,
    expected: usize,
    failures: Vec<Value>,
}

impl HostTasks {
    pub(super) fn coverage(&self) -> Value {
        json!({"expected": self.expected, "read": self.expected - self.failures.len(),
            "failed": self.failures.len(), "failed_projects": self.failures,
            "complete": self.failures.is_empty()})
    }
}

pub(super) async fn read_host(base: &str, token: &str, project: Option<&str>) -> Result<HostTasks> {
    let client = remote::authenticated_client_builder(base)?.build()?;
    // This lightweight view uses the same open, Firm-side participation set
    // as the dated Deadline agenda. The Task door rechecks participation.
    let ProjectInventory {
        scope,
        mut projects,
    } = deadline_brief::list(
        &client,
        format!(
            "{base}{}?scope=participating",
            deadline_brief::INVENTORY_PATH
        ),
        token,
    )
    .await
    .context("read the participating Project inventory")?;
    anyhow::ensure!(
        scope == "participating",
        "the site did not confirm participation-wide Task coverage"
    );
    projects.retain(|row| {
        row.status == "open"
            && project.is_none_or(|selector| row.code == selector || row.id.to_string() == selector)
    });
    let mut report = HostTasks {
        expected: projects.len(),
        ..HostTasks::default()
    };
    for batch in projects.chunks(deadline_brief::READ_CONCURRENCY) {
        let mut reads = tokio::task::JoinSet::new();
        for project in batch {
            let client = client.clone();
            let token = token.to_owned();
            let url = format!("{base}/app/api/projects/{}/tasks", project.id);
            let code = project.code.clone();
            reads.spawn(async move {
                let result = deadline_brief::list::<TaskRows>(&client, url, &token).await;
                (code, result)
            });
        }
        while let Some(result) = reads.join_next().await {
            let (code, result) = result.context("join Project Task read")?;
            match result {
                Ok(rows) => report.rows.extend(rows.tasks.into_iter().map(|mut row| {
                    row.insert("project_code".into(), json!(code));
                    row.insert("host".into(), json!(base));
                    Value::Object(row)
                })),
                Err(error) => report
                    .failures
                    .push(json!({"host": base, "project_code": code, "error": error.to_string()})),
            }
        }
    }
    report.rows.sort_by_cached_key(|row| {
        (
            due_date(row).is_none(),
            due_date(row),
            row["project_code"].to_string(),
            row["id"].to_string(),
        )
    });
    report
        .failures
        .sort_by_cached_key(|row| row["project_code"].to_string());
    Ok(report)
}

async fn list(
    host: Option<&str>,
    project: Option<&str>,
    options: TaskList,
) -> Result<(Value, bool)> {
    let zone = deadline_brief::local_zone(options.timezone.as_deref())?;
    let as_of = Utc::now();
    let today = as_of.with_timezone(&zone).date_naive();
    if project.is_some() && !options.all_hosts {
        let mut report = execute(host, project, TaskCmd::List(TaskList::default())).await?;
        report["tasks"]
            .as_array_mut()
            .context("the Project response has no Task array")?
            .retain(|row| options.includes(row, today));
        return Ok((report, true));
    }

    let local = manifest::read(Path::new("."));
    let mut report = HostTasks::default();
    let mut failed_hosts = Vec::new();
    if options.all_hosts {
        for host in super::deadline::stored_hosts()? {
            let result = async {
                let (base, token) = remote::resolve(Some(&host))?;
                read_host(&base, &token, project).await
            }
            .await;
            match result {
                Ok(batch) => {
                    report.expected += batch.expected;
                    report.rows.extend(batch.rows);
                    report.failures.extend(batch.failures);
                }
                Err(error) => {
                    failed_hosts.push(json!({"host": host, "error": format!("{error:#}")}));
                }
            }
        }
    } else {
        let (base, token) =
            remote::resolve(host.or_else(|| local.as_ref().and_then(|row| row.host.as_deref())))?;
        report = read_host(&base, &token, None).await?;
    }
    let mut coverage = report.coverage();
    let complete = report.failures.is_empty() && failed_hosts.is_empty();
    coverage["complete"] = json!(complete);
    coverage["failed_hosts"] = json!(failed_hosts);
    report.rows.retain(|row| options.includes(row, today));
    Ok((
        json!({"as_of": as_of, "timezone": zone.name(), "coverage": coverage,
        "complete": complete, "tasks": report.rows}),
        complete,
    ))
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::json;

    #[derive(Parser)]
    struct Harness {
        #[command(subcommand)]
        task: super::TaskCmd,
    }

    fn parse(args: &[&str]) -> Result<super::TaskCmd, clap::Error> {
        Harness::try_parse_from(std::iter::once("task").chain(args.iter().copied()))
            .map(|harness| harness.task)
    }

    #[test]
    fn complete_sends_a_resolution_only_when_one_is_given() {
        let id = uuid::Uuid::nil().to_string();
        let (_, path, body) = parse(&["complete", &id]).unwrap().request().unwrap();
        assert_eq!(path, format!("tasks/{id}/transition"));
        assert_eq!(body, Some(json!({"state": "done"})));
        let document = uuid::Uuid::max();
        let (_, _, body) = parse(&[
            "complete",
            &id,
            "--outcome",
            "completed",
            "--explanation",
            "Filed and stamped.",
            "--evidence",
            &format!("document:{document}"),
        ])
        .unwrap()
        .request()
        .unwrap();
        assert_eq!(
            body.unwrap()["resolution"],
            json!({"outcome": "completed", "explanation": "Filed and stamped.",
                "evidence": [{"kind": "document", "id": document}]})
        );
        assert!(parse(&["complete", &id, "--outcome", "completed"])
            .unwrap()
            .request()
            .is_err());
        assert!(parse(&["complete", &id, "--outcome", "finished"]).is_err());
        assert!(parse(&[
            "complete",
            &id,
            "--outcome",
            "completed",
            "--evidence",
            "folder:x"
        ])
        .is_err());
        assert!(parse(&[
            "complete",
            &id,
            "--outcome",
            "completed",
            "--evidence",
            "document"
        ])
        .is_err());
        assert!(parse(&[
            "complete",
            &id,
            "--outcome",
            "completed",
            "--evidence",
            "document:x"
        ])
        .is_err());
        let (_, path, body) = parse(&[
            "block",
            &id,
            "--note",
            "Awaiting signature",
            "--next-action",
            "Send the packet",
        ])
        .unwrap()
        .request()
        .unwrap();
        assert_eq!(path, format!("tasks/{id}/blocker"));
        assert_eq!(
            body,
            Some(
                json!({"blocker": {"note": "Awaiting signature", "next_action": "Send the packet"}})
            )
        );
        let (_, _, body) = parse(&["block", &id, "--clear"])
            .unwrap()
            .request()
            .unwrap();
        assert_eq!(body, Some(json!({"blocker": null})));
        assert!(parse(&["resolve", &id]).unwrap().request().is_err());
    }

    #[test]
    fn each_verb_sends_its_method_path_and_body() {
        use reqwest::Method;
        let id = uuid::Uuid::nil().to_string();
        let person = uuid::Uuid::max();
        let request = |args: &[&str]| parse(args).unwrap().request().unwrap();
        let notation = uuid::Uuid::max();
        assert_eq!(
            request(&[
                "resolve",
                &id,
                "--outcome",
                "superseded",
                "--explanation",
                "Replaced by the amended motion.",
                "--evidence",
                &format!("notation:{notation}"),
            ]),
            (
                Method::POST,
                format!("tasks/{id}/resolution"),
                Some(
                    json!({"outcome": "superseded", "explanation": "Replaced by the amended motion.",
                    "evidence": [{"kind": "notation", "id": notation}]})
                )
            )
        );
        assert_eq!(
            request(&["block", &id, "--note", "Court closed"]).2,
            Some(json!({"blocker": {"note": "Court closed", "next_action": null}}))
        );
        assert!(parse(&["block", &id, "--next-action", "Call"]).is_err());
        assert!(parse(&["block", &id]).is_err());
        assert_eq!(
            request(&["start", &id]),
            (
                Method::POST,
                format!("tasks/{id}/transition"),
                Some(json!({"state": "in_progress"}))
            )
        );
        assert_eq!(
            request(&["assign", &id, "--assignee", &person.to_string()]).2,
            Some(json!({"assignee_id": person}))
        );
        assert_eq!(
            request(&["assign", &id, "--clear"]).2,
            Some(json!({"assignee_id": null}))
        );
        assert_eq!(
            request(&[
                "update",
                &id,
                "--title",
                "Serve",
                "--clear-body",
                "--due-on",
                "2027-01-04"
            ]),
            (
                Method::PATCH,
                format!("tasks/{id}"),
                Some(json!({"title": "Serve", "body": "", "due_on": "2027-01-04"}))
            )
        );
        assert!(parse(&["update", &id]).is_err());
        assert_eq!(
            request(&["create", "--title", "Serve", "--due-on", "2027-01-04"]),
            (
                Method::POST,
                "tasks".to_string(),
                Some(
                    json!({"title": "Serve", "due_on": "2027-01-04", "body": null, "assignee_id": null})
                )
            )
        );
        assert_eq!(
            request(&["show", &id]),
            (Method::GET, format!("tasks/{id}"), None)
        );
        assert_eq!(
            request(&["delete", &id]),
            (Method::DELETE, format!("tasks/{id}"), None)
        );
    }

    /// `--all-hosts` reads every stored session; a host whose inventory
    /// cannot be read is named in the coverage and the list is incomplete.
    #[tokio::test]
    async fn all_hosts_reports_a_host_it_could_not_read_as_incomplete() {
        let (server, _login) = crate::projects::test_login::site(json!([])).await;
        let options = super::TaskList {
            all_hosts: true,
            timezone: Some("UTC".into()),
            ..super::TaskList::default()
        };
        let (report, complete) = super::list(None, None, options).await.unwrap();
        assert!(!complete);
        assert_eq!(report["complete"], false);
        let failed = report["coverage"]["failed_hosts"].as_array().unwrap();
        assert_eq!(failed.len(), 1, "{report}");
        assert!(failed[0]["host"]
            .as_str()
            .unwrap()
            .contains(&server.address().port().to_string()));
        assert_eq!(report["tasks"], json!([]));
    }

    /// `--all-hosts` gathers each stored session's open Projects into one
    /// list, each row naming its Project and host.
    #[tokio::test]
    async fn all_hosts_gathers_the_tasks_of_every_open_project() {
        use crate::projects::test_login::{answer, site};
        let (server, _login) = site(json!([])).await;
        let (open, closed) = (uuid::Uuid::max(), uuid::Uuid::nil());
        let inventory = json!({"scope": "participating", "projects": [
            {"id": open, "code": "sample-matter", "name": "Sample", "status": "open"},
            {"id": closed, "code": "old-matter", "name": "Old", "status": "closed"},
        ]});
        let route = crate::projects::deadline_brief::INVENTORY_PATH;
        answer(&server, "GET", route, 200, inventory).await;
        let tasks = json!({"tasks": [{"id": "t-1", "title": "Serve", "state": "todo"}]});
        let route = format!("/app/api/projects/{open}/tasks");
        answer(&server, "GET", &route, 200, tasks).await;
        let options = super::TaskList {
            all_hosts: true,
            timezone: Some("UTC".into()),
            ..super::TaskList::default()
        };
        let (report, complete) = super::list(None, None, options).await.unwrap();
        assert!(complete, "{report}");
        assert_eq!(report["coverage"]["expected"], 1);
        assert_eq!(report["tasks"][0]["project_code"], "sample-matter");
        assert_eq!(report["tasks"][0]["host"], server.uri());
    }

    #[test]
    fn an_assignee_that_is_not_a_person_id_is_refused_until_it_is_resolved() {
        let id = uuid::Uuid::nil().to_string();
        let error = parse(&["assign", &id, "--assignee", "me"])
            .unwrap()
            .request()
            .unwrap_err();
        assert_eq!(error.to_string(), "`me` is not resolved to a Person");
        let error = parse(&["assign", &id, "--assignee", "pat@example.test"])
            .unwrap()
            .request()
            .unwrap_err();
        assert!(error.to_string().starts_with("`pat@example.test` is not"));
        let person = super::Assignee::Person(uuid::Uuid::max());
        assert_eq!(person.to_string(), uuid::Uuid::max().to_string());
        assert!(parse(&["assign", &id, "--assignee", "nobody"]).is_err());
    }

    #[tokio::test]
    async fn create_warns_of_an_open_task_with_the_same_title_and_still_posts() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let route = format!("{}/app/api/projects/{}", server.uri(), uuid::Uuid::nil());
        let open = uuid::Uuid::max();
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/projects/{}/tasks",
                uuid::Uuid::nil()
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"tasks": [
                {"id": open, "title": "  serve the SUMMONS ", "state": "todo"},
                {"id": uuid::Uuid::nil(), "title": "Serve the summons", "state": "done"},
            ]})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{}/tasks",
                uuid::Uuid::nil()
            )))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"id": "new"})))
            .expect(2)
            .mount(&server)
            .await;
        let client = reqwest::Client::new();
        let create =
            |title: &str| parse(&["create", "--title", title, "--due-on", "2027-01-04"]).unwrap();
        let mut warnings = Vec::new();
        let created = super::send(
            &client,
            &route,
            "token",
            create("Serve the summons"),
            &mut warnings,
        )
        .await
        .unwrap();
        assert_eq!(created, json!({"id": "new"}));
        // A warning that cannot be written stops the create.
        let mut closed: &mut [u8] = &mut [];
        let twice = create("Serve the summons");
        let stopped = super::send(&client, &route, "token", twice, &mut closed).await;
        assert!(stopped.is_err());
        let warning = String::from_utf8(warnings).unwrap();
        assert!(warning.contains(&open.to_string()), "{warning}");
        let mut warnings = Vec::new();
        super::send(
            &client,
            &route,
            "token",
            create("File the answer"),
            &mut warnings,
        )
        .await
        .unwrap();
        assert!(warnings.is_empty());
    }

    #[test]
    fn filing_flags_set_and_clear_the_filing_record() {
        let create = parse(&[
            "create",
            "--title",
            "File the motion",
            "--due-on",
            "2026-12-31",
            "--efiling-system",
            "efilenv",
            "--filing-code",
            "MOT",
            "--court-skill",
            "clark-county-nv-efiling",
        ])
        .unwrap();
        let (_, _, body) = create.request().unwrap();
        assert_eq!(
            body.unwrap()["filing"],
            json!({"efiling_system": "efilenv", "filing_code": "MOT", "court_skill": "clark-county-nv-efiling"})
        );
        let id = uuid::Uuid::nil().to_string();
        let (_, _, body) = parse(&["update", &id, "--clear-filing"])
            .unwrap()
            .request()
            .unwrap();
        assert_eq!(body, Some(json!({"filing": null})));
        assert!(parse(&["update", &id, "--efiling-system", "pacer"]).is_err());
        assert!(parse(&["update", &id, "--filing-code", "MOT"]).is_err());
        assert!(parse(&[
            "update",
            &id,
            "--clear-filing",
            "--efiling-system",
            "efilenv"
        ])
        .is_err());
        let bad_skill = parse(&[
            "update",
            &id,
            "--efiling-system",
            "efilenv",
            "--court-skill",
            "Clark",
        ]);
        assert!(bad_skill.unwrap().request().is_err());
    }

    /// One Project's Tasks, or every participating Project's on the named host,
    /// come back filtered; each Project the site refused is named in order.
    #[tokio::test]
    async fn one_host_lists_a_projects_tasks_and_names_each_refused_project() {
        use crate::projects::test_login::{answer, site};
        let ids = [uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)];
        let (server, _login) = site(json!([{"id": ids[0], "code": "sample-matter"}])).await;
        let host = server.uri();
        let options = || super::TaskList {
            timezone: Some("UTC".into()),
            ..super::TaskList::default()
        };
        let route = format!("/app/api/projects/{}/tasks", ids[0]);
        let rows = json!({"tasks": [{"id": "t-1", "title": "Serve", "state": "todo"}]});
        answer(&server, "GET", &route, 200, rows).await;
        let (report, complete) = super::list(Some(&host), Some("sample-matter"), options())
            .await
            .unwrap();
        assert!(complete);
        assert_eq!(report["tasks"].as_array().unwrap().len(), 1);

        let projects: Vec<_> = [("zeta", ids[1]), ("alpha", uuid::Uuid::from_u128(3))]
            .iter()
            .map(|(code, id)| json!({"id": id, "code": code, "name": code, "status": "open"}))
            .collect();
        let inventory = json!({"scope": "participating", "projects": projects});
        let route = crate::projects::deadline_brief::INVENTORY_PATH;
        answer(&server, "GET", route, 200, inventory).await;
        let (report, complete) = super::list(Some(&host), None, options()).await.unwrap();
        assert!(!complete);
        let failed = report["coverage"]["failed_projects"].as_array().unwrap();
        let codes: Vec<_> = failed.iter().map(|row| &row["project_code"]).collect();
        assert_eq!(codes, ["alpha", "zeta"]);
        let one = super::read_host(&host, "test-token", Some("zeta"))
            .await
            .unwrap();
        assert_eq!(one.coverage()["expected"], 1);
    }

    /// With no `--host`, the checkout's manifest names the deployment to list.
    #[tokio::test]
    async fn the_task_list_reads_the_checkouts_host() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_task_list_reads_the_checkouts_host"
        )) {
            return;
        }
        let (server, _login) = crate::projects::test_login::site(json!([])).await;
        let dir = tempfile::tempdir().unwrap();
        let manifest = format!(
            "project:\n  host: {}\n  name: sample-matter\n",
            server.uri()
        );
        std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let options = super::TaskList::default();
        let error = super::list(None, None, options).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("participating Project inventory"),
            "{error:#}"
        );
    }

    /// A refused write carries the site's message; an empty reply is null.
    #[tokio::test]
    async fn a_refused_task_write_carries_the_sites_message() {
        use crate::projects::test_login::answer;
        let server = wiremock::MockServer::start().await;
        let client = reqwest::Client::new();
        let id = uuid::Uuid::nil();
        let refused = json!({"error": "refused", "message": "the Task is closed"});
        answer(
            &server,
            "PATCH",
            &format!("/tasks/{id}"),
            409,
            refused.clone(),
        )
        .await;
        answer(&server, "GET", "/people", 403, refused).await;
        let id = id.to_string();
        let mut warnings = Vec::new();
        let update = parse(&["update", &id, "--title", "Serve"]).unwrap();
        let error = super::send(&client, &server.uri(), "t", update, &mut warnings)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("409"), "{error:#}");
        let error = super::read(client.get(format!("{}/people", server.uri())), "t")
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("the Task is closed"),
            "{error:#}"
        );
        wiremock::Mock::given(wiremock::matchers::method("DELETE"))
            .respond_with(wiremock::ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let delete = parse(&["delete", &id]).unwrap();
        let removed = super::send(&client, &server.uri(), "t", delete, &mut warnings).await;
        assert_eq!(removed.unwrap(), serde_json::Value::Null);
    }
}
