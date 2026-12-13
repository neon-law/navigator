//! Deliver Deadline reminders against the current docket, using the owning Firm's Slack bot.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
    sync::Arc,
    time::Duration,
};

use chrono::{DateTime, Datelike, Days, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use dbos::{StepOptions, WorkflowRef, DBOS};
use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use store::persons::{self, Role};
use store::project_deadlines::{self, Deadline, STATUS_OPEN};
use store::projects::{self, Project};
use uuid::Uuid;
use workflows::dbos_engine::ScheduleStarter;
pub(crate) use workflows::deadline_action::{
    complete_action_value, CompleteAction, COMPLETE_ACTION_ID,
};
use workflows::SlackBot;

use crate::firm_slack::{post_once, ProjectSlackBots};
use crate::nightly_project_update::slack::{matter_link, slack_plain_text};
use crate::project_slack::LaneError;

const INTERVAL_SECONDS: i64 = 15 * 60;

#[derive(Debug, thiserror::Error, Serialize, Deserialize)]
enum ReminderError {
    #[error("Slack Deadline reminder could not be delivered")]
    Delivery,
    #[error("Slack Deadline reminder roster could not be read")]
    Roster,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Stage {
    Lead,
    BusinessDayBefore,
    DueToday,
    Overdue,
}

impl Stage {
    fn label(self) -> &'static str {
        match self {
            Self::Lead => "Deadline reminder",
            Self::BusinessDayBefore => "Upcoming deadline",
            Self::DueToday => "Due today",
            Self::Overdue => "Overdue",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Reminder {
    project_id: Uuid,
    deadline_id: Uuid,
    revision: Option<i64>,
    stage: Stage,
}

impl Reminder {
    fn key(&self) -> String {
        format!(
            "DeadlineSlackReminder:{}:{}:{:?}",
            self.deadline_id,
            self.revision.unwrap_or_default(),
            self.stage
        )
    }
}

#[derive(Clone)]
struct Delivery {
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
    portal_origin: Option<String>,
}

pub(crate) fn register(
    dbos: &DBOS,
    store: ApplicationStore,
    bots: Arc<dyn ProjectSlackBots>,
    portal_origin: Option<String>,
) -> dbos::Result<ScheduleStarter> {
    let delivery = Delivery {
        store: store.clone(),
        bots,
        portal_origin,
    };
    let reminder = dbos.register_workflow("DeadlineSlackReminder", move |request: Reminder| {
        let delivery = delivery.clone();
        async move {
            dbos::step_with(
                "deliver-deadline-reminder",
                StepOptions {
                    max_attempts: 3,
                    ..StepOptions::default()
                },
                move || {
                    let delivery = delivery.clone();
                    let request = request.clone();
                    async move {
                        delivery
                            .send(&request)
                            .await
                            .map_err(dbos::Error::Application)
                    }
                },
            )
            .await
        }
    })?;
    let sweep = dbos.register_workflow("DeadlineSlackSweep", move |slot: DateTime<Utc>| {
        let store = store.clone();
        let reminder = reminder.clone();
        async move {
            let candidates = dbos::step("select-deadline-reminders", move || {
                let store = store.clone();
                async move {
                    candidates(&store, slot)
                        .await
                        .map_err(dbos::Error::Application)
                }
            })
            .await?;
            for candidate in candidates {
                let id = candidate.key();
                if reminder
                    .run_with(
                        candidate,
                        dbos::RunOptions {
                            workflow_id: Some(&id),
                            ..Default::default()
                        },
                    )
                    .await
                    .is_err()
                {
                    tracing::warn!(workflow_id = %id, "Slack Deadline reminder failed");
                }
            }
            dbos::Result::<_, ReminderError>::Ok(())
        }
    })?;
    Ok(Box::new(move |stop| tokio::spawn(schedule(sweep, stop))))
}

async fn schedule(
    sweep: WorkflowRef<DateTime<Utc>, (), ReminderError>,
    stop: dbos::CancellationToken,
) {
    let mut ticks = tokio::time::interval(Duration::from_mins(15));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = stop.cancelled() => return,
            _ = ticks.tick() => {}
        }
        let now = Utc::now();
        let timestamp = now.timestamp().div_euclid(INTERVAL_SECONDS) * INTERVAL_SECONDS;
        let Some(slot) = DateTime::from_timestamp(timestamp, 0) else {
            continue;
        };
        let id = format!("DeadlineSlackSweep:{timestamp}");
        if let Err(error) = sweep
            .start_with(
                slot,
                dbos::StartOptions {
                    workflow_id: Some(&id),
                    ..Default::default()
                },
            )
            .await
        {
            tracing::warn!(workflow_id = %id, %error, "Slack Deadline sweep could not start");
        }
    }
}

fn internal_channel(project: &Project) -> Option<&str> {
    (project.status == "open" && project.firm_id.is_some())
        .then_some(project.internal_slack_channel_id.as_deref())
        .flatten()
        .filter(|id| !id.is_empty())
}

async fn candidates(
    store: &ApplicationStore,
    slot: DateTime<Utc>,
) -> Result<Vec<Reminder>, ReminderError> {
    let projects: BTreeMap<_, _> = projects::all(store)
        .await
        .map_err(|_| ReminderError::Roster)?
        .into_iter()
        .filter(|project| internal_channel(project).is_some())
        .map(|project| (project.id, project))
        .collect();
    let ids: Vec<_> = projects.keys().copied().collect();
    let deadlines = project_deadlines::open_for_projects(&ids)
        .await
        .map_err(|_| ReminderError::Roster)?;
    let mut zones = BTreeMap::new();
    let mut reminders = Vec::new();
    for deadline in deadlines.into_iter().filter(eligible) {
        let Some(project) = projects.get(&deadline.project_id) else {
            continue;
        };
        let timezone = match &deadline.due_on {
            Some(on) => Some(on.timezone),
            None => match zones.entry(project.id) {
                std::collections::btree_map::Entry::Occupied(entry) => *entry.get(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    let zone = projects::calendar_timezone(store, project).await;
                    if zone.is_err() {
                        tracing::warn!(project_id = %project.id, "Could not read the Project time zone for Slack Deadline reminders");
                    }
                    *entry.insert(zone.ok())
                }
            },
        };
        if let Some(stage) = timezone.and_then(|zone| stage(&deadline, slot, &zone)) {
            reminders.push(Reminder {
                project_id: deadline.project_id,
                deadline_id: deadline.id,
                revision: deadline.calendar_sequence,
                stage,
            });
        }
    }
    Ok(reminders)
}

pub(crate) fn eligible(deadline: &Deadline) -> bool {
    deadline.status == STATUS_OPEN
        && !deadline.calendar_review_pending
        && match deadline.category.as_deref() {
            Some("court" | "hearing") => true,
            None => {
                deadline.calendar_role == "hearing"
                    || matches!(
                        deadline.authority_kind.as_str(),
                        "court_order" | "court_rule" | "case_law" | "statute"
                    )
            }
            _ => false,
        }
}

fn stage(deadline: &Deadline, now: DateTime<Utc>, timezone: &impl TimeZone) -> Option<Stage> {
    if !eligible(deadline) {
        return None;
    }
    let due = due_instant(deadline)?.with_timezone(timezone);
    if now >= due {
        // Escalate shortly after the cutoff, without flooding channels with old docket entries.
        return (now.signed_duration_since(due) < chrono::Duration::days(1))
            .then_some(Stage::Overdue);
    }
    let local = now.with_timezone(timezone);
    let (today, local_time) = (local.date_naive(), local.time());
    let due_date = deadline
        .due_on
        .as_ref()
        .map_or_else(|| due.date_naive(), |on| on.date);
    let morning = NaiveTime::from_hms_opt(8, 0, 0)?;
    if today == due_date {
        // Move the due-day reminder earlier for early-morning cutoffs.
        let before_cutoff = if deadline
            .due_on
            .as_ref()
            .is_some_and(|on| on.cutoff.is_none())
        {
            morning
        } else {
            let one_hour_earlier = due.checked_sub_signed(chrono::Duration::hours(1))?;
            if one_hour_earlier.date_naive() < due_date {
                NaiveTime::MIN
            } else {
                one_hour_earlier.time().min(morning)
            }
        };
        return (local_time >= before_cutoff).then_some(Stage::DueToday);
    }
    if local_time < morning {
        return None;
    }
    if previous_weekday(due_date) == Some(today) {
        return Some(Stage::BusinessDayBefore);
    }
    let lead = u64::try_from(deadline.internal_lead_days?).ok()?;
    (due_date.checked_sub_days(Days::new(lead)) == Some(today)).then_some(Stage::Lead)
}

fn previous_weekday(date: NaiveDate) -> Option<NaiveDate> {
    date.checked_sub_days(Days::new(match date.weekday() {
        Weekday::Mon => 3,
        Weekday::Sun => 2,
        _ => 1,
    }))
}

pub(crate) fn due_instant(deadline: &Deadline) -> Option<DateTime<FixedOffset>> {
    match &deadline.due_on {
        Some(on) => on.instant().ok(),
        None => DateTime::parse_from_rfc3339(&deadline.due_at).ok(),
    }
}

pub(crate) fn due_within_24_hours(now: DateTime<Utc>, due: DateTime<FixedOffset>) -> bool {
    due > now && due <= now + chrono::TimeDelta::hours(24)
}

impl Delivery {
    async fn send(&self, request: &Reminder) -> Result<(), ReminderError> {
        let Some(project) = projects::find_by_id(&self.store, request.project_id)
            .await
            .map_err(|_| ReminderError::Delivery)?
        else {
            return Ok(());
        };
        let Some(channel) = internal_channel(&project) else {
            return Ok(());
        };
        let Some(deadline) = project_deadlines::find(&self.store, project.id, request.deadline_id)
            .await
            .map_err(|_| ReminderError::Delivery)?
        else {
            return Ok(());
        };
        if deadline.calendar_sequence != request.revision || !eligible(&deadline) {
            return Ok(());
        }
        let timezone = match &deadline.due_on {
            Some(on) => on.timezone,
            None => projects::calendar_timezone(&self.store, &project)
                .await
                .map_err(|_| ReminderError::Delivery)?,
        };
        let now = Utc::now();
        if stage(&deadline, now, &timezone) != Some(request.stage) {
            return Ok(());
        }
        let slack = match self.bots.for_project(&self.store, project.id).await {
            Ok(slack) => slack,
            Err(LaneError::Refused(_) | LaneError::ProjectGone(_)) => return Ok(()),
            Err(_) => return Err(ReminderError::Delivery),
        };
        let Some(due) = due_instant(&deadline) else {
            return Ok(());
        };
        let mentions = if due_within_24_hours(now, due) {
            self.mentions(slack.as_ref(), &deadline).await?
        } else {
            String::new()
        };
        let link = matter_link(self.portal_origin.as_deref(), &project.code);
        let post = message(
            request.stage,
            &deadline,
            due.with_timezone(&timezone).fixed_offset(),
            &mentions,
            &link,
        );
        post_review_notice(
            slack.as_ref(),
            channel,
            &request.key(),
            &post,
            self.portal_origin.as_deref(),
            &project.code,
            Some(&CompleteAction {
                project_id: project.id,
                deadline_id: deadline.id,
                revision: deadline.updated_at.clone(),
            }),
        )
        .await
        .map_err(|_| ReminderError::Delivery)
    }

    async fn mentions(
        &self,
        slack: &dyn workflows::SlackBot,
        deadline: &Deadline,
    ) -> Result<String, ReminderError> {
        let rows = projects::participations_for_project(&self.store, deadline.project_id)
            .await
            .map_err(|_| ReminderError::Delivery)?;
        let mut ids = BTreeSet::new();
        for row in rows.into_iter().filter(|row| {
            !row.is_client_dri
                && !projects::PARTICIPATION_CLIENT_SIDE.contains(&row.participation.as_str())
                && (row.is_lawyer_dri || Some(row.person_id) == deadline.owner_person_id)
        }) {
            let Some(person) = persons::find_by_id(&self.store, row.person_id)
                .await
                .map_err(|_| ReminderError::Delivery)?
            else {
                continue;
            };
            if person.role == Role::Client
                || (row.is_lawyer_dri
                    && !person.role.is_lawyer_tier()
                    && Some(person.id) != deadline.owner_person_id)
            {
                continue;
            }
            let identity = store::external_identities::find_by_person_and_system(
                &self.store,
                person.id,
                store::external_identities::ExternalSystem::Slack,
            )
            .await
            .map_err(|_| ReminderError::Delivery)?;
            let user_id = match identity {
                Some(identity) => Some(identity.external_id),
                None => slack
                    .user_id_by_email(&person.email)
                    .await
                    .map_err(|_| ReminderError::Delivery)?,
            };
            if let Some(id) = user_id.filter(|id| crate::firm_slack::is_slack_member_id(id)) {
                ids.insert(id);
            }
        }
        let mut mentions = String::new();
        for id in ids {
            let _ = write!(mentions, "<@{id}> ");
        }
        Ok(mentions)
    }
}

/// The Mark complete button's payload and its wire codec live in
/// [`workflows::deadline_action`], shared with the portal's interactivity
/// door so the action id and value shape cannot drift between them.
pub(crate) async fn post_review_notice(
    slack: &dyn SlackBot,
    channel: &str,
    correlation: &str,
    text: &str,
    origin: Option<&str>,
    code: &str,
    complete: Option<&CompleteAction>,
) -> Result<(), workflows::SlackBotError> {
    let url = review_url(origin, code);
    if url.is_none() && complete.is_none() {
        return post_once(slack, channel, correlation, text).await;
    }
    if slack
        .message_receipt_by_correlation(channel, correlation)
        .await?
        .is_none()
    {
        let blocks = review_blocks(text, url.as_deref(), complete);
        let fallback = url.map_or_else(
            || text.to_owned(),
            |url| format!("{text}\n<{url}|Review in Navigator>"),
        );
        slack
            .post_blocks_with_receipt(channel, &fallback, &blocks, correlation)
            .await?;
    }
    Ok(())
}

pub(crate) fn review_url(origin: Option<&str>, code: &str) -> Option<String> {
    let mut url = url::Url::parse(origin?).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    url.path_segments_mut()
        .ok()?
        .clear()
        .extend(["app", "projects", code, "deadlines"]);
    url.set_query(Some("review=court-dates"));
    url.set_fragment(None);
    Some(url.into())
}

fn review_blocks(
    mut text: &str,
    url: Option<&str>,
    complete: Option<&CompleteAction>,
) -> Vec<serde_json::Value> {
    use serde_json::json;

    // Prefer digest line boundaries and respect Slack's section limit.
    let mut blocks = Vec::new();
    while !text.is_empty() {
        let limit = text.floor_char_boundary(3_000);
        let end = if limit == text.len() {
            limit
        } else {
            text[..limit].rfind('\n').map_or(limit, |index| index + 1)
        };
        let section = text[..end].trim_end();
        if !section.is_empty() {
            blocks.push(json!({"type":"section","text":{"type":"mrkdwn","text":section}}));
        }
        text = &text[end..];
    }
    let mut elements = Vec::new();
    if let Some(url) = url {
        elements.push(json!({
            "type":"button","action_id":"review_court_dates",
            "text":{"type":"plain_text","text":"Review in Navigator"},"url":url
        }));
    }
    if let Some(action) = complete {
        elements.push(json!({
            "type":"button","action_id":COMPLETE_ACTION_ID,
            "text":{"type":"plain_text","text":"Mark complete"},
            "value": complete_action_value(action),
            "confirm": {
                "title": {"type":"plain_text","text":"Complete this Deadline?"},
                "text": {"type":"plain_text",
                    "text":"Navigator records the Deadline as completed and stops its reminders."},
                "confirm": {"type":"plain_text","text":"Mark complete"},
                "deny": {"type":"plain_text","text":"Keep open"}
            }
        }));
    }
    blocks.push(json!({"type":"actions","elements":elements}));
    blocks
}

fn slack_reader_time(instant: DateTime<FixedOffset>, fallback: &str) -> String {
    format!(
        " · Your time <!date^{}^{{date_short}} at {{time}}|{fallback}>",
        instant.timestamp()
    )
}

pub(crate) fn slack_timed(instant: DateTime<FixedOffset>) -> String {
    let due = instant.format("%a, %b %-d %Y at %-I:%M %p %:z").to_string();
    format!("{due}{}", slack_reader_time(instant, &due))
}

pub(crate) fn slack_due(deadline: &Deadline, instant: DateTime<FixedOffset>) -> String {
    let Some(on) = &deadline.due_on else {
        return slack_timed(instant);
    };
    let due = on.display_date();
    match on.cutoff {
        Some(_) => format!("{due}{}", slack_reader_time(instant, &due)),
        None => due,
    }
}

fn message(
    stage: Stage,
    deadline: &Deadline,
    instant: DateTime<FixedOffset>,
    mentions: &str,
    link: &str,
) -> String {
    let title = slack_plain_text(deadline.title.as_deref().unwrap_or("Matter deadline"));
    let authority = slack_plain_text(&deadline.authority.chars().take(300).collect::<String>());
    let due = slack_due(deadline, instant);
    let link = if link.starts_with('/') {
        link.to_owned()
    } else {
        format!("<{link}|Open matter>")
    };
    format!(
        "{mentions}*{}* — {title}\nDue {due}\n{} — {authority}\n{link} · Deadline ID `{}`",
        stage.label(),
        deadline.authority_kind,
        deadline.id
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(deadline: &Deadline, now: DateTime<Utc>) -> Option<Stage> {
        super::stage(deadline, now, &deadline.due_on.as_ref().unwrap().timezone)
    }

    fn message(stage: Stage, deadline: &Deadline, mentions: &str, link: &str) -> String {
        super::message(
            stage,
            deadline,
            due_instant(deadline).unwrap(),
            mentions,
            link,
        )
    }

    fn deadline() -> Deadline {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(),
            "project_id": Uuid::nil(),
            "title": "File response",
            "due_at": "2026-12-07T17:00:00-08:00",
            "due_on": {
                "date": "2026-12-07",
                "timezone": "America/Los_Angeles",
                "cutoff": "17:00:00"
            },
            "authority_kind": "court_order",
            "authority": "Scheduling order, § 3",
            "source": "lawyer",
            "status": "open",
            "calendar_role": "firm",
            "internal_lead_days": 7,
            "inserted_at": "2026-11-01T14:00:00Z",
            "updated_at": "2026-11-01T14:00:00Z",
            "calendar_sequence": 1
        }))
        .unwrap()
    }

    fn at(utc: &str) -> DateTime<Utc> {
        utc.parse().unwrap()
    }

    #[test]
    fn deadline_slack_skips_internal_and_discovery_dates_but_keeps_hearings() {
        let mut deadline = deadline();
        let now = at("2026-12-07T16:00:00Z");
        for (category, expected) in [
            ("internal", None),
            ("tickler", None),
            ("discovery", None),
            ("deposition", None),
            ("trial_day", None),
            ("court", Some(Stage::DueToday)),
            ("hearing", Some(Stage::DueToday)),
        ] {
            deadline.category = Some(category.into());
            assert_eq!(stage(&deadline, now), expected, "{category}");
        }
    }

    #[test]
    fn deadline_slack_uses_the_court_date_and_previous_weekday() {
        let deadline = deadline();
        for (now, expected) in [
            ("2026-11-30T15:59:00Z", None),
            ("2026-11-30T16:00:00Z", Some(Stage::Lead)),
            ("2026-12-04T16:00:00Z", Some(Stage::BusinessDayBefore)),
            ("2026-12-06T16:00:00Z", None),
            ("2026-12-07T16:00:00Z", Some(Stage::DueToday)),
            ("2026-12-08T00:59:00Z", Some(Stage::DueToday)),
            ("2026-12-08T01:00:00Z", Some(Stage::Overdue)),
            ("2026-12-09T01:00:00Z", None),
        ] {
            assert_eq!(stage(&deadline, at(now)), expected, "{now}");
        }
    }

    #[test]
    fn deadline_slack_coalesces_the_lead_and_previous_weekday_and_skips_inactive_dates() {
        let mut deadline = deadline();
        let friday = at("2026-12-04T16:00:00Z");
        deadline.internal_lead_days = Some(3);
        assert_eq!(stage(&deadline, friday), Some(Stage::BusinessDayBefore));
        deadline.calendar_review_pending = true;
        assert_eq!(stage(&deadline, friday), None);
        deadline.calendar_review_pending = false;
        for status in ["complete", "cancelled"] {
            deadline.status = status.into();
            assert_eq!(stage(&deadline, friday), None);
        }
    }

    #[test]
    fn deadline_slack_moves_early_cutoffs_and_preserves_all_day_dates() {
        let mut deadline = deadline();
        deadline.due_on.as_mut().unwrap().cutoff = NaiveTime::from_hms_opt(7, 30, 0);
        assert_eq!(stage(&deadline, at("2026-12-07T14:29:00Z")), None);
        assert_eq!(
            stage(&deadline, at("2026-12-07T14:30:00Z")),
            Some(Stage::DueToday)
        );
        deadline.due_on.as_mut().unwrap().cutoff = None;
        assert_eq!(
            stage(&deadline, at("2026-12-08T07:59:00Z")),
            Some(Stage::DueToday)
        );
        assert_eq!(
            stage(&deadline, at("2026-12-08T08:00:00Z")),
            Some(Stage::Overdue)
        );
        assert!(!message(Stage::DueToday, &deadline, "", "/matter").contains("<!date"));
    }

    #[test]
    fn deadline_slack_uses_the_project_zone_for_timestamp_only_rows() {
        let mut deadline = deadline();
        let zone = deadline.due_on.take().unwrap().timezone;
        deadline.due_at = "2026-12-08T01:00:00Z".into();
        assert_eq!(
            super::stage(&deadline, at("2026-12-07T16:00:00Z"), &zone),
            Some(Stage::DueToday)
        );
    }

    #[test]
    fn deadline_mentions_require_a_future_cutoff_no_more_than_24_hours_away() {
        let now = at("2026-12-01T16:00:00Z");
        for (due, expected) in [
            ("2026-12-01T07:59:59-08:00", false),
            ("2026-12-01T08:00:00-08:00", false),
            ("2026-12-01T08:00:01-08:00", true),
            ("2026-12-02T08:00:00-08:00", true),
            ("2026-12-02T08:00:01-08:00", false),
        ] {
            assert_eq!(due_within_24_hours(now, due.parse().unwrap()), expected);
        }
    }

    #[tokio::test]
    async fn deadline_slack_posts_an_overdue_reminder_once_without_a_mention() {
        use crate::firm_slack::{FirmSlackBots, SharedSlackBot};
        use store::external_identities::{self, ExternalSystem};
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Slack deadline fixture").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CPRIVATE")
                .await
                .unwrap();
            projects::designate_dri(&db, project.id, lawyer_id, projects::DriSide::Lawyer)
                .await
                .unwrap();
            external_identities::link(&db, lawyer_id, ExternalSystem::Slack, "ULAWYER", None)
                .await
                .unwrap();
            let deadline = project_deadlines::create(
                &db,
                &project_deadlines::NewDeadline {
                    project_id: project.id,
                    title: Some("File motion".into()),
                    description: None,
                    due_at: (Utc::now() - chrono::Duration::hours(1)).to_rfc3339(),
                    due_on: None,
                    hearing: None,
                    effort_minutes: None,
                    authority_kind: "court_order".into(),
                    authority: "Scheduling order".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: Some(lawyer_id),
                    calendar_role: "firm".into(),
                    category: Some("court".into()),
                    internal_lead_days: None,
                    client_lead_days: None,
                    replay_key: None,
                    filing: None,
                },
            )
            .await
            .unwrap();
            let mut delivery = Delivery {
                store: db,
                bots: Arc::new(FirmSlackBots::new(Arc::new(cloud::FakeKms::new("test")))),
                portal_origin: Some("https://example.test".into()),
            };
            let request = Reminder {
                project_id: project.id,
                deadline_id: deadline.id,
                revision: deadline.calendar_sequence,
                stage: Stage::Overdue,
            };
            // A Firm without an active Slack credential has no delivery path.
            delivery.send(&request).await.unwrap();

            let slack = Arc::new(workflows::CapturingSlackBot::new());
            delivery.bots = Arc::new(SharedSlackBot(slack.clone()));
            delivery.send(&request).await.unwrap();
            let posted = slack.posted_messages();
            assert!(posted.is_empty(), "court review is pending");

            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE project_deadlines SET calendar_review_pending=false WHERE id=$1")
                .bind(deadline.id)
                .execute(pg.pool())
                .await
                .unwrap();
            delivery.send(&request).await.unwrap();
            delivery.send(&request).await.unwrap();
            let posted = slack.posted_messages();
            assert_eq!(posted.len(), 1);
            assert_eq!(posted[0].0, "CPRIVATE");
            assert!(posted[0].1.starts_with("*Overdue* — File motion"));
            assert!(!posted[0].1.contains("<@"));
            assert_eq!(
                delivery.mentions(slack.as_ref(), &deadline).await.unwrap(),
                "<@ULAWYER> "
            );
            assert!(posted[0]
                .1
                .contains("/deadlines?review=court-dates|Review in Navigator"));

            let cancelled = project_deadlines::cancel(&delivery.store, project.id, deadline.id)
                .await
                .unwrap();
            delivery
                .send(&Reminder {
                    revision: cancelled.calendar_sequence,
                    ..request
                })
                .await
                .unwrap();
            assert_eq!(slack.posted_messages(), posted);
        })
        .await;
    }

    #[test]
    fn review_notice_has_a_button_and_splits_long_digests() {
        let text = format!("{}\n{}", "a".repeat(1800), "b".repeat(1800));
        let url = review_url(Some("https://example.test/"), "example").unwrap();
        assert_eq!(
            url,
            "https://example.test/app/projects/example/deadlines?review=court-dates"
        );
        assert!(review_url(None, "example").is_none());
        assert!(review_url(Some("invalid-origin"), "example").is_none());
        let blocks = review_blocks(&text, Some(&url), None);
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[2]["elements"][0]["type"], "button");
        assert_eq!(blocks[2]["elements"][0]["url"], url);
        assert_eq!(
            blocks[2]["elements"][0]["text"]["text"],
            "Review in Navigator"
        );
    }

    #[test]
    fn deadline_slack_formats_real_mentions_and_escapes_docket_text() {
        let mut deadline = deadline();
        deadline.title = Some("File response <!channel>".into());
        deadline.authority = "Order <@UOTHER>".into();
        let message = message(
            Stage::DueToday,
            &deadline,
            "<@ULAWYER> ",
            "https://example.test/app/projects/example",
        );
        assert!(message.starts_with("<@ULAWYER> *Due today* — File response &lt;!channel&gt;"));
        assert!(message.contains("17:00:00 America/Los_Angeles · Your time <!date^"));
        assert!(message.contains("Order &lt;@UOTHER&gt;"));
        assert!(message.contains("<https://example.test/app/projects/example|Open matter>"));
        assert!(message.contains(&deadline.id.to_string()));
    }

    #[test]
    fn deadline_slack_classifies_authority_lead_and_weekday_edges() {
        let mut row = deadline();
        row.category = None;
        row.calendar_role = "hearing".into();
        assert!(eligible(&row));
        row.calendar_role = "firm".into();
        for kind in ["court_order", "court_rule", "case_law", "statute"] {
            row.authority_kind = kind.into();
            assert!(eligible(&row), "{kind}");
        }
        row.authority_kind = "contract".into();
        assert!(!eligible(&row));

        row = deadline();
        row.internal_lead_days = None;
        assert_eq!(stage(&row, at("2026-11-30T16:00:00Z")), None);
        row.internal_lead_days = Some(-1);
        assert_eq!(stage(&row, at("2026-11-30T16:00:00Z")), None);

        row.due_on.as_mut().unwrap().date = NaiveDate::from_ymd_opt(2026, 12, 6).unwrap();
        row.due_at = "2026-12-07T01:00:00Z".into();
        assert_eq!(
            stage(&row, at("2026-12-04T16:00:00Z")),
            Some(Stage::BusinessDayBefore)
        );
        assert_eq!(stage(&row, at("2026-12-05T16:00:00Z")), None);

        row.due_on = None;
        row.due_at = "not-a-date".into();
        assert!(due_instant(&row).is_none());
        let instant = at("2026-12-08T01:00:00Z").fixed_offset();
        let timed = slack_due(&row, instant);
        assert!(timed.contains("Dec"));
        assert!(timed.contains("<!date^"));

        row = deadline();
        row.title = None;
        row.authority = "x".repeat(301);
        let text = message(Stage::Lead, &row, "", "/matter");
        assert!(text.contains("*Deadline reminder* — Matter deadline"));
        assert!(!text.contains(&"x".repeat(301)));
        assert!(text.matches('x').count() <= 300);

        let reminder = Reminder {
            project_id: Uuid::nil(),
            deadline_id: Uuid::nil(),
            revision: None,
            stage: Stage::Overdue,
        };
        assert_eq!(
            reminder.key(),
            "DeadlineSlackReminder:00000000-0000-0000-0000-000000000000:0:Overdue"
        );
        assert_eq!(Stage::BusinessDayBefore.label(), "Upcoming deadline");
    }

    #[test]
    fn review_links_keep_http_origins_and_split_only_overflow_sections() {
        assert_eq!(
            review_url(Some("http://example.test/old?x=1#frag"), "matter").as_deref(),
            Some("http://example.test/app/projects/matter/deadlines?review=court-dates")
        );
        assert!(review_url(Some("file:///tmp/packet"), "matter").is_none());
        assert_eq!(
            review_blocks("", Some("https://example.test/review"), None).len(),
            1
        );
        assert_eq!(
            review_blocks("\n\n", Some("https://example.test/review"), None).len(),
            1
        );
        let exact = "a".repeat(3_000);
        assert_eq!(
            review_blocks(&exact, Some("https://example.test/review"), None).len(),
            2
        );
        let overflow = "b".repeat(3_001);
        assert_eq!(
            review_blocks(&overflow, Some("https://example.test/review"), None).len(),
            3
        );
        let split = format!("{}\n{}", "a".repeat(2_990), "b".repeat(20));
        let blocks = review_blocks(&split, Some("https://example.test/review"), None);
        assert_eq!(blocks.len(), 3);
        assert!(blocks[0]["text"]["text"].as_str().unwrap().ends_with('a'));
        assert!(blocks[1]["text"]["text"].as_str().unwrap().starts_with('b'));
        let boundary = format!("{}é{}", "c".repeat(2_999), "d".repeat(10));
        assert_eq!(
            review_blocks(&boundary, Some("https://example.test/review"), None).len(),
            3
        );
    }

    #[tokio::test]
    async fn a_review_notice_posts_once_and_plain_text_when_the_origin_is_unusable() {
        let slack = workflows::CapturingSlackBot::new();
        post_review_notice(
            &slack,
            "CPRIVATE",
            "corr-1",
            "File the motion",
            None,
            "example",
            None,
        )
        .await
        .unwrap();
        post_review_notice(
            &slack,
            "CPRIVATE",
            "corr-1",
            "File the motion",
            None,
            "example",
            None,
        )
        .await
        .unwrap();
        let posted = slack.posted_messages();
        assert_eq!(posted.len(), 1);
        assert_eq!(posted[0].1, "File the motion");
    }

    struct ScriptedBots {
        error: Option<LaneError>,
    }

    #[async_trait::async_trait]
    impl ProjectSlackBots for ScriptedBots {
        async fn for_project(
            &self,
            _: &ApplicationStore,
            _: Uuid,
        ) -> Result<Arc<dyn SlackBot>, LaneError> {
            match &self.error {
                Some(LaneError::Store(message)) => Err(LaneError::Store(message.clone())),
                Some(LaneError::ProjectGone(message)) => {
                    Err(LaneError::ProjectGone(message.clone()))
                }
                Some(LaneError::Refused(message)) => Err(LaneError::Refused(message.clone())),
                Some(_) => Err(LaneError::Store("unscripted".into())),
                None => Ok(Arc::new(workflows::CapturingSlackBot::new())),
            }
        }
    }

    /// A closeout-retired Deadline is `cancelled`, so the candidate sweep
    /// selects nothing from it, while a kept Deadline (still `open` after the
    /// close) stays eligible behind the roster filter (ENG-1530 row 4).
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_closeout_leaves_retired_deadlines_out_of_the_sweep_and_keeps_kept_ones() {
        use store::projects::{DeadlineCloseoutDecision, Transition};
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Slack closeout sweep").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CPRIVATE")
                .await
                .unwrap();
            let due = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
            let base = project_deadlines::NewDeadline {
                project_id: project.id,
                title: None,
                description: None,
                due_at: due.clone(),
                due_on: None,
                hearing: None,
                effort_minutes: None,
                authority_kind: "court_order".into(),
                authority: "Scheduling order".into(),
                source: "lawyer".into(),
                source_document_id: None,
                owner_person_id: Some(lawyer_id),
                calendar_role: "firm".into(),
                category: Some("court".into()),
                internal_lead_days: None,
                client_lead_days: None,
                replay_key: None,
                filing: None,
            };
            let mut retire_input = base.clone();
            retire_input.title = Some("Retired at closeout".into());
            let retiring = project_deadlines::create(&db, &retire_input).await.unwrap();
            let mut keep_input = base;
            keep_input.title = Some("Kept obligation".into());
            let keeping = project_deadlines::create(&db, &keep_input).await.unwrap();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query(
                "UPDATE project_deadlines SET calendar_review_pending=false WHERE project_id=$1",
            )
            .bind(project.id)
            .execute(pg.pool())
            .await
            .unwrap();
            assert_eq!(candidates(&db, Utc::now()).await.unwrap().len(), 2);

            // Verified onboarding evidence, so the close is admitted: an
            // onboarding Asset whose envelope ids match (the store test's
            // make_closeable fixture, inlined).
            let envelope = Uuid::now_v7().to_string();
            sqlx::query(
                "INSERT INTO asset \
                 (id, storage_key, content_type, byte_size, sha256_hex, project_id, kind, metadata) \
                 VALUES ($1,'blobs/closeout','application/pdf',1,'closeout',$2,'onboarding',$3)",
            )
            .bind(Uuid::now_v7())
            .bind(project.id)
            .bind(serde_json::json!({
                "docusign_envelope_id": envelope,
                "verified_onboarding_envelope_id": envelope,
            }))
            .execute(pg.pool())
            .await
            .unwrap();

            let closeout_id = Uuid::now_v7();
            let (closed, report) = store::projects::close_with_dispositions(
                &db,
                project.id,
                store::projects::ClosureReason::EngagementCompleted,
                store::projects::CloseoutPlan {
                    closeout_id,
                    closeout_reason: Some("matter closed".into()),
                    actor_person_id: lawyer_id,
                    deadlines: vec![
                        store::projects::CloseoutDeadlineDecision {
                            deadline_id: retiring.id,
                            decision: DeadlineCloseoutDecision::Retire,
                        },
                        store::projects::CloseoutDeadlineDecision {
                            deadline_id: keeping.id,
                            decision: DeadlineCloseoutDecision::Keep,
                        },
                    ],
                    expected_open_task_ids: Vec::new(),
                },
            )
            .await
            .unwrap();
            assert_eq!(closed.status, "closed");
            assert_eq!(report.applied_deadline_receipts.len(), 2);
            // The parent Project is closed, so the roster is empty and the
            // sweep selects nothing — a kept Deadline's reminders stop because
            // the matter closed, not because its row changed (OD-13, decision
            // 3). The kept row itself is still open:
            let after = candidates(&db, Utc::now()).await.unwrap();
            assert!(
                after.is_empty(),
                "a closed Project yields no reminder candidates"
            );
            let open_rows = project_deadlines::open_for_projects(&[project.id])
                .await
                .unwrap();
            assert!(
                !open_rows.iter().any(|row| row.id == retiring.id),
                "a retired Deadline is not open"
            );
            assert!(
                open_rows.iter().any(|row| row.id == keeping.id),
                "a kept Deadline stays open on its row"
            );

            // Reopening the matter re-admits the kept Deadline to the sweep
            // while the retired one stays out — the status rule, not the
            // closeout, is what the sweep reads.
            store::projects::transition_project_attested(
                &db,
                project.id,
                Transition::Reopen,
                None,
                Some(store::projects::ReopenReason::NewMatterEvent),
                None,
                Some(lawyer_id),
            )
            .await
            .unwrap();
            let reopened = candidates(&db, Utc::now()).await.unwrap();
            assert_eq!(
                reopened.iter().map(|r| r.deadline_id).collect::<Vec<_>>(),
                vec![keeping.id],
                "only the kept Deadline returns to the sweep"
            );
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn deadline_slack_selects_one_overdue_court_date_and_stops_the_sweep() {
        use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};

        let dbos = dbos::DBOS::new(workflows::dbos_engine::config(
            "postgres://example.invalid/navigator",
            "deadline-slack-test",
        ));
        let starter = register(
            &dbos,
            ApplicationStore::uninitialized(),
            Arc::new(ScriptedBots { error: None }),
            Some("https://example.test".into()),
        )
        .unwrap();
        let stop = dbos::CancellationToken::new();
        let task = starter(stop.clone());
        tokio::time::sleep(Duration::from_millis(400)).await;
        stop.cancel();
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .unwrap()
            .unwrap();

        with_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, lawyer_id) = seed_firm_with_new_brand(&db, "neon").await;
            let project = seed_project_on_firm(&db, Some(firm_id), "Slack deadline sweep").await;
            projects::set_internal_slack_channel_id(&db, project.id, "CPRIVATE")
                .await
                .unwrap();
            let due = (Utc::now() - chrono::Duration::hours(1)).to_rfc3339();
            let deadline = project_deadlines::create(
                &db,
                &project_deadlines::NewDeadline {
                    project_id: project.id,
                    title: None,
                    description: None,
                    due_at: due.clone(),
                    due_on: None,
                    hearing: None,
                    effort_minutes: None,
                    authority_kind: "court_order".into(),
                    authority: "Scheduling order".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: Some(lawyer_id),
                    calendar_role: "firm".into(),
                    category: Some("court".into()),
                    internal_lead_days: None,
                    client_lead_days: None,
                    replay_key: None,
                    filing: None,
                },
            )
            .await
            .unwrap();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE project_deadlines SET calendar_review_pending=false WHERE id=$1")
                .bind(deadline.id)
                .execute(pg.pool())
                .await
                .unwrap();
            project_deadlines::create(
                &db,
                &project_deadlines::NewDeadline {
                    project_id: project.id,
                    title: Some("Internal only".into()),
                    description: None,
                    due_at: due,
                    due_on: None,
                    hearing: None,
                    effort_minutes: None,
                    authority_kind: "internal".into(),
                    authority: "Chambers".into(),
                    source: "lawyer".into(),
                    source_document_id: None,
                    owner_person_id: None,
                    calendar_role: "firm".into(),
                    category: Some("internal".into()),
                    internal_lead_days: None,
                    client_lead_days: None,
                    replay_key: None,
                    filing: None,
                },
            )
            .await
            .unwrap();
            let selected = candidates(&db, Utc::now()).await.unwrap();
            assert_eq!(selected.len(), 1);
            assert_eq!(selected[0].deadline_id, deadline.id);
            assert_eq!(selected[0].stage, Stage::Overdue);
            assert!(selected[0].key().ends_with(":Overdue"));

            let request = Reminder {
                project_id: project.id,
                deadline_id: deadline.id,
                revision: deadline.calendar_sequence,
                stage: Stage::Overdue,
            };
            let mut delivery = Delivery {
                store: db,
                bots: Arc::new(ScriptedBots {
                    error: Some(LaneError::Store("synthetic outage".into())),
                }),
                portal_origin: None,
            };
            assert!(matches!(
                delivery.send(&request).await,
                Err(ReminderError::Delivery)
            ));
            delivery.bots = Arc::new(ScriptedBots {
                error: Some(LaneError::ProjectGone("gone".into())),
            });
            delivery.send(&request).await.unwrap();
            delivery.bots = Arc::new(ScriptedBots {
                error: Some(LaneError::Refused("refused".into())),
            });
            delivery.send(&request).await.unwrap();
            let mut stale = request.clone();
            stale.revision = Some(i64::MAX);
            delivery.bots = Arc::new(ScriptedBots { error: None });
            delivery.send(&stale).await.unwrap();
            delivery
                .send(&Reminder {
                    project_id: Uuid::nil(),
                    deadline_id: Uuid::nil(),
                    revision: None,
                    stage: Stage::Lead,
                })
                .await
                .unwrap();
        })
        .await;
    }
}
