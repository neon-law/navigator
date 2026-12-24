//! The `Heartbeat` workflow's data: the report its `beat` step checkpoints and
//! the one-line ops notice its `notify` step posts. The workflow itself is
//! `dbos_engine::heartbeat`, behind the `dbos` feature.

use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};

/// A Kubernetes `CronJob` whose only work is to submit one DBOS workflow.
#[derive(Debug, Clone, Copy)]
pub struct ScheduledTrigger {
    pub cron_name: &'static str,
    /// The DBOS workflow the trigger submits.
    pub workflow: &'static str,
    /// How the ops notice names it.
    pub label: &'static str,
    /// The longest time between successful runs before the notice reports it.
    pub overdue_after: TimeDelta,
}

/// Every trigger the deployment ships. The workflow history answers for all of
/// them, so a trigger that never reaches the engine is reported too.
pub const SCHEDULED_TRIGGERS: &[ScheduledTrigger] = &[
    ScheduledTrigger {
        cron_name: "nightly-project-update-trigger",
        workflow: "NightlyProjectUpdate",
        label: "Nightly Project Update",
        // Saturday's run to Tuesday's is 72 hours; allow four more to finish.
        overdue_after: TimeDelta::hours(76),
    },
    ScheduledTrigger {
        cron_name: "youtube-comments-poll-trigger",
        workflow: "YoutubeCommentsPoller",
        label: "YouTube comments poll",
        // Four of its 15-minute intervals.
        overdue_after: TimeDelta::hours(1),
    },
];

/// The notice's problem for `trigger`, or `None` while it is on time.
#[must_use]
pub fn overdue(
    trigger: &ScheduledTrigger,
    last_success: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<String> {
    match last_success {
        Some(at) if now - at <= trigger.overdue_after => None,
        Some(at) => Some(format!(
            "{} last succeeded {}",
            trigger.label,
            at.format("%Y-%m-%d %H:%M UTC")
        )),
        None => Some(format!("{} has no successful run on record", trigger.label)),
    }
}

/// The checkpointed result of the `beat` step, carried into the Slack notice.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct HeartbeatReport {
    /// The DBOS workflow id of this run, `Heartbeat-<UTC date>T<hour>`: the
    /// operator's handle into the `dbos.workflow_status` row.
    pub invocation_id: String,
    /// Wall-clock instant the `beat` step executed, captured inside the
    /// checkpointed step so a replay re-uses it rather than re-reading the
    /// clock.
    pub beat_at: DateTime<Utc>,
    /// Scheduled triggers that are overdue, or could not be checked.
    #[serde(default)]
    pub problems: Vec<String>,
}

/// The one-line Slack notice for a completed heartbeat: a heart glyph, the
/// liveness assertion, and the checkpointed beat instant. The assertion is
/// engine liveness only ("Durable execution OK") — it never claims any backup
/// or data write succeeded. An overdue scheduled trigger adds a warning line.
#[must_use]
pub fn heartbeat_message(report: &HeartbeatReport) -> String {
    let beat = report.beat_at.format("%Y-%m-%d %H:%M UTC");
    let mut message = format!("💓 Durable execution OK — heartbeat {beat}");
    if !report.problems.is_empty() {
        message.push_str("\n⚠️ Scheduled triggers need attention: ");
        message.push_str(&report.problems.join("; "));
    }
    message
}

#[cfg(test)]
mod tests {
    use super::{heartbeat_message, overdue, HeartbeatReport, SCHEDULED_TRIGGERS};
    use chrono::{TimeDelta, TimeZone, Utc};

    fn sample_report() -> HeartbeatReport {
        HeartbeatReport {
            invocation_id: "inv_abc123".into(),
            beat_at: Utc.with_ymd_and_hms(2026, 6, 12, 18, 0, 0).unwrap(),
            problems: Vec::new(),
        }
    }

    #[test]
    fn heartbeat_message_is_one_line_with_heart_and_liveness() {
        let msg = heartbeat_message(&sample_report());
        assert_eq!(
            msg,
            "💓 Durable execution OK — heartbeat 2026-06-12 18:00 UTC"
        );
        // One line: no embedded newline a chat client would split on.
        assert!(
            !msg.contains('\n'),
            "heartbeat notice must be a single line: {msg}"
        );
        // It carries the heart glyph and asserts only engine liveness.
        assert!(msg.starts_with('💓'));
        assert!(msg.contains("Durable execution OK"));
    }

    #[test]
    fn an_overdue_trigger_adds_a_warning_line() {
        let mut report = sample_report();
        report.problems = vec!["A is late".into(), "B is late".into()];
        let msg = heartbeat_message(&report);
        assert_eq!(
            msg.lines().nth(1),
            Some("⚠️ Scheduled triggers need attention: A is late; B is late")
        );
    }

    #[test]
    fn a_trigger_is_overdue_only_past_its_own_limit() {
        let now = Utc.with_ymd_and_hms(2026, 12, 24, 12, 0, 0).unwrap();
        for trigger in SCHEDULED_TRIGGERS {
            let limit = now - trigger.overdue_after;
            assert_eq!(overdue(trigger, Some(limit), now), None);
            let late = overdue(trigger, Some(limit - TimeDelta::minutes(1)), now).unwrap();
            assert!(late.starts_with(trigger.label), "{late}");
            assert!(overdue(trigger, None, now)
                .unwrap()
                .contains("no successful run"));
        }
    }

    #[test]
    fn every_shipped_cronjob_is_watched() {
        let shipped = include_str!("../../examples/deploy/k8s/exports/kustomization.yaml")
            .lines()
            .filter_map(|line| line.trim().strip_prefix("- cron-")?.strip_suffix(".yaml"))
            .collect::<Vec<_>>();
        let watched = SCHEDULED_TRIGGERS
            .iter()
            .map(|trigger| trigger.cron_name)
            .collect::<Vec<_>>();
        assert_eq!(shipped, watched);
    }
}
