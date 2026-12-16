//! The `slack` tag: one open Project's internal channel canvas and the
//! daily notice with repository activity, open Deadlines, and today's assigned Tasks.
//!
//! Repository activity reads through the same forge the `repository` tag
//! uses — on Forgejo the Project's own Firm client — and the recorded
//! repository is linked whether or not that read succeeds.
//!
//! The canvas carries the synopsis, the Project's Forgejo repository and Navigator
//! links, the `navigator project setup` command, the Client DRI directory emails,
//! the Lawyer DRIs, and the Project's handles. It is the channel's one canvas,
//! edited in place on every run. Both write only to the
//! Project's internal channel; the customer channel is never read or written, and the directory
//! emails stay inside the journaled step that renders the canvas.

use std::fmt::Write;

use chrono::{DateTime, NaiveDate, Utc};
use cloud::forge::ForgeService;

use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use store::firms::slack_notifications::SlackNotification;
use store::projects::ProjectCanvas;
use store::tasks::{self, ProjectTask, TaskState};
use uuid::Uuid;
use workflows::{upsert_channel_canvas, CanvasWrite, SlackBot};

use super::repository::{matches_recorded_repository, RepositoryForge};
use super::slack_error;

use crate::workflow_step_error::WorkflowStepError;

/// What one Project's `slack` child did. Counts only.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct SlackOutcome {
    pub canvases_created: usize,
    pub canvases_edited: usize,
    pub notices_posted: usize,
    #[serde(default)]
    pub canvas_failures: usize,
    #[serde(default)]
    pub description_failed: bool,
}

/// The journaled result of the canvas step: what was done, never what it said.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub enum CanvasStep {
    /// A closed Project, or one with no internal channel yet.
    Skipped,
    Created,
    Edited,
}

/// Sync the Project description to its internal Slack channel.
pub async fn sync_description(
    application_store: &ApplicationStore,
    slack: &dyn SlackBot,
    project_id: Uuid,
) -> Result<(), WorkflowStepError> {
    let Some(project) = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(WorkflowStepError::retryable)?
    else {
        return Ok(());
    };
    let ("open", Some(channel_id)) = (project.status.as_str(), project.internal_slack_channel_id)
    else {
        return Ok(());
    };
    slack
        .sync_channel_description(
            &channel_id,
            &description_excerpt(project.description.as_deref().unwrap_or_default()),
        )
        .await
        .map_err(slack_error)
}

fn description_excerpt(description: &str) -> String {
    const SLACK_LIMIT: usize = 250;
    let one_line = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some((end, _)) = one_line.char_indices().nth(SLACK_LIMIT) else {
        return one_line;
    };
    let excerpt = &one_line[..end];
    let prefix = excerpt
        .rsplit_once(' ')
        .map_or(excerpt, |(prefix, _)| prefix);
    let mut result: String = prefix.chars().take(SLACK_LIMIT - 1).collect();
    result.push('…');
    result
}

/// Upsert one open Project's internal channel canvas.
pub async fn upsert_canvas(
    application_store: &ApplicationStore,
    slack: &dyn SlackBot,
    forge: &RepositoryForge,
    portal_origin: Option<&str>,
    ran_on: &str,
    project_id: Uuid,
) -> Result<CanvasStep, WorkflowStepError> {
    let Some(canvas) = store::projects::project_canvas(application_store, project_id)
        .await
        .map_err(WorkflowStepError::retryable)?
    else {
        return Ok(CanvasStep::Skipped);
    };
    let (true, Some(channel_id)) = (
        canvas.status == "open",
        canvas.internal_channel_id.as_deref(),
    ) else {
        return Ok(CanvasStep::Skipped);
    };
    let forgejo = forgejo_repository(application_store, forge, project_id, &canvas.code).await;
    let markdown = render_canvas(&canvas, forgejo.as_deref(), portal_origin, ran_on);
    match upsert_channel_canvas(slack, channel_id, &markdown)
        .await
        .map_err(slack_error)?
    {
        CanvasWrite::Created(_) => Ok(CanvasStep::Created),
        CanvasWrite::Edited(_) => Ok(CanvasStep::Edited),
    }
}

/// The mechanism-only notice: no Project, client, matter, email, or mention.
pub(crate) fn notice(ran_on: &str) -> String {
    format!("The daily project update ran on {}.", day_label(ran_on))
}

/// The whole notice for a Project with no Deadlines, Tasks due today, or calendar events to report.
fn quiet_notice(ran_on: &str) -> String {
    format!(
        "The daily project update ran on {} with no updates",
        day_label(ran_on)
    )
}

/// `2026-12-15` reads as `15 Dec 26`; anything else is shown as given.
fn day_label(ran_on: &str) -> String {
    NaiveDate::parse_from_str(ran_on, "%Y-%m-%d").map_or_else(
        |_| ran_on.to_owned(),
        |day| day.format("%-d %b %y").to_string(),
    )
}

/// Post stored Deadlines, today's assigned Tasks, and repository activity to an open
/// Project's internal channel. With nothing to report it posts one line. Reads and content remain inside this step.
/// Returns `false` when the Project is closed or has no internal channel.
pub async fn post_notice(
    application_store: &ApplicationStore,
    slack: &dyn SlackBot,
    forge: &RepositoryForge,
    portal_origin: Option<&str>,
    ran_on: &str,
    project_id: Uuid,
) -> Result<bool, WorkflowStepError> {
    let Some(project) = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(WorkflowStepError::retryable)?
    else {
        return Ok(false);
    };
    let (true, Some(channel_id)) = (
        project.status == "open",
        project.internal_slack_channel_id.as_deref(),
    ) else {
        return Ok(false);
    };
    if let Some(firm_id) = project.firm_id {
        if !SlackNotification::ProjectUpdates
            .enabled(application_store, firm_id)
            .await
            .map_err(WorkflowStepError::retryable)?
        {
            return Ok(false);
        }
    }
    let now = Utc::now();
    let timezone = store::projects::calendar_timezone(application_store, &project)
        .await
        .map_err(WorkflowStepError::retryable)?;
    let today = now.with_timezone(&timezone).date_naive();
    let deadlines = store::project_deadlines::list(application_store, project_id)
        .await
        .map_err(WorkflowStepError::retryable)?;
    let open: Vec<_> = deadlines
        .iter()
        .filter(|row| {
            row.status == store::project_deadlines::STATUS_OPEN && !row.calendar_review_pending
        })
        .collect();
    let pg = application_store
        .postgres()
        .await
        .map_err(WorkflowStepError::retryable)?;
    let tasks = tasks::list_for_project(&pg, project_id)
        .await
        .map_err(WorkflowStepError::retryable)?;
    let mut digest = String::new();
    if !open.is_empty() {
        let _ = write!(digest, "\nOpen deadlines: {}.", open.len());
    }
    let links = ItemLinks {
        origin: portal_origin,
        code: &project.code,
    };
    let deadline_due_soon = append_deadline_digest(&mut digest, &open, now, &timezone, links);
    let has_assigned_tasks = append_task_digest(&mut digest, &tasks, today, links);
    append_calendar(&mut digest, &project).await;
    let text = if digest.is_empty() {
        quiet_notice(ran_on)
    } else {
        let mut text = time_review_notice(&pg, &project, ran_on, portal_origin).await?;
        if let Some(url) = project.repository_url.as_deref() {
            let activity = repository_activity(application_store, forge, &project, url).await;
            let _ = write!(
                text,
                "\n{activity} <{}|View repository>",
                url.trim_end_matches('/')
            );
        }
        text.push_str(&digest);
        if deadline_due_soon || has_assigned_tasks {
            let mentions =
                super::membership::member_mentions(application_store, slack, project_id).await?;
            if !mentions.is_empty() {
                text = format!("{mentions} {text}");
            }
        }
        text
    };
    let correlation = format!("nightly-project-update-{ran_on}-{project_id}");
    if open.iter().any(|row| crate::deadline_slack::eligible(row)) {
        crate::deadline_slack::post_review_notice(
            slack,
            channel_id,
            &correlation,
            &text,
            portal_origin,
            &project.code,
            None,
        )
        .await
        .map_err(slack_error)?;
    } else {
        crate::firm_slack::post_once(slack, channel_id, &correlation, &text)
            .await
            .map_err(slack_error)?;
    }
    Ok(true)
}

/// The next seven days of Project Calendar events, or a line saying they could not be read.
async fn append_calendar(text: &mut String, project: &store::projects::Project) {
    match tokio::time::timeout(
        std::time::Duration::from_secs(15),
        super::calendar::upcoming_events(project),
    )
    .await
    {
        Ok(Ok(events)) => append_upcoming_events(text, &events, &project.code),
        _ => text.push_str("\nProject Calendar events are unavailable."),
    }
}

async fn time_review_notice(
    pg: &store::postgres::PostgresDb,
    project: &store::projects::Project,
    ran_on: &str,
    portal_origin: Option<&str>,
) -> Result<String, WorkflowStepError> {
    let mut text = notice(ran_on);
    // Check the last completed day using the run key, so a replay after midnight reviews the same period.
    let work_day = NaiveDate::parse_from_str(ran_on, "%Y-%m-%d")
        .ok()
        .and_then(|day| day.pred_opt())
        .ok_or_else(|| WorkflowStepError::terminal("Invalid nightly time review date"))?;
    let entries = store::time_entries::for_project_day(pg, &[project.id], work_day)
        .await
        .map_err(WorkflowStepError::retryable)?;
    let manual_entries = entries
        .iter()
        .filter(|entry| entry.source == store::time_entries::TimeEntrySource::Manual)
        .count();
    if manual_entries == 0 {
        let _ = write!(
            text,
            "\nNo manual time entries for {work_day}. What time did you spend on this matter?"
        );
    } else {
        let _ = write!(text, "\nManual time entries for {work_day}: {manual_entries}. Review and add any missing time.");
    }
    if let Some(origin) = portal_origin {
        let origin = origin.trim_end_matches('/');
        let code = &project.code;
        let _ = write!(text, " <{origin}/app/lawyer/billing?matter={code}&amp;day={work_day}&amp;history=true|Review commits and log time>.");
    }
    Ok(text)
}

/// Append open, assigned Tasks with today's civil due date. Return whether there are any.
fn append_task_digest(
    text: &mut String,
    tasks: &[ProjectTask],
    today: NaiveDate,
    links: ItemLinks,
) -> bool {
    const LIMIT: usize = 10;
    let assigned_today: Vec<_> = tasks
        .iter()
        .filter(|task| {
            task.assignee_id.is_some()
                && task.due_on == Some(today)
                && task.state != TaskState::Done
        })
        .collect();
    if assigned_today.is_empty() {
        return false;
    }
    let _ = write!(
        text,
        "\n*Assigned Tasks due today ({})*",
        assigned_today.len()
    );
    for task in assigned_today.iter().take(LIMIT) {
        let title: String = task.title.chars().take(120).collect();
        let _ = write!(text, "\n• {}", links.title("task", task.id, &title));
    }
    if assigned_today.len() > LIMIT {
        let _ = write!(text, "\n…and {} more", assigned_today.len() - LIMIT);
    }
    true
}

/// The digest names each open Deadline once: overdue first, then the next
/// seven days, then a count of what is later. Notes and citations stay on the
/// matter page and the calendar event.
fn append_deadline_digest<Z: chrono::TimeZone>(
    text: &mut String,
    open: &[&store::project_deadlines::Deadline],
    now: DateTime<Utc>,
    timezone: &Z,
    links: ItemLinks,
) -> bool {
    const SECTION_LIMIT: usize = 10;
    let mut dated: Vec<_> = open
        .iter()
        .filter_map(|deadline| Some((crate::deadline_slack::due_instant(deadline)?, *deadline)))
        .collect();
    dated.sort_by_key(|(instant, _)| *instant);
    let deadline_due_soon = dated
        .iter()
        .any(|(instant, _)| crate::deadline_slack::due_within_24_hours(now, *instant));
    let week = now + chrono::TimeDelta::days(7);
    let (overdue, rest): (Vec<_>, Vec<_>) = dated.into_iter().partition(|(at, _)| *at < now);
    let (soon, later): (Vec<_>, Vec<_>) = rest.into_iter().partition(|(at, _)| *at <= week);
    for (heading, rows) in [("Overdue", &overdue), ("Next 7 days", &soon)] {
        if rows.is_empty() {
            continue;
        }
        let _ = write!(text, "\n*{heading} ({})*", rows.len());
        for (instant, deadline) in rows.iter().take(SECTION_LIMIT) {
            let local = instant.with_timezone(timezone).fixed_offset();
            let _ = write!(text, "\n• {}", digest_line(deadline, local, links));
        }
        if rows.len() > SECTION_LIMIT {
            let _ = write!(text, "\n…and {} more", rows.len() - SECTION_LIMIT);
        }
    }
    let unreadable = open.len() - overdue.len() - soon.len() - later.len();
    if !later.is_empty() || unreadable > 0 {
        let _ = write!(
            text,
            "\n{} later — navigator project deadline list",
            later.len() + unreadable
        );
    }
    deadline_due_soon
}

fn digest_line(
    deadline: &store::project_deadlines::Deadline,
    local: chrono::DateTime<chrono::FixedOffset>,
    links: ItemLinks,
) -> String {
    let title = deadline
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map_or_else(
            || {
                let kind = deadline
                    .category
                    .as_deref()
                    .unwrap_or(&deadline.calendar_role)
                    .replace('_', " ");
                format!("Untitled {kind} deadline")
            },
            |title| title.chars().take(120).collect(),
        );
    let binds = if deadline.authority_kind == "internal" {
        ""
    } else {
        " · hard"
    };
    let role = match deadline.calendar_role.as_str() {
        "firm" => String::new(),
        role => format!(" · {role}"),
    };
    format!(
        "{} — {}{binds}{role}",
        links.title("deadline", deadline.id, &title),
        crate::deadline_slack::slack_due(deadline, local)
    )
}

fn append_upcoming_events(
    text: &mut String,
    events: &[cloud::calendar::ProjectCalendarEvent],
    code: &str,
) {
    const LIMIT: usize = 20;
    let prefix = format!("{code}:");
    let mut lines = events
        .iter()
        .filter_map(|event| {
            if matches!(
                event.visibility.as_deref(),
                Some("private" | "confidential")
            ) || event.private_property(store::deadline_calendar::MARKER_KEY)
                == Some(store::deadline_calendar::MARKER_VALUE)
            {
                return None;
            }
            let start = if let Some(date) = &event.start.date {
                chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d")
                    .ok()?
                    .format("%A, %-d %b %Y")
                    .to_string()
            } else {
                let instant =
                    chrono::DateTime::parse_from_rfc3339(event.start.date_time.as_deref()?).ok()?;
                crate::deadline_slack::slack_timed(instant)
            };
            let summary = event.summary.as_deref().unwrap_or_default();
            let title = summary.strip_prefix(&prefix).unwrap_or(summary);
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            let title = if title.is_empty() {
                "Untitled event"
            } else {
                &title
            };
            let title = slack_plain_text(&title.chars().take(200).collect::<String>());
            Some(format!("\n• {title} — {start}"))
        })
        .peekable();
    if lines.peek().is_some() {
        text.push_str("\n*Upcoming Project Calendar events (next 7 days)*");
        for line in lines.by_ref().take(LIMIT) {
            text.push_str(&line);
        }
        if lines.next().is_some() {
            text.push_str("\nShowing the first 20 events.");
        }
    }
}

/// The Project's repository on its Firm's Forgejo, or `None` when the deployment has no Forgejo or it cannot be read.
async fn forgejo_repository(
    application_store: &ApplicationStore,
    forge: &RepositoryForge,
    project_id: Uuid,
    code: &str,
) -> Option<String> {
    let (RepositoryForge::Forgejo(firms) | RepositoryForge::ByProject { forgejo: firms, .. }) =
        forge
    else {
        return None;
    };
    let firm_forge = firms
        .for_project(application_store, project_id)
        .await
        .ok()?;
    let repository = firm_forge.find_repository(code).await.ok()??;
    Some(repository.url.trim_end_matches('/').to_owned())
}

/// One line on the recorded repository's default branch. A forge that cannot
/// be reached degrades to a line saying so; the notice still posts.
async fn repository_activity(
    application_store: &ApplicationStore,
    forge: &RepositoryForge,
    project: &store::projects::Project,
    url: &str,
) -> String {
    let firm_forge;
    let selected = forge.for_repository(Some(url));
    let forge: &dyn ForgeService = match &selected {
        RepositoryForge::None | RepositoryForge::ByProject { .. } => {
            return "Repository activity unavailable: no forge provider for the recorded repository."
                .into()
        }
        RepositoryForge::GitHub(forge) => forge.as_ref(),
        RepositoryForge::Forgejo(firms) => match firms.for_project(application_store, project.id).await {
            Ok(forge) => {
                firm_forge = forge;
                firm_forge.as_ref()
            }
            Err(_) => {
                return "Repository activity unavailable: the Firm's forge could not be opened."
                    .into()
            }
        },
    };
    match forge.find_repository(&project.code).await {
        Ok(Some(repository)) if matches_recorded_repository(&repository.url, url) => {
            match forge.head_commit_committed_at(&project.code).await {
                Ok(Some(date)) => format!("Latest default-branch commit: {date}."),
                Ok(None) => "No default-branch commit date available.".into(),
                Err(_) => "Repository activity unavailable; retry on the next update.".into(),
            }
        }
        _ => "Repository activity unavailable for the recorded repository.".into(),
    }
}

// Escape Slack control characters so a citation cannot mention a channel or person.
pub(crate) fn slack_plain_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The matter show page, which renders the Project's declared Matter Pages.
pub(crate) fn matter_link(origin: Option<&str>, code: &str) -> String {
    let path = format!("/app/projects/{code}");
    match origin {
        Some(origin) => format!("{}{path}", origin.trim_end_matches('/')),
        None => path,
    }
}

/// A Deadline's or Task's own page: its matter's Deadlines or Tasks page with the item's drawer open.
pub(crate) fn item_link(origin: Option<&str>, code: &str, kind: &str, id: Uuid) -> String {
    let path = format!("/app/projects/{code}/{kind}s?item={kind}:{id}#{kind}-{id}");
    match origin {
        Some(origin) => format!("{}{path}", origin.trim_end_matches('/')),
        None => path,
    }
}

/// Where the digest's Deadline and Task titles link. Without a portal origin a title stays plain text.
#[derive(Clone, Copy)]
struct ItemLinks<'a> {
    origin: Option<&'a str>,
    code: &'a str,
}

impl ItemLinks<'_> {
    fn title(self, kind: &str, id: Uuid, title: &str) -> String {
        let title = slack_plain_text(title);
        match self.origin {
            Some(origin) => format!("<{}|{title}>", item_link(Some(origin), self.code, kind, id)),
            None => title,
        }
    }
}

/// The canvas body. The same Project on the same day renders the same bytes.
pub(crate) fn render_canvas(
    canvas: &ProjectCanvas,
    forgejo: Option<&str>,
    portal_origin: Option<&str>,
    ran_on: &str,
) -> String {
    let synopsis = match canvas.description.as_deref().map(str::trim) {
        Some(description) if !description.is_empty() => description.to_string(),
        _ => format!("{} ({}), {}", canvas.name, canvas.code, canvas.status),
    };
    let client_dris = if canvas.client_dri_emails.is_empty() {
        "none designated".to_string()
    } else {
        canvas.client_dri_emails.join(", ")
    };
    let lawyer_dris = if canvas.lawyer_dris.is_empty() {
        "none designated".to_string()
    } else {
        canvas
            .lawyer_dris
            .iter()
            .map(|dri| format!("{} ({})", dri.name, dri.email))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let repository = match (forgejo, canvas.repository_url.as_deref()) {
        (Some(forgejo), _) => format!("- Forgejo: {forgejo}"),
        (None, Some(recorded)) => format!("- Repository: {recorded}"),
        (None, None) => "- Forgejo: not provisioned yet".to_string(),
    };
    let lines = [
        format!("# {}", canvas.name),
        String::new(),
        synopsis,
        String::new(),
        "## Links".to_string(),
        repository,
        format!("- Navigator: {}", matter_link(portal_origin, &canvas.code)),
        String::new(),
        "## Navigator setup".to_string(),
        "Set up this matter's workspace and integrations on your machine:".to_string(),
        format!("`navigator project setup {}`", canvas.code),
        String::new(),
        "## Handles".to_string(),
        format!("- Code: `{}`", canvas.code),
        format!("- Status: {}", canvas.status),
        String::new(),
        "## Directly responsible individuals".to_string(),
        format!("- Client DRI: {client_dris}"),
        format!("- Lawyer DRI: {lawyer_dris}"),
        String::new(),
        format!("Refreshed by the daily project update on {ran_on}."),
    ];
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_description_fits_slack_and_preserves_word_boundaries() {
        assert_eq!(description_excerpt("  "), "");
        assert_eq!(
            description_excerpt("Project scope.\n\nAnother paragraph."),
            "Project scope. Another paragraph."
        );
        let word = "é".repeat(250);
        assert_eq!(description_excerpt(&word), word);
        assert_eq!(
            description_excerpt(&format!("{word}é")),
            format!("{}…", "é".repeat(249))
        );
        let long = format!("{} supplémentaire", "scope ".repeat(40).trim_end());
        assert_eq!(
            description_excerpt(&long),
            format!("{}…", "scope ".repeat(40).trim_end())
        );
    }

    #[test]
    fn citations_cannot_inject_slack_mentions() {
        assert_eq!(
            slack_plain_text("Rule <@U123> & <!channel>"),
            "Rule &lt;@U123&gt; &amp; &lt;!channel&gt;"
        );
    }

    fn row(
        title: Option<&str>,
        due_at: &str,
        kind: &str,
        role: &str,
    ) -> store::project_deadlines::Deadline {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::now_v7(), "project_id": Uuid::nil(), "title": title,
            "due_at": due_at, "authority_kind": kind,
            "authority": "Lawyer note with Gmail msg 1a1eff2b3cd5759e",
            "source": "lawyer", "status": "open", "calendar_role": role,
            "category": "internal",
            "inserted_at": "2026-11-01T14:00:00Z", "updated_at": "2026-11-01T14:00:00Z",
            "calendar_sequence": 1
        }))
        .unwrap()
    }

    #[test]
    fn deadline_digest_lists_overdue_then_this_week_then_a_later_count_without_notes() {
        let rows = [
            row(
                Some("Follow up with DA"),
                "2026-11-23T18:00:00+00:00",
                "internal",
                "firm",
            ),
            row(None, "2026-11-30T22:00:00+00:00", "internal", "firm"),
            row(
                Some("Appearance <@U1>"),
                "2026-12-01T21:00:00+00:00",
                "court_order",
                "hearing",
            ),
            row(
                Some("Billing review"),
                "2026-12-20T01:00:00+00:00",
                "internal",
                "firm",
            ),
        ];
        let open: Vec<_> = rows.iter().collect();
        let mut text = String::new();
        assert!(!append_deadline_digest(
            &mut text,
            &open,
            "2026-11-28T12:00:00Z".parse().unwrap(),
            &chrono::FixedOffset::west_opt(8 * 3600).unwrap(),
            ItemLinks {
                origin: Some("https://www.example.com/"),
                code: "sample-estate",
            },
        ));
        let id = rows[0].id;
        assert!(text.contains(&format!(
            "\n• <https://www.example.com/app/projects/sample-estate/deadlines?item=deadline:{id}#deadline-{id}|Follow up with DA> — "
        )), "{text}");
        let overdue = text.find("*Overdue (1)*").unwrap();
        let soon = text.find("*Next 7 days (2)*").unwrap();
        assert!(overdue < text.find("Follow up with DA").unwrap());
        assert!(soon < text.find("Untitled internal deadline").unwrap());
        assert!(text.contains("|Appearance &lt;@U1&gt;> — Tue, Dec 1 2026 at 1:00 PM -08:00"));
        assert!(text.contains(" · hard · hearing"));
        assert!(text.ends_with("\n1 later — navigator project deadline list"));
        assert!(!text.contains("Gmail"), "notes stay off the digest: {text}");
        assert!(
            !text.contains("+00:00"),
            "times read in the matter's zone: {text}"
        );
    }

    #[test]
    fn task_digest_links_each_task_to_its_page_only_with_a_portal_origin() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 16).unwrap();
        let task: ProjectTask = serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(), "project_id": Uuid::nil(), "title": "File <!here>",
            "body": null, "assignee_id": Uuid::nil(), "due_on": today, "state": "todo",
            "inserted_at": "2026-12-01T14:00:00Z", "updated_at": "2026-12-01T14:00:00Z"
        }))
        .unwrap();
        let tasks = [task];
        let mut text = String::new();
        let links = ItemLinks {
            origin: Some("https://www.example.com"),
            code: "sample-estate",
        };
        assert!(append_task_digest(&mut text, &tasks, today, links));
        let id = Uuid::nil();
        assert!(text.ends_with(&format!(
            "\n• <https://www.example.com/app/projects/sample-estate/tasks?item=task:{id}#task-{id}|File &lt;!here&gt;>"
        )), "{text}");
        let mut plain = String::new();
        append_task_digest(
            &mut plain,
            &tasks,
            today,
            ItemLinks {
                origin: None,
                ..links
            },
        );
        assert!(plain.ends_with("\n• File &lt;!here&gt;"), "{plain}");
    }

    #[test]
    fn the_notice_names_the_day_short() {
        assert_eq!(
            quiet_notice("2026-12-15"),
            "The daily project update ran on 15 Dec 26 with no updates"
        );
        assert_eq!(
            notice("2026-12-05"),
            "The daily project update ran on 5 Dec 26."
        );
    }

    #[test]
    fn calendar_digest_displays_civil_and_timed_starts_without_repeating_mirrors() {
        let events = serde_json::from_value::<Vec<_>>(serde_json::json!([
            {"id": "1", "summary": "synthetic: Case review <@U123>",
             "start": {"dateTime": "2026-11-30T16:00:00-08:00"},
             "end": {"dateTime": "2026-11-30T17:00:00-08:00"}},
            {"id": "2", "summary": "Office planning",
             "start": {"date": "2026-12-02"}, "end": {"date": "2026-12-03"}},
            {"id": "3", "summary": "Mirrored deadline",
             "start": {"date": "2026-12-02"}, "end": {"date": "2026-12-03"},
             "extendedProperties": {"private": {"navigator_mirror": "deadline"}}},
            {"id": "4", "summary": "Private event", "visibility": "private",
             "start": {"date": "2026-12-02"}, "end": {"date": "2026-12-03"}}
        ]))
        .unwrap();
        let mut notice = String::new();
        append_upcoming_events(&mut notice, &events, "synthetic");
        assert!(notice.contains("Case review &lt;@U123&gt; — Mon, Nov 30 2026 at 4:00 PM -08:00"));
        assert!(notice.contains("<!date^1796083200^{date_short} at {time}|"));
        assert!(notice.contains("Office planning — Wednesday, 2 Dec 2026"));
        assert!(!notice.contains("Mirrored deadline"));
        assert!(!notice.contains("Private event"));
    }

    #[tokio::test]
    async fn a_description_less_project_is_synopsized_by_name_code_and_status() {
        let canvas = ProjectCanvas {
            code: "sample-estate".into(),
            name: "Estate of Bigfoot".into(),
            status: "open".into(),
            description: Some("  ".into()),
            repository_url: Some("https://github.com/example/sample-estate".into()),
            internal_channel_id: Some("C1".into()),
            client_dri_emails: Vec::new(),
            lawyer_dris: Vec::new(),
        };
        let body = render_canvas(
            &canvas,
            None,
            Some("https://www.example.com/"),
            "2026-10-05",
        );
        assert!(body.contains("Estate of Bigfoot (sample-estate), open"));
        assert!(body.contains("Repository: https://github.com/example/sample-estate"));
        assert!(body.contains("Navigator: https://www.example.com/app/projects/sample-estate\n"));
        assert!(body.contains("## Navigator setup\n"));
        assert!(body.contains("`navigator project setup sample-estate`"));
        let forgejo = "https://git.example.test/firm/sample-estate";
        let on_forgejo = render_canvas(&canvas, Some(forgejo), None, "2026-10-05");
        assert!(on_forgejo.contains(&format!("- Forgejo: {forgejo}\n")));
        assert!(!on_forgejo.contains("github.com"), "{on_forgejo}");
        assert!(
            !body.contains("/portal"),
            "the retired Portal is never linked"
        );
        assert!(body.contains("Client DRI: none designated"));
        assert_eq!(
            body,
            render_canvas(&canvas, None, Some("https://www.example.com"), "2026-10-05")
        );
    }
}
