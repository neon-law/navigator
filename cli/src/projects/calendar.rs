//! Read personal and Project Calendars through the Navigator site API.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, FixedOffset, TimeDelta, Utc};
use clap::{Args, Subcommand};
use serde_json::{json, Value};

use crate::remote;

type Instant = DateTime<FixedOffset>;

const DEFAULT_AGENDA_HORIZON: i64 = 120;

mod dated;
mod invitation;

#[derive(Args)]
pub struct PersonalCalendarArgs {
    /// Navigator host.
    #[arg(long, global = true)]
    host: Option<String>,
    /// Combine calendar events and Deadlines for this local date (YYYY-MM-DD or today).
    #[arg(long, conflicts_with_all = ["start", "end"])]
    date: Option<String>,
    /// IANA time zone for the dated agenda.
    #[arg(long, requires = "date")]
    timezone: Option<String>,
    /// Upcoming trial and deposition horizon. Defaults to 120d.
    #[arg(long, requires = "date", value_parser = super::deadline_brief::horizon_days)]
    horizon: Option<i64>,
    /// Print the dated agenda as JSON.
    #[arg(long, requires = "date")]
    json: bool,
    #[command(flatten)]
    agenda: Agenda,
    #[command(subcommand)]
    action: Option<PersonalAction>,
}

#[derive(Args)]
pub struct DatedAgendaArgs {
    /// Navigator host.
    #[arg(long)]
    host: Option<String>,
    /// Local date (YYYY-MM-DD or today).
    #[arg(long, default_value = "today")]
    date: String,
    /// IANA time zone for the dated agenda.
    #[arg(long)]
    timezone: Option<String>,
    /// Upcoming trial and deposition horizon. Defaults to 120d.
    #[arg(long, value_parser = super::deadline_brief::horizon_days)]
    horizon: Option<i64>,
    /// Print the agenda as JSON.
    #[arg(long)]
    json: bool,
}

impl DatedAgendaArgs {
    pub async fn run(self) -> ExitCode {
        dated::run(
            self.host.as_deref(),
            &self.date,
            self.timezone.as_deref(),
            self.horizon.unwrap_or(DEFAULT_AGENDA_HORIZON),
            self.json,
        )
        .await
    }
}

#[derive(Args)]
pub struct ProjectCalendarArgs {
    /// Navigator host (defaults to the checkout's host).
    #[arg(long, global = true)]
    host: Option<String>,
    /// Project code (defaults to the current checkout).
    #[arg(long, global = true)]
    project: Option<String>,
    #[command(flatten)]
    agenda: Agenda,
    #[command(subcommand)]
    action: Option<ProjectAction>,
}

#[derive(Args)]
struct Agenda {
    /// Agenda start in RFC 3339 (defaults to now).
    #[arg(long)]
    start: Option<Instant>,
    /// Agenda end in RFC 3339 (defaults to 24 hours after start).
    #[arg(long)]
    end: Option<Instant>,
}

impl Agenda {
    fn window(self) -> Result<(Instant, Instant)> {
        let start = self.start.unwrap_or_else(|| Utc::now().fixed_offset());
        let end = match self.end {
            Some(end) => end,
            None => start
                .checked_add_signed(TimeDelta::days(1))
                .context("agenda start is too late to default the end")?,
        };
        Ok((start, end))
    }
}

#[derive(Args)]
struct Availability {
    /// Start of the window in RFC 3339 format.
    #[arg(long)]
    start: Instant,
    /// End of the window in RFC 3339 format.
    #[arg(long)]
    end: Instant,
    /// Limit the read to these attorney addresses.
    #[arg(long = "attorney")]
    attorneys: Vec<String>,
}

#[derive(Subcommand)]
enum PersonalAction {
    /// Search personal events and open Deadlines in a time window. Include the shared calendar for --project.
    Search {
        #[arg(long)]
        start: Instant,
        #[arg(long)]
        end: Instant,
        #[arg(long)]
        project: Option<String>,
    },
    /// List personal events, or shared events for one Project.
    Events {
        #[command(flatten)]
        agenda: Agenda,
        /// Read this Project's shared calendar.
        #[arg(long)]
        project: Option<String>,
    },
    /// List the signed-in attorney's busy blocks.
    Freebusy {
        #[command(flatten)]
        window: Availability,
        #[arg(long, hide = true)]
        project: Option<String>,
    },
    /// Check whether the signed-in attorney is available.
    Check {
        #[command(flatten)]
        window: Availability,
        #[arg(long, hide = true)]
        project: Option<String>,
    },
    /// Report whether the signed-in attorney's calendars can be read.
    Access {
        #[arg(long, hide = true)]
        project: Option<String>,
    },
    /// Report Project Calendar access for one participant in one Firm.
    ParticipantAccess {
        #[arg(long)]
        firm: uuid::Uuid,
        #[arg(long)]
        person: uuid::Uuid,
        /// Limit the report to one Project code.
        #[arg(long)]
        project: Option<String>,
        /// Quietly grant and verify reader access on the named Project.
        #[arg(long, requires = "project")]
        apply: bool,
    },
    /// Record one of your calendars.
    Register {
        /// Calendar ID. Defaults to the signed-in address.
        #[arg(long)]
        calendar: Option<String>,
        /// Record an extra free/busy calendar.
        #[arg(long, conflicts_with = "booking")]
        freebusy: bool,
        /// Register a private secondary Google Calendar for guest-free booking holds.
        #[arg(long, requires = "calendar")]
        booking: bool,
    },
}

#[derive(Subcommand)]
enum ProjectAction {
    /// List events on the Project Calendar.
    #[command(hide = true)]
    Events(Agenda),
    /// List busy blocks for the Project and its attorneys.
    Freebusy(Availability),
    /// Check availability for the Project and its attorneys.
    Check(Availability),
    /// Check access to the Project and its attorney calendars.
    Access,
    /// Read the Project invitation policy or set its default.
    Invitations {
        #[arg(value_parser = ["show", "shared", "invite"], default_value = "show")]
        mode: String,
    },
    /// Override one event's participant guests. Omit participants to save an empty list.
    Guests {
        event: String,
        #[arg(long, conflicts_with = "participants")]
        inherit: bool,
        /// Eligible Person ID from the invitations command. Repeat for multiple guests.
        #[arg(long = "participant")]
        participants: Vec<uuid::Uuid>,
    },
    /// Compare local invitation files with your signed-in agenda.
    ReconcileInvitation {
        /// Match each invitation to an accessible open Project on the selected host.
        #[arg(long)]
        match_project: bool,
        /// Local .ics or Gmail MCP-exported .eml files.
        #[arg(required = true)]
        files: Vec<std::path::PathBuf>,
    },
    /// Preview or save a private work block associated with one Deadline.
    WorkBlock(WorkBlock),
    /// Provision only this Project's shared Calendar.
    Ensure {
        /// Inspect the planned outcome without applying changes.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Args)]
struct WorkBlock {
    /// Deadline to prepare for.
    deadline: uuid::Uuid,
    /// Start of the work block in RFC 3339.
    #[arg(long)]
    start: Instant,
    /// IANA time zone for the block's local times.
    #[arg(long)]
    timezone: chrono_tz::Tz,
    /// Duration in minutes.
    #[arg(long)]
    minutes: i64,
    /// Show the block and any existing event without writing to Calendar.
    #[arg(long)]
    dry_run: bool,
    /// Also save a private iCalendar copy.
    #[arg(long)]
    ics: Option<PathBuf>,
}

impl WorkBlock {
    async fn run(self, host: Option<&str>, code: &str) -> ExitCode {
        let result = async {
            let (base, token) = remote::resolve(host)?;
            let project = super::surfaces::resolve_project_id(&base, &token, code).await?;
            let report = post(
                &base,
                &token,
                &format!(
                    "/app/api/projects/{project}/deadlines/{}/work-block",
                    self.deadline
                ),
                json!({
                    "start": self.start,
                    "timezone": self.timezone.name(),
                    "minutes": self.minutes,
                    "dry_run": self.dry_run,
                }),
            )
            .await?;
            Ok((base, report))
        }
        .await;
        let command = "navigator project calendar work-block";
        let (base, report) = match result {
            Ok(readback) => readback,
            Err(error) => return finish(command, Err(error), true),
        };
        if let Some(path) = &self.ics {
            let export = super::ics::work_block(&base, self.deadline, &report)
                .context("render the work block from its readback")
                .and_then(|calendar| {
                    std::fs::write(path, calendar).context("save the work block's iCalendar copy")
                });
            if let Err(error) = export {
                println!("{report}");
                return finish(command, Err(error), true);
            }
        }
        finish(command, Ok(report), true)
    }
}

impl PersonalCalendarArgs {
    pub async fn run(self) -> ExitCode {
        let host = self.host.as_deref();
        if let Some(date) = self.date.as_deref() {
            if self.action.is_some() {
                eprintln!("navigator calendar: use --date without a subcommand");
                return ExitCode::FAILURE;
            }
            return dated::run(
                host,
                date,
                self.timezone.as_deref(),
                self.horizon.unwrap_or(DEFAULT_AGENDA_HORIZON),
                self.json,
            )
            .await;
        }
        match self.action {
            Some(PersonalAction::Search {
                start,
                end,
                project,
            }) => search(host, project.as_deref(), start, end).await,
            None => events(host, None, self.agenda, false).await,
            Some(PersonalAction::Events { agenda, project }) => {
                events(host, project.as_deref(), agenda, true).await
            }
            Some(PersonalAction::Freebusy { window, project }) => {
                availability(host, project.as_deref(), window, false).await
            }
            Some(PersonalAction::Check { window, project }) => {
                availability(host, project.as_deref(), window, true).await
            }
            Some(PersonalAction::Access { project }) => access(host, project.as_deref()).await,
            Some(PersonalAction::ParticipantAccess {
                firm,
                person,
                project,
                apply,
            }) => {
                let result = async {
                    let (base, token) = remote::resolve(host)?;
                    post(
                        &base,
                        &token,
                        "/app/api/calendars/participant-access",
                        json!({"firm_id": firm, "person_id": person, "project_code": project, "apply": apply}),
                    )
                    .await
                }
                .await;
                finish("navigator calendar participant-access", result, apply)
            }
            Some(PersonalAction::Register {
                calendar,
                freebusy,
                booking,
            }) => {
                let kind = if booking {
                    "booking"
                } else if freebusy {
                    "freebusy"
                } else {
                    "primary"
                };
                register(host, calendar.as_deref(), kind).await
            }
        }
    }
}

impl ProjectCalendarArgs {
    pub async fn run(self) -> ExitCode {
        if let Some(ProjectAction::ReconcileInvitation {
            match_project: true,
            files,
        }) = self.action
        {
            let (Some(host), None) = (self.host.as_deref(), self.project.as_deref()) else {
                return finish(
                    "navigator project calendar reconcile-invitation",
                    Err(anyhow::anyhow!(
                        "--match-project requires --host and cannot be used with --project"
                    )),
                    false,
                );
            };
            return invitation::run(Some(host), None, files).await;
        }
        let target = super::project_target(self.host.as_deref(), self.project.as_deref());
        let (host, target_code) = match target {
            Ok(target) => target,
            Err(error) => return finish("navigator project calendar", Err(error), false),
        };
        let host = host.as_deref();
        let project = Some(target_code.as_str());
        match self.action.unwrap_or(ProjectAction::Events(self.agenda)) {
            ProjectAction::Events(agenda) => events(host, project, agenda, false).await,
            ProjectAction::Freebusy(window) => availability(host, project, window, false).await,
            ProjectAction::Check(window) => availability(host, project, window, true).await,
            ProjectAction::Access => access(host, project).await,
            ProjectAction::Invitations { mode } => {
                guest_policy(host, &target_code, &mode, None, &[]).await
            }
            ProjectAction::Guests {
                event,
                inherit,
                participants,
            } => {
                guest_policy(
                    host,
                    &target_code,
                    if inherit { "inherit" } else { "choose" },
                    Some(&event),
                    &participants,
                )
                .await
            }
            ProjectAction::ReconcileInvitation { files, .. } => {
                invitation::run(host, project, files).await
            }
            ProjectAction::WorkBlock(block) => block.run(host, &target_code).await,
            ProjectAction::Ensure { dry_run } => {
                ensure_project_calendar(host, &target_code, dry_run).await
            }
        }
    }
}

async fn ensure_project_calendar(host: Option<&str>, code: &str, dry_run: bool) -> ExitCode {
    let result = async {
        let (base, token) = remote::resolve(host)?;
        post(
            &base,
            &token,
            "/app/api/integrations/calendar/ensure",
            json!({"project_code": code, "dry_run": dry_run}),
        )
        .await
    }
    .await;
    let failed = result.as_ref().is_ok_and(|report| {
        !matches!(
            report.pointer("/results/0/outcome").and_then(Value::as_str),
            Some("created" | "adopted" | "present" | "read_only")
        )
    });
    let exit = finish("navigator project calendar ensure", result, false);
    if failed {
        ExitCode::FAILURE
    } else {
        exit
    }
}

async fn search(
    host: Option<&str>,
    project: Option<&str>,
    start: Instant,
    end: Instant,
) -> ExitCode {
    finish(
        "navigator calendar search",
        search_window(host, project, start, end).await,
        true,
    )
}

async fn search_window(
    host: Option<&str>,
    project: Option<&str>,
    start: Instant,
    end: Instant,
) -> Result<Value> {
    ensure!(
        start < end && end - start <= TimeDelta::days(31),
        "provide a positive window of at most 31 days"
    );
    let (base, token) = remote::resolve(host)?;
    let personal = read_events(&base, &token, None, start, end, false);
    let shared = async {
        match project {
            Some(code) => Some(read_events(&base, &token, Some(code), start, end, false).await),
            None => None,
        }
    };
    let deadlines = super::deadline_brief::window_rows(&base, &token, project, start, end);
    let (personal, shared, deadlines) = tokio::join!(personal, shared, deadlines);
    let source =
        |result: Result<Value>| result.unwrap_or_else(|error| json!({"error": error.to_string()}));
    let personal = source(personal);
    let shared = shared.map(source);
    let deadlines = source(deadlines);
    let complete =
        personal.is_array() && shared.as_ref().is_none_or(Value::is_array) && deadlines.is_array();
    Ok(json!({
        "start": start, "end": end, "complete": complete,
        "personal": personal, "project": shared, "deadlines": deadlines
    }))
}

async fn events(
    host: Option<&str>,
    project: Option<&str>,
    agenda: Agenda,
    compatibility: bool,
) -> ExitCode {
    let result: Result<Value> = async {
        let (start, end) = agenda.window()?;
        let (base, token) = remote::resolve(host)?;
        read_events(&base, &token, project, start, end, compatibility).await
    }
    .await;
    finish("navigator calendar events", result, true)
}

async fn read_events(
    base: &str,
    token: &str,
    project: Option<&str>,
    start: Instant,
    end: Instant,
    compatibility: bool,
) -> Result<Value> {
    let mut body = json!({"start": start, "end": end});
    if let Some(code) = project {
        body["project_code"] = json!(code);
    }
    let response = match post(base, token, "/app/api/calendars/events", body.clone()).await {
        Err(error)
            if compatibility
                && project.is_some()
                && error
                    .downcast_ref::<reqwest::Error>()
                    .and_then(reqwest::Error::status)
                    .is_some_and(|status| matches!(status.as_u16(), 403 | 404)) =>
        {
            // Older staging deployments expose only the synthetic administrator inspection door.
            post(base, token, "/app/api/integrations/calendar/events", body).await?
        }
        result => result?,
    };
    ensure!(
        response.is_array()
            || response["unreadable"]
                .as_array()
                .is_some_and(|rows| !rows.is_empty()),
        "calendar response omitted events and access status"
    );
    Ok(response)
}

async fn availability(
    host: Option<&str>,
    project: Option<&str>,
    window: Availability,
    check: bool,
) -> ExitCode {
    let verb = if check { "check" } else { "freebusy" };
    let result: Result<Value> = async {
        let (base, token) = remote::resolve(host)?;
        let mut body = json!({
            "project_code": project,
            "start": window.start,
            "end": window.end,
            "attorneys": window.attorneys,
        });
        if project.is_none() && window.attorneys.is_empty() {
            body["personal"] = json!(true);
        }
        let report = post(&base, &token, &format!("/app/api/calendars/{verb}"), body).await?;
        ensure!(
            if check {
                report["clear"].is_boolean()
            } else {
                report["busy"].is_array() && report["unreadable"].is_array()
            },
            "calendar response omitted availability status"
        );
        Ok(report)
    }
    .await;
    finish(&format!("navigator calendar {verb}"), result, true)
}

async fn access(host: Option<&str>, project_code: Option<&str>) -> ExitCode {
    let result: Result<Value> = async {
        let (base, token) = remote::resolve(host)?;
        let body = match project_code {
            Some(code) => json!({ "project_code": code }),
            None => json!({ "personal": true }),
        };
        post(&base, &token, "/app/api/calendars/access", body).await
    }
    .await;
    match result {
        Ok(value) => {
            let blocked = access_blocked(&value);
            println!("{value}");
            if blocked {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("navigator calendar access: {error}");
            ExitCode::FAILURE
        }
    }
}

fn access_blocked(value: &Value) -> bool {
    let attorneys = value
        .get("attorneys")
        .and_then(Value::as_array)
        .is_some_and(|rows| {
            rows.iter().any(|row| {
                row.get("missing").is_some()
                    || row
                        .get("calendars")
                        .and_then(Value::as_array)
                        .is_some_and(|calendars| {
                            calendars.iter().any(|calendar| {
                                calendar.get("readable") == Some(&Value::Bool(false))
                            })
                        })
            })
        });
    let project = value
        .pointer("/project_calendar/readable")
        .is_some_and(|readable| readable == &Value::Bool(false));
    attorneys || project
}

async fn guest_policy(
    host: Option<&str>,
    project: &str,
    mode: &str,
    event: Option<&str>,
    participants: &[uuid::Uuid],
) -> ExitCode {
    finish(
        "navigator project calendar invitations",
        post_invitations(host, project, mode, event, participants).await,
        false,
    )
}

async fn post_invitations(
    host: Option<&str>,
    project: &str,
    mode: &str,
    event: Option<&str>,
    participants: &[uuid::Uuid],
) -> Result<Value> {
    let (base, token) = remote::resolve(host)?;
    let mut fields = vec![
        ("project_code".to_string(), project),
        ("mode".to_string(), mode),
    ];
    if let Some(event) = event {
        fields.push(("event".into(), event));
    }
    fields.extend(participants.iter().map(|id| (format!("person_{id}"), "on")));
    let response = remote::authenticated_client_builder(&base)?
        .build()?
        .post(format!("{base}/app/api/calendars/invitations"))
        .bearer_auth(token)
        .form(&fields)
        .timeout(Duration::from_secs(30))
        .send()
        .await?;
    let status = response.status();
    if let Err(error) = response.error_for_status_ref() {
        let body = response.text().await.unwrap_or_default();
        return Err(error).with_context(|| {
            format!(
                "/app/api/calendars/invitations refused: {}",
                crate::firm_forgejo::refusal(status, &body)
            )
        });
    }
    Ok(response.json().await?)
}

async fn register(host: Option<&str>, calendar_id: Option<&str>, kind: &str) -> ExitCode {
    let result: Result<Value> = async {
        let (base, token) = remote::resolve(host)?;
        post(
            &base,
            &token,
            "/app/api/calendars/register",
            json!({
                "calendar_id": calendar_id,
                "kind": kind,
            }),
        )
        .await
    }
    .await;
    finish("navigator calendar register", result, false)
}

pub(super) async fn post(base: &str, token: &str, path: &str, body: Value) -> Result<Value> {
    let response = remote::authenticated_client_builder(base)?
        .build()?
        .post(format!("{base}{path}"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("request {path}"))?;
    let status = response.status();
    if let Err(error) = response.error_for_status_ref() {
        let body = response.text().await.unwrap_or_default();
        return Err(error).with_context(|| {
            format!(
                "{path} refused: {}",
                crate::firm_forgejo::refusal(status, &body)
            )
        });
    }
    response.json().await.context("read calendar response")
}

fn finish(command: &str, result: Result<Value>, fail_on_gap: bool) -> ExitCode {
    match result {
        Ok(value) => {
            let blocked = fail_on_gap
                && (value.get("complete") == Some(&Value::Bool(false))
                    || value.get("clear") == Some(&Value::Bool(false))
                    || value
                        .get("unreadable")
                        .and_then(Value::as_array)
                        .is_some_and(|rows| !rows.is_empty()));
            println!("{value}");
            if blocked {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("{command}: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use wiremock::matchers::{body_partial_json, body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[derive(Parser)]
    struct Personal {
        #[command(flatten)]
        args: PersonalCalendarArgs,
    }

    #[derive(Parser)]
    struct Project {
        #[command(flatten)]
        args: ProjectCalendarArgs,
    }

    async fn personal(args: &[&str]) -> ExitCode {
        let args = std::iter::once("calendar").chain(args.iter().copied());
        Personal::try_parse_from(args).unwrap().args.run().await
    }

    async fn project(server: &MockServer, args: &[&str]) -> ExitCode {
        let uri = server.uri();
        let args = ["calendar", "--host", &uri, "--project", "matter"]
            .into_iter()
            .chain(args.iter().copied());
        Project::try_parse_from(args).unwrap().args.run().await
    }

    async fn reply(server: &MockServer, route: &str, status: u16, body: Value) {
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn work_block_requests_only_the_selected_deadline_and_can_export_a_private_ics() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let project_id = uuid::Uuid::from_u128(1);
        let deadline_id = uuid::Uuid::from_u128(2).to_string();
        let route = format!("/app/api/projects/{project_id}/deadlines/{deadline_id}/work-block");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": project_id, "code": "matter"}
            ])))
            .expect(4)
            .mount(&server)
            .await;
        for dry_run in [true, false] {
            Mock::given(method("POST"))
                .and(path(&route))
                .and(body_partial_json(json!({
                    "start": "2031-03-09T00:30:00-08:00", "timezone": "America/Los_Angeles",
                    "minutes": 120, "dry_run": dry_run,
                })))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "deadline_id": deadline_id,
                    "start": "2031-03-09T00:30:00-08:00",
                    "end": "2031-03-09T03:30:00-07:00",
                    "summary": "matter: Focus — Synthetic filing",
                    "event_id": if dry_run { None } else { Some("synthetic") },
                    "event_url": if dry_run { None } else { Some("https://example.test/synthetic") },
                })))
                .expect(if dry_run { 1 } else { 2 })
                .mount(&server)
                .await;
        }
        let fixture = tempfile::tempdir().unwrap();
        let ics = fixture.path().join("focus.ics");
        let base = [
            "work-block",
            &deadline_id,
            "--start",
            "2031-03-09T00:30:00-08:00",
            "--timezone",
            "America/Los_Angeles",
            "--minutes",
            "120",
        ];
        let mut preview = base.to_vec();
        preview.push("--dry-run");
        assert_eq!(project(&server, &preview).await, ExitCode::SUCCESS);
        let mut failed_export = base.to_vec();
        failed_export.extend(["--ics", fixture.path().to_str().unwrap()]);
        assert_eq!(project(&server, &failed_export).await, ExitCode::FAILURE);
        let mut apply = base.to_vec();
        apply.extend(["--ics", ics.to_str().unwrap()]);
        assert_eq!(project(&server, &apply).await, ExitCode::SUCCESS);
        let saved = std::fs::read_to_string(ics).unwrap();
        assert!(saved.contains("DTSTART:20310309T083000Z"));
        assert!(saved.contains("DTEND:20310309T103000Z"));
        assert!(saved.contains("CLASS:PRIVATE"));
        assert!(saved.contains(&format!("UID:focus-{deadline_id}@")));

        Mock::given(method("POST"))
            .and(path(&route))
            .and(body_partial_json(json!({"minutes": 0})))
            .respond_with(ResponseTemplate::new(400).set_body_json(json!({
                "error": "work block needs a positive duration"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let mut refused = base;
        refused[7] = "0";
        let mut refused = refused.to_vec();
        let unwritten = fixture.path().join("refused.ics");
        refused.extend(["--ics", unwritten.to_str().unwrap()]);
        assert_eq!(project(&server, &refused).await, ExitCode::FAILURE);
        assert!(!unwritten.exists());
    }

    #[tokio::test]
    async fn reconcile_invitation_can_match_without_explicit_project_scope() {
        let server = MockServer::start().await;
        let uri = server.uri();
        let _login = crate::projects::test_login::signed_in(&uri).await;
        let fixture = tempfile::tempdir().unwrap();
        let invitation = fixture.path().join("synthetic.ics");
        std::fs::write(
            &invitation,
            concat!(
                "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:fixture@example.test\n",
                "SUMMARY:sample-project: Conference\nDTSTART:20300601T160000Z\n",
                "ATTENDEE:mailto:lawyer@example.test\nEND:VEVENT\nEND:VCALENDAR\n",
            ),
        )
        .unwrap();
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitation-check"))
            .and(body_partial_json(
                json!({"project_hint": "sample-project", "uid": "fixture@example.test"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"project_code": null, "comparison": {"coverage": "project_ambiguous"}}),
            ))
            .expect(1)
            .mount(&server)
            .await;
        let args = [
            "calendar",
            "--host",
            &uri,
            "reconcile-invitation",
            "--match-project",
            invitation.to_str().unwrap(),
        ];
        assert_eq!(
            Project::try_parse_from(args).unwrap().args.run().await,
            ExitCode::FAILURE
        );
        for args in [
            vec![
                "calendar",
                "reconcile-invitation",
                "--match-project",
                invitation.to_str().unwrap(),
            ],
            vec![
                "calendar",
                "--host",
                &uri,
                "--project",
                "sample-project",
                "reconcile-invitation",
                "--match-project",
                invitation.to_str().unwrap(),
            ],
        ] {
            assert_eq!(
                Project::try_parse_from(args).unwrap().args.run().await,
                ExitCode::FAILURE
            );
        }
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let body: Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert!(body.get("project_code").is_none());
    }

    #[test]
    fn access_is_blocked_by_a_missing_or_unreadable_calendar() {
        assert!(!access_blocked(
            &json!({"attorneys": [{"calendars": [{"readable": true}]}]})
        ));
        assert!(access_blocked(
            &json!({"attorneys": [{"missing": "scope"}]})
        ));
        assert!(access_blocked(
            &json!({"attorneys": [{"calendars": [{"readable": false}]}]})
        ));
        assert!(access_blocked(
            &json!({"project_calendar": {"readable": false}})
        ));
    }

    #[test]
    fn the_agenda_defaults_to_one_day_after_its_start() {
        let start = DateTime::parse_from_rfc3339("2026-12-01T09:00:00-08:00").unwrap();
        let (from, to) = Agenda {
            start: Some(start),
            end: None,
        }
        .window()
        .unwrap();
        assert_eq!((from, to - from), (start, TimeDelta::days(1)));
    }

    #[tokio::test]
    async fn register_records_the_calendar_kind_the_flags_name() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let uri = server.uri();
        for (flags, kind) in [
            (vec![], "primary"),
            (vec!["--freebusy"], "freebusy"),
            (
                vec!["--calendar", "hold@example.test", "--booking"],
                "booking",
            ),
        ] {
            Mock::given(method("POST"))
                .and(path("/app/api/calendars/register"))
                .and(body_partial_json(json!({"kind": kind})))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"kind": kind})))
                .expect(1)
                .mount(&server)
                .await;
            let args: Vec<&str> = ["--host", uri.as_str(), "register"]
                .into_iter()
                .chain(flags)
                .collect();
            assert_eq!(personal(&args).await, ExitCode::SUCCESS);
        }
        assert_eq!(
            personal(&["--host", &uri, "--date", "today", "access"]).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn personal_verbs_post_the_signed_in_attorneys_window() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let uri = server.uri();
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/freebusy"))
            .and(body_partial_json(json!({"personal": true})))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"busy": [], "unreadable": []})),
            )
            .mount(&server)
            .await;
        reply(
            &server,
            "/app/api/calendars/check",
            200,
            json!({"clear": "maybe"}),
        )
        .await;
        reply(
            &server,
            "/app/api/calendars/access",
            200,
            json!({"personal": {"readable": true}}),
        )
        .await;
        reply(
            &server,
            "/app/api/calendars/participant-access",
            200,
            json!({"projects": []}),
        )
        .await;
        let window = [
            "--start",
            "2026-12-01T09:00:00Z",
            "--end",
            "2026-12-02T09:00:00Z",
        ];
        let run = |verb: &str, extra: &[&str]| {
            let args: Vec<String> = ["--host", uri.as_str(), verb]
                .into_iter()
                .chain(extra.iter().copied())
                .map(str::to_owned)
                .collect();
            async move {
                let refs: Vec<&str> = args.iter().map(String::as_str).collect();
                personal(&refs).await
            }
        };
        assert_eq!(run("freebusy", &window).await, ExitCode::SUCCESS);
        assert_eq!(run("check", &window).await, ExitCode::FAILURE);
        assert_eq!(run("access", &[]).await, ExitCode::SUCCESS);
        let (firm, person) = (
            uuid::Uuid::new_v4().to_string(),
            uuid::Uuid::new_v4().to_string(),
        );
        assert_eq!(
            run(
                "participant-access",
                &["--firm", &firm, "--person", &person]
            )
            .await,
            ExitCode::SUCCESS
        );
        // A window longer than 31 days is refused before any read.
        let wide = [
            "--start",
            "2026-01-01T00:00:00Z",
            "--end",
            "2026-03-01T00:00:00Z",
        ];
        assert_eq!(run("search", &wide).await, ExitCode::FAILURE);
        let error = search_window(
            Some(&uri),
            None,
            "2026-01-02T00:00:00Z".parse().unwrap(),
            "2026-01-01T00:00:00Z".parse().unwrap(),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("positive window"));
    }

    #[tokio::test]
    async fn shared_events_fall_back_to_the_older_inspection_route() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let uri = server.uri();
        reply(
            &server,
            "/app/api/calendars/events",
            404,
            json!({"error": "gone"}),
        )
        .await;
        reply(
            &server,
            "/app/api/integrations/calendar/events",
            200,
            json!([{"summary": "Hearing"}]),
        )
        .await;
        let window = [
            "--start",
            "2026-12-01T09:00:00Z",
            "--end",
            "2026-12-02T09:00:00Z",
        ];
        let mut args = vec!["--host", uri.as_str(), "events", "--project", "matter"];
        args.extend(window);
        assert_eq!(personal(&args).await, ExitCode::SUCCESS);
        // Without a Project there is no older route to try.
        let mut args = vec!["--host", uri.as_str(), "events"];
        args.extend(window);
        assert_eq!(personal(&args).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn an_events_reply_without_rows_or_access_status_is_refused() {
        let server = MockServer::start().await;
        reply(
            &server,
            "/app/api/calendars/events",
            200,
            json!({"unreadable": []}),
        )
        .await;
        let start = DateTime::parse_from_rfc3339("2026-12-01T09:00:00Z").unwrap();
        let error = read_events(&server.uri(), "t", None, start, start, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("omitted events"), "{error:#}");
        let error = search_window(None, None, start, start).await.unwrap_err();
        assert!(error.to_string().contains("positive window"), "{error:#}");
    }

    #[tokio::test]
    async fn project_access_availability_and_ensure_report_their_outcome() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        reply(
            &server,
            "/app/api/calendars/access",
            200,
            json!({"project_calendar": {"readable": true}}),
        )
        .await;
        reply(
            &server,
            "/app/api/calendars/freebusy",
            200,
            json!({"busy": [], "unreadable": []}),
        )
        .await;
        reply(
            &server,
            "/app/api/calendars/check",
            200,
            json!({"clear": "yes"}),
        )
        .await;
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/calendar/ensure"))
            .and(body_partial_json(json!({"dry_run": true})))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"results": [{"outcome": "present"}]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/integrations/calendar/ensure"))
            .and(body_partial_json(json!({"dry_run": false})))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"results": [{"outcome": "conflict"}]})),
            )
            .mount(&server)
            .await;
        let window = [
            "--start",
            "2026-12-01T09:00:00Z",
            "--end",
            "2026-12-02T09:00:00Z",
        ];
        assert_eq!(project(&server, &["access"]).await, ExitCode::SUCCESS);
        let freebusy: Vec<&str> = std::iter::once("freebusy").chain(window).collect();
        assert_eq!(project(&server, &freebusy).await, ExitCode::SUCCESS);
        let check: Vec<&str> = std::iter::once("check").chain(window).collect();
        assert_eq!(project(&server, &check).await, ExitCode::FAILURE);
        assert_eq!(
            project(&server, &["ensure", "--dry-run"]).await,
            ExitCode::SUCCESS
        );
        assert_eq!(project(&server, &["ensure"]).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn invitation_policy_and_event_guests_post_the_chosen_participants() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let person = uuid::Uuid::new_v4();
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitations"))
            .and(body_string_contains("mode=shared"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"mode": "shared"})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitations"))
            .and(body_string_contains(format!("person_{person}=on")))
            .and(body_string_contains("event=evt-1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"guests": 1})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitations"))
            .and(body_string_contains("mode=inherit"))
            .respond_with(ResponseTemplate::new(403).set_body_json(json!({"error": "no"})))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            project(&server, &["invitations", "shared"]).await,
            ExitCode::SUCCESS
        );
        let id = person.to_string();
        assert_eq!(
            project(&server, &["guests", "evt-1", "--participant", &id]).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            project(&server, &["guests", "evt-1", "--inherit"]).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn invitations_and_guests_print_the_ineligible_reason() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let person = uuid::Uuid::new_v4();
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitations"))
            .and(body_string_contains("mode=show"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "eligible": {},
                "ineligible": { person.to_string(): "outside_firm_workspace" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/calendars/invitations"))
            .and(body_string_contains("mode=choose"))
            .respond_with(ResponseTemplate::new(409).set_body_json(json!({
                "error": "outside_firm_workspace",
                "person_id": person
            })))
            .mount(&server)
            .await;
        let listed = post_invitations(Some(&server.uri()), "matter", "show", None, &[])
            .await
            .unwrap();
        assert_eq!(
            listed["ineligible"][person.to_string()],
            "outside_firm_workspace"
        );
        let id = person.to_string();
        let refused = post_invitations(
            Some(&server.uri()),
            "matter",
            "choose",
            Some("evt-1"),
            &[person],
        )
        .await
        .unwrap_err();
        assert!(
            format!("{refused:#}").contains("outside_firm_workspace"),
            "{refused:#}"
        );
        assert_eq!(
            project(&server, &["guests", "evt-1", "--participant", &id]).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_refused_post_names_the_route_and_the_site_message() {
        let server = MockServer::start().await;
        reply(
            &server,
            "/app/api/calendars/register",
            409,
            json!({"message": "already registered"}),
        )
        .await;
        let error = post(&server.uri(), "t", "/app/api/calendars/register", json!({}))
            .await
            .unwrap_err();
        assert_eq!(
            format!("{error}"),
            "/app/api/calendars/register refused: 409 Conflict: already registered"
        );
    }

    /// The dated agenda reports each source it could not read and exits non-zero;
    /// a date beside a subcommand, or one that does not parse, is refused.
    #[tokio::test]
    async fn the_dated_agenda_exits_on_what_it_could_not_read() {
        let server = MockServer::start().await;
        let uri = server.uri();
        let _login = crate::projects::test_login::signed_in(&uri).await;
        let dated = ["--host", &uri, "--date", "2030-06-01", "--timezone", "UTC"];
        assert_eq!(personal(&dated).await, ExitCode::FAILURE);
        let json = [&dated[..], &["--json"]].concat();
        assert_eq!(personal(&json).await, ExitCode::FAILURE);
        let beside = [&dated[..], &["access"]].concat();
        assert_eq!(personal(&beside).await, ExitCode::FAILURE);
        assert_eq!(
            personal(&["--host", &uri, "--date", "someday"]).await,
            ExitCode::FAILURE
        );
        let asked: Vec<String> = server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .map(|request| request.url.path().to_owned())
            .collect();
        assert!(asked
            .iter()
            .any(|route| route.ends_with("/calendars/events")));
    }

    /// With no subcommand the attorney's own agenda is listed. A search without a
    /// Project names each source the site refused.
    #[tokio::test]
    async fn personal_events_and_search_report_the_signed_in_attorneys_sources() {
        let server = MockServer::start().await;
        let uri = server.uri();
        let _login = crate::projects::test_login::signed_in(&uri).await;
        let window = |day: &str| -> Instant { format!("2030-06-{day}T00:00:00Z").parse().unwrap() };
        let report = search_window(Some(&uri), None, window("01"), window("02"))
            .await
            .unwrap();
        assert_eq!(report["complete"], false);
        assert_eq!(report["project"], Value::Null);
        assert!(report["personal"]["error"].is_string(), "{report}");
        let report = search_window(Some(&uri), Some("sample"), window("01"), window("02"))
            .await
            .unwrap();
        assert!(report["project"]["error"].is_string(), "{report}");
        reply(&server, "/app/api/calendars/events", 200, json!([])).await;
        assert_eq!(personal(&["--host", &uri]).await, ExitCode::SUCCESS);
    }

    /// A Project's blocked calendar exits non-zero, a file without an invitation
    /// is refused, and a Project that cannot be named stops before any request.
    #[tokio::test]
    async fn project_verbs_exit_on_blocked_access_and_unusable_targets() {
        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let blocked = json!({"attorneys": [{"missing": "scope"}]});
        reply(&server, "/app/api/calendars/access", 200, blocked).await;
        assert_eq!(project(&server, &["access"]).await, ExitCode::FAILURE);
        let folder = tempfile::tempdir().unwrap();
        let empty = folder.path().join("empty.ics");
        std::fs::write(&empty, "BEGIN:VCALENDAR\nEND:VCALENDAR\n").unwrap();
        let empty = empty.to_str().unwrap();
        assert_eq!(
            project(&server, &["reconcile-invitation", empty]).await,
            ExitCode::FAILURE
        );
        let unnamed = Project::try_parse_from(["calendar", "access"]).unwrap();
        assert_eq!(unnamed.args.run().await, ExitCode::FAILURE);
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_unreachable_site_names_the_route_it_was_asked_for() {
        let error = post(
            "http://127.0.0.1:1",
            "t",
            "/app/api/calendars/access",
            json!({}),
        )
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "request /app/api/calendars/access");
    }
}
