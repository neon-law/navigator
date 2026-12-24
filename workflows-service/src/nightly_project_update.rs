//! The Nightly Project Update: the parent DAG that walks every Project each
//! night and runs one child DAG per tag.
//!
//! The parent is a DBOS workflow keyed on the UTC date, so a second fire on
//! the same day attaches to the first instead of running again. Every child is
//! a DBOS workflow keyed by tag, UTC date, and Project id, so a
//! failing tag is counted against that Project and tag and the sweep moves on.
//! The tag set is closed ([`Tag`]); see the glossary term for what each child
//! owns.
//!
//! The clock, the Project roster, and every side effect run inside journaled
//! steps. The journal carries Project ids and aggregate counts only; directory
//! emails and Slack identities never leave the child step that uses them.

use std::future::Future;

#[cfg(test)]
use chrono::NaiveDate;
use chrono::{DateTime, Utc};

use serde::{Deserialize, Serialize};
use store::application_store::ApplicationStore;
use store::project_folder_reconcile::NightlyFolderOutcome;
use uuid::Uuid;
use workflows::SlackBotError;

pub(crate) mod calendar;
pub mod membership;
pub mod repository;
pub mod slack;

use cloud::forgejo_governance::UpdateProposal;
use membership::MembershipOutcome;
use repository::RepositoryOutcome;
use slack::SlackOutcome;

use crate::workflow_step_error::WorkflowStepError;

/// A child DAG. The set is closed: a new tag is a glossary change in the same
/// pull request as its child.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Tag {
    Calendar,
    Membership,
    Slack,
    Repository,
}

impl Tag {
    /// Every tag the parent runs, in the order it runs them for one Project.
    pub const ALL: &'static [Tag] = &[Tag::Membership, Tag::Calendar, Tag::Slack, Tag::Repository];

    /// Preserve the journal sequence of the compatibility worker.
    pub const COMPATIBILITY: &'static [Tag] = &[Tag::Membership, Tag::Slack, Tag::Repository];

    /// The tag as the glossary names it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Tag::Calendar => "calendar",
            Tag::Membership => "membership",
            Tag::Slack => "slack",
            Tag::Repository => "repository",
        }
    }

    /// The registered workflow name for this tag's child DAG.
    #[must_use]
    pub const fn service(self) -> &'static str {
        match self {
            Tag::Calendar => "NightlyProjectUpdateCalendar",
            Tag::Membership => "NightlyProjectUpdateMembership",
            Tag::Slack => "NightlyProjectUpdateSlack",
            Tag::Repository => "NightlyProjectUpdateRepository",
        }
    }

    /// Whether the tag runs for a Project in this state. A closed or archived
    /// Project is not updated: `membership` only archives its channel, and it
    /// is never given a repository, canvas, or notice.
    #[must_use]
    pub const fn applies_to(self, open: bool) -> bool {
        match self {
            Tag::Membership => true,
            Tag::Calendar | Tag::Slack | Tag::Repository => open,
        }
    }
}

/// The parent's idempotency key for the UTC day containing `now`.
#[must_use]
pub fn run_key(now: DateTime<Utc>) -> String {
    now.format("%Y-%m-%d").to_string()
}

/// The key of one (Project, tag) child invocation within a run.
#[must_use]
pub fn child_key(ran_on: &str, project_id: Uuid) -> String {
    format!("{ran_on}:{project_id}")
}

#[cfg(test)]
fn parse_run_key(key: &str) -> Result<NaiveDate, WorkflowStepError> {
    NaiveDate::parse_from_str(key, "%Y-%m-%d").map_err(|_| {
        WorkflowStepError::terminal("Nightly Project Update is keyed on its UTC date, YYYY-MM-DD")
    })
}

/// What a child needs to know. Nothing about the Project beyond its id.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct ProjectTagRequest {
    /// The parent's UTC date key.
    pub ran_on: String,
    pub project_id: Uuid,
}

#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct RunRequest {}

/// One Project the parent walks. The journal holds this and nothing more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
pub struct RosterEntry {
    pub project_id: Uuid,
    pub open: bool,
}

/// A child's result, by tag.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub enum TagOutcome {
    Calendar { synced: bool },
    Membership(MembershipOutcome),
    Slack(SlackOutcome),
    Repository(RepositoryOutcome),
}

/// Aggregate counts for one run, safe for the workflow journal.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct NightlyProjectUpdateReport {
    pub projects: usize,
    pub open_projects: usize,
    /// Drive outcomes for the open Project roster. Absent on runs without a folder report.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drive_folders: Option<DriveFolderOutcomes>,
    pub channels: usize,
    pub projects_without_channel: usize,
    pub invited: usize,
    /// People removed from a channel because the Project no longer names them.
    #[serde(default)]
    pub removed: usize,
    pub already_members: usize,
    pub unmatched_assignments: usize,
    /// Channels created for an open Project that had none.
    pub channels_created: usize,
    /// Channels adopted, or swapped in for a deleted one.
    pub channels_repaired: usize,
    /// Channels of a closed or archived Project archived this run.
    #[serde(default)]
    pub channels_archived: usize,
    /// Channels of a reopened Project unarchived this run.
    #[serde(default)]
    pub channels_unarchived: usize,
    /// Internal channel canvases created for an open Project that had none.
    pub canvases_created: usize,
    /// Internal channel canvases edited in place.
    pub canvases_edited: usize,
    /// Daily updates posted to an internal channel.
    pub notices_posted: usize,
    /// Repositories created or adopted for an open Project.
    pub repositories_synced: usize,
    /// Open Projects whose `navigator.yaml` pins the running release or a
    /// newer one.
    pub pins_current: usize,
    /// Open Projects whose `navigator.yaml` pins an older release than the
    /// one running. On Forgejo each also gets an update pull request.
    pub pins_stale: usize,
    /// Open Projects whose `navigator.yaml` is missing, unparsable, or pins
    /// something that is not a release version.
    pub pins_unreadable: usize,
    /// Forgejo repositories whose governance had drifted and was repaired.
    #[serde(default)]
    pub governance_repaired: usize,
    /// Version update pull requests opened this run, with squash auto-merge.
    #[serde(default)]
    pub update_prs_opened: usize,
    /// Version update pull requests from an earlier run still open.
    #[serde(default)]
    pub update_prs_pending: usize,
    /// Stale pins whose release's update pull request was closed unmerged
    /// or already merged; none is reopened.
    #[serde(default)]
    pub update_prs_declined: usize,
    /// Projects whose `membership` child failed this run.
    pub membership_failures: usize,
    /// Projects whose `slack` child failed this run.
    pub slack_failures: usize,
    /// Projects whose `repository` child failed this run.
    pub repository_failures: usize,
    #[serde(default)]
    pub calendar_failures: usize,
    #[serde(default)]
    pub calendars_synced: usize,
    /// Projects with at least one failed child (or canvas) this run.
    #[serde(default)]
    pub failed_projects: usize,
    /// Failures grouped by tag and bounded cause, in first-seen order, so one
    /// cause repeated for every Project (a Slack token missing a scope) reads
    /// as one line with a count instead of only a tally.
    #[serde(default)]
    pub failure_causes: Vec<FailureCause>,
}

/// Counts from the Drive step journal, without folder names or provider details.
#[derive(Debug, Default, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct DriveFolderOutcomes {
    pub verified: usize,
    pub skipped: usize,
    pub blocked: usize,
    pub failed: usize,
}

impl FromIterator<NightlyFolderOutcome> for DriveFolderOutcomes {
    fn from_iter<T: IntoIterator<Item = NightlyFolderOutcome>>(outcomes: T) -> Self {
        let mut counts = Self::default();
        for outcome in outcomes {
            match outcome {
                NightlyFolderOutcome::Verified => counts.verified += 1,
                NightlyFolderOutcome::Skipped => counts.skipped += 1,
                NightlyFolderOutcome::Blocked => counts.blocked += 1,
                NightlyFolderOutcome::Failed => counts.failed += 1,
            }
        }
        counts
    }
}

/// Failures of one tag that share a bounded cause.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct FailureCause {
    pub tag: String,
    /// A bounded code from [`failure_reason`]; also the metric's `error.type`.
    pub reason: String,
    pub count: usize,
    /// The first message seen for this cause, capped at 300 characters.
    /// Reported errors omit addresses.
    pub example: String,
}

/// Classify a child failure into a bounded cause code. Metric labels take the
/// code, never the message, so a new message cannot add a series.
#[must_use]
pub fn failure_reason(message: &str) -> &'static str {
    if message.contains("channel name is taken") {
        "slack_name_taken"
    } else if message.contains("missing_scope") {
        "slack_missing_scope"
    } else if message.contains("channel_not_found") || message.contains("not_in_channel") {
        "slack_channel_not_found"
    } else if message.contains("rate limited") || message.contains("ratelimited") {
        "slack_rate_limited"
    } else if message.contains("Slack") {
        "slack_other"
    } else {
        "other"
    }
}

/// The bounded cause for a canvas that failed inside an otherwise good
/// `slack` child.
const CANVAS_FAILED: &str = "slack_canvas_failed";

impl NightlyProjectUpdateReport {
    /// Child failures across every tag, canvases included.
    #[must_use]
    pub fn failures(&self) -> usize {
        self.membership_failures
            + self.slack_failures
            + self.repository_failures
            + self.calendar_failures
    }

    /// The metric shape: `(stage, error_type, count)` per cause.
    #[must_use]
    pub fn failure_counts(&self) -> Vec<(&str, &str, u64)> {
        self.failure_causes
            .iter()
            .map(|cause| {
                (
                    cause.tag.as_str(),
                    cause.reason.as_str(),
                    u64::try_from(cause.count).unwrap_or(u64::MAX),
                )
            })
            .collect()
    }

    fn note_cause(&mut self, tag: Tag, reason: &str, count: usize, example: &str) {
        if let Some(cause) = self
            .failure_causes
            .iter_mut()
            .find(|cause| cause.tag == tag.name() && cause.reason == reason)
        {
            cause.count += count;
            return;
        }
        self.failure_causes.push(FailureCause {
            tag: tag.name().to_string(),
            reason: reason.to_string(),
            count,
            example: example.chars().take(300).collect(),
        });
    }

    fn absorb(&mut self, outcome: TagOutcome) {
        match outcome {
            TagOutcome::Calendar { synced } => self.calendars_synced += usize::from(synced),
            TagOutcome::Membership(m) => {
                self.channels += m.channels;
                self.projects_without_channel += m.projects_without_channel;
                self.invited += m.invited;
                self.removed += m.removed;
                self.already_members += m.already_members;
                self.unmatched_assignments += m.unmatched_assignments;
                self.channels_created += m.channels_created;
                self.channels_repaired += m.channels_repaired;
                self.channels_archived += m.channels_archived;
                self.channels_unarchived += m.channels_unarchived;
            }
            TagOutcome::Slack(o) => {
                self.canvases_created += o.canvases_created;
                self.canvases_edited += o.canvases_edited;
                self.notices_posted += o.notices_posted;
                self.slack_failures += o.canvas_failures + usize::from(o.description_failed);
                if o.description_failed {
                    self.note_cause(
                        Tag::Slack,
                        "slack_channel_description_failed",
                        1,
                        "the internal channel description could not be synced",
                    );
                }
                if o.canvas_failures > 0 {
                    self.note_cause(
                        Tag::Slack,
                        CANVAS_FAILED,
                        o.canvas_failures,
                        "the internal channel canvas could not be written",
                    );
                }
            }
            TagOutcome::Repository(r) => {
                self.repositories_synced += r.synced;
                match r.pin {
                    Some(rules::project_manifest::PinStatus::Current) => self.pins_current += 1,
                    Some(rules::project_manifest::PinStatus::Stale) => self.pins_stale += 1,
                    Some(rules::project_manifest::PinStatus::Unreadable) => {
                        self.pins_unreadable += 1;
                    }
                    None => {}
                }
                self.governance_repaired += usize::from(r.governance_repaired > 0);
                match r.update {
                    Some(UpdateProposal::Opened) => self.update_prs_opened += 1,
                    Some(UpdateProposal::Pending) => self.update_prs_pending += 1,
                    Some(UpdateProposal::Declined) => self.update_prs_declined += 1,
                    None => {}
                }
            }
        }
    }

    fn fail(&mut self, tag: Tag, message: &str) {
        self.note_cause(tag, failure_reason(message), 1, message);
        match tag {
            Tag::Calendar => self.calendar_failures += 1,
            Tag::Membership => self.membership_failures += 1,
            Tag::Slack => self.slack_failures += 1,
            Tag::Repository => self.repository_failures += 1,
        }
    }
}

/// Run every applicable tag for every Project. `call` runs one child; its
/// failure is counted against the tag and never stops another tag or Project.
pub async fn sweep<F, Fut>(roster: &[RosterEntry], call: F) -> NightlyProjectUpdateReport
where
    F: FnMut(Tag, Uuid) -> Fut,
    Fut: Future<Output = Result<TagOutcome, String>>,
{
    sweep_tags(roster, Tag::COMPATIBILITY, call).await
}

pub(crate) async fn sweep_tags<F, Fut>(
    roster: &[RosterEntry],
    tags: &[Tag],
    mut call: F,
) -> NightlyProjectUpdateReport
where
    F: FnMut(Tag, Uuid) -> Fut,
    Fut: Future<Output = Result<TagOutcome, String>>,
{
    let mut report = NightlyProjectUpdateReport {
        projects: roster.len(),
        open_projects: roster.iter().filter(|entry| entry.open).count(),
        ..Default::default()
    };
    for entry in roster {
        let failures_before = report.failures();
        for tag in tags
            .iter()
            .copied()
            .filter(|tag| tag.applies_to(entry.open))
        {
            match call(tag, entry.project_id).await {
                Ok(outcome) => report.absorb(outcome),
                Err(error) => {
                    tracing::error!(
                        project_id = %entry.project_id,
                        tag = tag.name(),
                        reason = failure_reason(&error),
                        %error,
                        "Nightly Project Update child failed"
                    );
                    report.fail(tag, &error);
                }
            }
        }
        report.failed_projects += usize::from(report.failures() > failures_before);
    }
    report
}

pub(crate) async fn discover_roster(
    application_store: &ApplicationStore,
) -> Result<Vec<RosterEntry>, WorkflowStepError> {
    Ok(store::projects::all(application_store)
        .await
        .map_err(WorkflowStepError::retryable)?
        .into_iter()
        .map(|project| RosterEntry {
            project_id: project.id,
            open: project.status == "open",
        })
        .collect())
}

pub(crate) fn slack_error(error: SlackBotError) -> WorkflowStepError {
    match error {
        SlackBotError::Api(code) => WorkflowStepError::terminal(format!(
            "Slack rejected the Nightly Project Update: {code}"
        )),
        error @ SlackBotError::MissingScope { .. } => WorkflowStepError::terminal(format!(
            "Slack rejected the Nightly Project Update: {error}"
        )),
        SlackBotError::HttpStatus(status) => WorkflowStepError::terminal(format!(
            "Slack rejected the Nightly Project Update with HTTP {status}"
        )),
        SlackBotError::Transport(_) => WorkflowStepError::retryable(SlackBotError::Transport(
            "Slack request failed".to_string(),
        )),
        SlackBotError::RetryableHttpStatus(status) => {
            WorkflowStepError::retryable(SlackBotError::RetryableHttpStatus(status))
        }
        SlackBotError::RateLimited {
            retry_after_seconds,
        } => WorkflowStepError::retryable(SlackBotError::RateLimited {
            retry_after_seconds,
        }),
        SlackBotError::IncompleteResponse => {
            WorkflowStepError::retryable(SlackBotError::IncompleteResponse)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn at(date: &str, time: &str) -> DateTime<Utc> {
        format!("{date}T{time}Z").parse().expect("timestamp")
    }

    #[test]
    fn the_parent_key_is_the_utc_date() {
        assert_eq!(run_key(at("2026-10-05", "05:55:00")), "2026-10-05");
        assert_eq!(
            run_key(at("2026-10-05", "05:55:00")),
            run_key(at("2026-10-05", "23:59:59")),
            "a second fire the same UTC day keys to the same invocation"
        );
        assert_ne!(
            run_key(at("2026-10-05", "23:59:59")),
            run_key(at("2026-10-06", "00:00:00"))
        );
    }

    #[test]
    fn only_a_utc_date_is_a_valid_parent_key() {
        assert!(parse_run_key("2026-10-05").is_ok());
        for bad in ["", "today", "2026-13-01", "2026-10-05T05:55:00Z"] {
            assert!(parse_run_key(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_child_key_names_the_day_and_the_project() {
        let id = Uuid::nil();
        assert_eq!(
            child_key("2026-10-05", id),
            "2026-10-05:00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(child_key("2026-10-05", id), child_key("2026-10-05", id));
    }

    fn entry(open: bool) -> RosterEntry {
        RosterEntry {
            project_id: Uuid::new_v4(),
            open,
        }
    }

    #[tokio::test]
    async fn one_tag_failure_is_counted_and_the_other_tags_still_run() {
        let roster = [entry(true), entry(true)];
        let failing = roster[0].project_id;
        let ran = RefCell::new(Vec::new());
        let report = sweep(&roster, |tag, id| {
            ran.borrow_mut().push((id, tag));
            async move {
                match tag {
                    Tag::Membership if id == failing => Err("Slack down".to_owned()),
                    Tag::Calendar => Ok(TagOutcome::Calendar { synced: true }),
                    Tag::Membership => Ok(TagOutcome::Membership(MembershipOutcome {
                        channels: 1,
                        invited: 2,
                        ..Default::default()
                    })),
                    Tag::Slack => Ok(TagOutcome::Slack(SlackOutcome {
                        notices_posted: 1,
                        ..Default::default()
                    })),
                    Tag::Repository => Ok(TagOutcome::Repository(RepositoryOutcome {
                        synced: 1,
                        ..Default::default()
                    })),
                }
            }
        })
        .await;

        assert_eq!(report.membership_failures, 1);
        assert_eq!(report.failed_projects, 1);
        assert_eq!(report.failure_causes.len(), 1);
        assert_eq!(report.failure_causes[0].example, "Slack down");
        assert_eq!((report.slack_failures, report.repository_failures), (0, 0));
        assert_eq!(
            report.notices_posted, 2,
            "the slack tag ran for both Projects"
        );
        assert_eq!(report.channels, 1, "the other Project's membership counted");
        assert_eq!(report.invited, 2);
        assert_eq!(
            report.repositories_synced, 2,
            "the failing Project's repository tag still ran"
        );
        assert_eq!(ran.borrow().len(), 6, "every tag ran for every Project");
    }

    #[tokio::test]
    async fn each_update_proposal_outcome_is_counted_separately() {
        let proposals = [
            Some(UpdateProposal::Opened),
            Some(UpdateProposal::Pending),
            Some(UpdateProposal::Declined),
            None,
        ];
        let roster: Vec<RosterEntry> = proposals.iter().map(|_| entry(true)).collect();
        let by_project: Vec<(Uuid, Option<UpdateProposal>)> = roster
            .iter()
            .map(|entry| entry.project_id)
            .zip(proposals)
            .collect();
        let by_project = &by_project;
        let report = sweep(&roster, |tag, id| async move {
            match tag {
                Tag::Calendar => Ok(TagOutcome::Calendar { synced: true }),
                Tag::Membership => Ok(TagOutcome::Membership(MembershipOutcome::default())),
                Tag::Slack => Ok(TagOutcome::Slack(SlackOutcome::default())),
                Tag::Repository => Ok(TagOutcome::Repository(RepositoryOutcome {
                    pin: Some(rules::project_manifest::PinStatus::Stale),
                    update: by_project
                        .iter()
                        .find(|(project_id, _)| *project_id == id)
                        .and_then(|(_, update)| *update),
                    ..Default::default()
                })),
            }
        })
        .await;
        assert_eq!(
            (
                report.update_prs_opened,
                report.update_prs_pending,
                report.update_prs_declined,
                report.pins_stale,
            ),
            (1, 1, 1, 4)
        );
    }

    #[tokio::test]
    async fn a_failing_repository_does_not_stop_the_next_project() {
        let roster = [entry(true), entry(true)];
        let failing = roster[0].project_id;
        let report = sweep(&roster, |tag, id| async move {
            match tag {
                Tag::Repository if id == failing => Err("forge down".to_owned()),
                Tag::Calendar => Ok(TagOutcome::Calendar { synced: true }),
                Tag::Membership => Ok(TagOutcome::Membership(MembershipOutcome::default())),
                Tag::Slack => Ok(TagOutcome::Slack(SlackOutcome::default())),
                Tag::Repository => Ok(TagOutcome::Repository(RepositoryOutcome {
                    synced: 1,
                    ..Default::default()
                })),
            }
        })
        .await;
        assert_eq!(report.repository_failures, 1);
        assert_eq!(report.repositories_synced, 1);
        assert_eq!(report.membership_failures, 0);
    }

    #[tokio::test]
    async fn a_failing_canvas_is_counted_and_the_sweep_continues() {
        let roster = [entry(true), entry(true)];
        let failing = roster[0].project_id;
        let report = sweep(&roster, |tag, id| async move {
            match tag {
                Tag::Slack if id == failing => Err("missing_scope".to_owned()),
                Tag::Calendar => Ok(TagOutcome::Calendar { synced: true }),
                Tag::Membership => Ok(TagOutcome::Membership(MembershipOutcome::default())),
                Tag::Slack => Ok(TagOutcome::Slack(SlackOutcome {
                    canvases_edited: 1,
                    notices_posted: 1,
                    ..Default::default()
                })),
                Tag::Repository => Ok(TagOutcome::Repository(RepositoryOutcome {
                    synced: 1,
                    ..Default::default()
                })),
            }
        })
        .await;
        assert_eq!(report.slack_failures, 1);
        assert_eq!((report.canvases_edited, report.notices_posted), (1, 1));
        assert_eq!(report.repositories_synced, 2, "repository still ran");
    }

    #[tokio::test]
    async fn calendar_failure_still_posts_the_open_project_notice() {
        let roster = [entry(true), entry(false)];
        let mut calls = Vec::new();
        let report = sweep_tags(&roster, Tag::ALL, |tag, id| {
            calls.push((id, tag));
            std::future::ready(match tag {
                Tag::Calendar => Err("calendar provider unavailable".into()),
                Tag::Membership => Ok(TagOutcome::Membership(MembershipOutcome::default())),
                Tag::Slack => Ok(TagOutcome::Slack(SlackOutcome {
                    notices_posted: 1,
                    ..Default::default()
                })),
                Tag::Repository => Ok(TagOutcome::Repository(RepositoryOutcome::default())),
            })
        })
        .await;
        assert_eq!(
            (
                report.calendar_failures,
                report.failed_projects,
                report.notices_posted
            ),
            (1, 1, 1)
        );
        assert_eq!(
            calls
                .iter()
                .filter(|(_, tag)| *tag == Tag::Calendar)
                .count(),
            1
        );
        assert!(calls.contains(&(roster[0].project_id, Tag::Calendar)));
    }

    #[tokio::test]
    async fn a_closed_project_runs_membership_only() {
        let roster = [entry(false)];
        let ran = RefCell::new(Vec::new());
        let report = sweep(&roster, |tag, _| {
            ran.borrow_mut().push(tag);
            async move { Ok(TagOutcome::Membership(MembershipOutcome::default())) }
        })
        .await;
        assert_eq!(*ran.borrow(), [Tag::Membership]);
        assert_eq!((report.projects, report.open_projects), (1, 0));
    }

    #[tokio::test]
    async fn the_aggregate_counts_pins_by_status_and_carries_no_repository_url() {
        use rules::project_manifest::PinStatus;
        let roster = [entry(true), entry(true), entry(true)];
        let statuses = [PinStatus::Current, PinStatus::Stale, PinStatus::Unreadable];
        let updates = [None, Some(UpdateProposal::Opened), None];
        let report = sweep(&roster, |tag, id| async move {
            match tag {
                Tag::Calendar => Ok(TagOutcome::Calendar { synced: true }),
                Tag::Membership => Ok(TagOutcome::Membership(MembershipOutcome::default())),
                Tag::Slack => Ok(TagOutcome::Slack(SlackOutcome::default())),
                Tag::Repository => {
                    let index = roster
                        .iter()
                        .position(|entry| entry.project_id == id)
                        .unwrap();
                    Ok(TagOutcome::Repository(RepositoryOutcome {
                        synced: 0,
                        pin: Some(statuses[index]),
                        pinned_version: Some("26.9.13".to_string()),
                        runtime_version: Some("26.10.4".to_string()),
                        governance_repaired: index * 3,
                        update: updates[index],
                    }))
                }
            }
        })
        .await;
        assert_eq!(
            (
                report.pins_current,
                report.pins_stale,
                report.pins_unreadable
            ),
            (1, 1, 1)
        );
        assert_eq!(
            (report.update_prs_opened, report.governance_repaired),
            (1, 2),
            "repositories repaired, not controls"
        );
        let json = serde_json::to_string(&report).unwrap();
        assert!(!json.contains("https://"));
        assert!(
            !json.contains("26.9.13"),
            "the aggregate carries counts, not versions"
        );
    }

    #[test]
    fn every_tag_has_a_distinct_glossary_name_and_service() {
        let mut names: Vec<_> = Tag::ALL.iter().map(|tag| tag.name()).collect();
        let mut services: Vec<_> = Tag::ALL.iter().map(|tag| tag.service()).collect();
        names.sort_unstable();
        services.sort_unstable();
        names.dedup();
        services.dedup();
        assert_eq!(names.len(), Tag::ALL.len());
        assert_eq!(services.len(), Tag::ALL.len());
    }

    #[test]
    fn tag_order_preserves_the_parent_journal_sequence() {
        assert_eq!(
            Tag::COMPATIBILITY,
            &[Tag::Membership, Tag::Slack, Tag::Repository]
        );
    }

    #[test]
    fn the_trigger_runs_on_eastern_weeknights_at_the_existing_utc_hour() {
        let manifest: serde_yaml::Value = serde_yaml::from_str(include_str!(
            "../../examples/deploy/k8s/exports/cron-nightly-project-update-trigger.yaml"
        ))
        .unwrap();
        assert_eq!(manifest["spec"]["schedule"].as_str(), Some("33 3 * * 2-6"));
        assert_eq!(manifest["spec"]["timeZone"].as_str(), Some("Etc/UTC"));
        assert_eq!(
            manifest["metadata"]["name"].as_str(),
            Some("nightly-project-update-trigger")
        );
    }

    #[tokio::test]
    async fn every_project_folder_is_visited_after_a_blocked_outcome() {
        use store::project_folder_reconcile::visit_nightly_roster;
        let ids = [
            Uuid::now_v7(),
            Uuid::now_v7(),
            Uuid::now_v7(),
            Uuid::now_v7(),
        ];
        let visited = std::sync::Mutex::new(Vec::new());
        let outcomes = visit_nightly_roster(ids, |id| {
            visited.lock().unwrap().push(id);
            std::future::ready(Ok::<_, std::convert::Infallible>(if id == ids[0] {
                NightlyFolderOutcome::Blocked
            } else if id == ids[1] {
                NightlyFolderOutcome::Failed
            } else if id == ids[2] {
                NightlyFolderOutcome::Skipped
            } else {
                NightlyFolderOutcome::Verified
            }))
        })
        .await
        .unwrap();
        assert_eq!(*visited.lock().unwrap(), ids);
        assert_eq!(
            outcomes.into_iter().collect::<DriveFolderOutcomes>(),
            DriveFolderOutcomes {
                verified: 1,
                skipped: 1,
                blocked: 1,
                failed: 1
            }
        );
    }

    #[tokio::test]
    async fn repeated_failures_are_aggregated_by_cause() {
        let logs = crate::test_logs::capture();
        let roster: Vec<_> = (0..22).map(|_| entry(true)).collect();
        let healthy = roster[0].project_id;
        let report = sweep(&roster, |tag, id| async move {
            match tag {
                Tag::Membership if id != healthy => Err(
                    "Slack channel name is taken by a channel this bot cannot see; invite the bot to that private channel or archive it".to_owned(),
                ),
                Tag::Calendar => Ok(TagOutcome::Calendar { synced: true }),
                Tag::Membership => Ok(TagOutcome::Membership(MembershipOutcome::default())),
                Tag::Slack if id == healthy => Ok(TagOutcome::Slack(SlackOutcome {
                    canvas_failures: 1,
                    ..Default::default()
                })),
                Tag::Slack => Ok(TagOutcome::Slack(SlackOutcome::default())),
                Tag::Repository => Ok(TagOutcome::Repository(RepositoryOutcome::default())),
            }
        })
        .await;

        assert_eq!((report.failures(), report.failed_projects), (22, 22));
        assert_eq!(
            report.failure_counts(),
            [
                ("slack", "slack_canvas_failed", 1),
                ("membership", "slack_name_taken", 21)
            ]
        );
        let logs = logs.text();
        let failed = logs.lines().filter(|line| {
            line.contains("Nightly Project Update child failed")
                && line.contains("reason=\"slack_name_taken\"")
        });
        assert_eq!(failed.count(), 21);
    }

    #[test]
    fn the_dash0_check_rules_read_the_metrics_the_worker_exports() {
        let rules: serde_yaml::Value = serde_yaml::from_str(include_str!(
            "../../examples/deploy/k8s/observability/dash0-check-rules.yaml"
        ))
        .unwrap();
        let groups = rules["spec"]["groups"].as_sequence().unwrap();
        let expr = |alert: &str| {
            groups
                .iter()
                .flat_map(|group| group["rules"].as_sequence().unwrap())
                .find(|rule| rule["alert"].as_str() == Some(alert))
                .and_then(|rule| rule["expr"].as_str())
                .unwrap_or_else(|| panic!("{alert} is declared"))
                .to_string()
        };
        assert!(
            expr("NightlyProjectUpdateChildrenFailed").contains(&format!(
                "otel_metric_name=\"{}\"",
                telemetry::NIGHTLY_PROJECT_UPDATE_CHILD_FAILED
            ))
        );
        assert!(expr("NightlyProjectUpdateMissed").contains(&format!(
            "otel_metric_name=\"{}\"",
            telemetry::NIGHTLY_PROJECT_UPDATE_RUN
        )));
        assert!(
            groups
                .iter()
                .all(|group| group["rules"].as_sequence().unwrap().len() == 1),
            "one rule per group, so each loads as a Terraform dash0_check_rule"
        );
    }

    #[test]
    fn failure_reasons_are_bounded_codes() {
        for (message, reason) in [
            (
                "Slack channel name is taken by a channel this bot cannot see",
                "slack_name_taken",
            ),
            (
                "Slack API rejected conversations.list: missing_scope (needed: groups:read; provided: chat:write)",
                "slack_missing_scope",
            ),
            (
                "Slack API rejected the request: channel_not_found",
                "slack_channel_not_found",
            ),
            (
                "Slack API rejected the request: not_in_channel",
                "slack_channel_not_found",
            ),
            ("Slack API rate limited the request", "slack_rate_limited"),
            (
                "Slack rejected the Nightly Project Update with HTTP 500",
                "slack_other",
            ),
            ("forge down", "other"),
        ] {
            assert_eq!(failure_reason(message), reason, "{message}");
        }
    }

    #[test]
    fn slack_errors_preserve_retryability_and_hide_transport_details() {
        for error in [
            SlackBotError::Api("not_in_channel".to_string()),
            SlackBotError::HttpStatus(403),
            SlackBotError::Transport("contains private request detail".to_string()),
            SlackBotError::RetryableHttpStatus(503),
            SlackBotError::RateLimited {
                retry_after_seconds: Some(20),
            },
            SlackBotError::IncompleteResponse,
        ] {
            let terminal = matches!(error, SlackBotError::Api(_) | SlackBotError::HttpStatus(_));
            let classified = slack_error(error);
            assert_eq!(
                matches!(classified, WorkflowStepError::Terminal(_)),
                terminal
            );
            let rendered = format!("{classified:?}");
            assert!(!rendered.contains("private request detail"));
            assert!(!rendered.contains("private@example.com"));
        }
    }

    #[test]
    fn a_missing_scope_reaches_the_log_with_the_scope_slack_needed() {
        let rendered = format!(
            "{:?}",
            slack_error(SlackBotError::MissingScope {
                method: "conversations.members".to_string(),
                needed: "groups:read".to_string(),
                provided: "chat:write".to_string(),
            })
        );
        assert!(rendered.contains("conversations.members"), "{rendered}");
        assert!(rendered.contains("needed: groups:read"), "{rendered}");
        assert!(rendered.contains("provided: chat:write"), "{rendered}");
    }

    #[test]
    fn the_report_is_the_only_journal_payload_and_carries_no_directory_data() {
        let json = serde_json::to_string(&NightlyProjectUpdateReport::default()).unwrap();
        assert!(!json.contains('@'));
        let roster = serde_json::to_string(&entry(true)).unwrap();
        assert!(roster.contains("project_id") && roster.contains("open"));
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&roster)
                .unwrap()
                .as_object()
                .unwrap()
                .len(),
            2,
            "the roster journals an id and a flag, nothing else"
        );
    }

    #[tokio::test]
    async fn an_unsynced_channel_description_is_named_as_its_own_cause() {
        let roster = [entry(true)];
        let report = sweep(&roster, |tag, _| async move {
            Ok(match tag {
                Tag::Slack => TagOutcome::Slack(SlackOutcome {
                    description_failed: true,
                    canvas_failures: 2,
                    ..Default::default()
                }),
                Tag::Calendar => TagOutcome::Calendar { synced: false },
                Tag::Membership => TagOutcome::Membership(MembershipOutcome::default()),
                Tag::Repository => TagOutcome::Repository(RepositoryOutcome::default()),
            })
        })
        .await;
        assert_eq!(report.slack_failures, 3);
        assert_eq!((report.calendars_synced, report.failed_projects), (0, 1));
        let causes: Vec<_> = report
            .failure_causes
            .iter()
            .map(|cause| (cause.reason.as_str(), cause.count))
            .collect();
        assert_eq!(causes[0], ("slack_channel_description_failed", 1));
        assert_eq!(causes[1].1, 2);
    }
}
