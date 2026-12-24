//! `navigator project time`: record, edit, review, and backfill a Project's
//! time from the CLI (LAW-583, LAW-584).
//!
//! `add` saves time as a Time Entry at once, exactly like a lawyer's own entry
//! in the portal (Waleed, 2026-12-05: the review happens before the invoice,
//! not at entry); `--review` keeps it pending instead. Backfilled time waits
//! as a Time Entry Proposal until a lawyer approves it; approval prices it
//! into a Time Entry. Staged Jujutsu time appears in the same review list and
//! takes the same `approve` and `discard` verbs. `delete` removes an unbilled
//! entry recorded by mistake.
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use chrono::NaiveDate;
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{legal_plans, remote};

#[derive(Subcommand)]
pub enum TimeCmd {
    /// Record time. It is saved as a Time Entry at once and shows everywhere; a past date marks it backfilled.
    Add {
        /// The day the work was done (YYYY-MM-DD).
        #[arg(long)]
        performed_on: NaiveDate,
        /// Hours in tenths (0.5 is 30 minutes; partial tenths round up). 0 only with `--charge no-charge`.
        #[arg(long, required_unless_present = "minutes", conflicts_with = "minutes")]
        hours: Option<String>,
        /// Whole minutes, 0 to 1440, instead of `--hours`.
        #[arg(long)]
        minutes: Option<i32>,
        /// What the work was, as the invoice should read.
        #[arg(long, visible_alias = "description")]
        narrative: String,
        /// The kind of work: Research, Drafting, Call, …
        #[arg(long)]
        activity: Option<String>,
        /// Whether the time bills. `no-charge` records it without billing.
        #[arg(long, value_enum, default_value_t = AddCharge::Bill)]
        charge: AddCharge,
        /// Leave the time pending for review instead of saving it at once.
        #[arg(long)]
        review: bool,
        /// The Person who did the work, by email or UUID. Defaults to you.
        #[arg(long)]
        timekeeper: Option<String>,
        #[command(flatten)]
        request: RequestId,
    },
    /// Delete an unbilled Time Entry recorded by mistake. Its history keeps it; billed time is never deleted.
    Delete {
        /// The Time Entry's id (the "Time Entry" id `time list` prints).
        entry_id: Uuid,
    },
    /// Change an entry's hours, narrative, or date: pending time, or saved time until it is invoiced.
    Edit {
        /// The entry's id, from `time list` (a pending entry's id or a saved Time Entry's id).
        id: Uuid,
        /// New hours in tenths (0.5 is 30 minutes; partial tenths round up).
        #[arg(long, conflicts_with = "minutes")]
        hours: Option<String>,
        /// New whole minutes, instead of `--hours`.
        #[arg(long)]
        minutes: Option<i32>,
        #[arg(long)]
        narrative: Option<String>,
        #[arg(long)]
        performed_on: Option<NaiveDate>,
    },
    /// Approve a pending entry or staged Jujutsu time as a Time Entry.
    Approve {
        /// The pending entry's id, from `time list`.
        id: Uuid,
        /// How the time is charged.
        #[arg(long, value_enum, default_value_t = Charge::Bill)]
        charge: Charge,
        /// The Legal Plan Claim the time belongs to, with `--charge plan-claim`.
        #[arg(long)]
        claim: Option<Uuid>,
        /// The invoice wording. Required for staged Jujutsu time.
        #[arg(long)]
        narrative: Option<String>,
        /// Fewer minutes than staged Jujutsu time attests.
        #[arg(long)]
        minutes: Option<i32>,
    },
    /// Discard a pending entry, or deny staged Jujutsu time.
    Discard {
        /// The pending entry's id, from `time list`.
        id: Uuid,
        /// Why, kept with a denied Jujutsu change.
        #[arg(long)]
        reason: Option<String>,
    },
    /// List the Project's time: pending review, approved, unbilled, billed, or discarded.
    List {
        #[arg(long, value_enum)]
        status: Option<Status>,
    },
    /// Propose entries from the Project's dated record for review.
    Backfill {
        /// Only records dated on or after this day (YYYY-MM-DD).
        #[arg(long)]
        since: Option<NaiveDate>,
        /// Print the proposals and the minutes table without writing them.
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Args)]
pub struct RequestId {
    /// A stable id for this request. Repeating it returns the first entry
    /// instead of adding another. Defaults to a fresh id.
    #[arg(long)]
    request_id: Option<Uuid>,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Charge {
    Bill,
    NoCharge,
    PlanClaim,
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum AddCharge {
    Bill,
    NoCharge,
}

/// Hours as a lawyer writes them (0.5, 1.2, 2) into whole minutes, rounded up to the next tenth of an hour.
fn hours_to_minutes(hours: &str) -> Result<i32> {
    let hours = hours.trim();
    let (whole, fraction) = hours.split_once('.').unwrap_or((hours, ""));
    let digits = |s: &str| s.chars().all(|c| c.is_ascii_digit());
    if (whole.is_empty() && fraction.is_empty())
        || !digits(whole)
        || !digits(fraction)
        || whole.len() > 2
    {
        return Err(anyhow!("--hours takes a number like 0.5 or 1.2"));
    }
    let whole: i32 = if whole.is_empty() { 0 } else { whole.parse()? };
    let first = fraction.chars().next().map_or(0, |c| c as i32 - '0' as i32);
    let rest = fraction.chars().skip(1).any(|c| c != '0');
    let tenths = whole * 10 + first + i32::from(rest);
    if tenths > 240 {
        return Err(anyhow!("--hours is at most 24"));
    }
    Ok(tenths * 6)
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Status {
    PendingReview,
    Approved,
    Unbilled,
    Billed,
    Discarded,
}

impl Status {
    const fn as_str(self) -> &'static str {
        match self {
            Self::PendingReview => "pending_review",
            Self::Approved => "approved",
            Self::Unbilled => "unbilled",
            Self::Billed => "billed",
            Self::Discarded => "discarded",
        }
    }
}

impl TimeCmd {
    /// The method, path under the Project route, and body of this verb.
    fn request(&self) -> Result<(reqwest::Method, String, Option<Value>)> {
        use reqwest::Method;
        const ROOT: &str = "time-entry-proposals";
        Ok(match self {
            Self::Add {
                performed_on,
                hours,
                minutes,
                narrative,
                activity,
                charge,
                review,
                timekeeper,
                request,
            } => {
                let (minutes, charge) =
                    add_minutes_and_charge(hours.as_deref(), *minutes, *charge, *review)?;
                (
                    Method::POST,
                    ROOT.into(),
                    Some(json!({
                        "request_id": request.request_id.unwrap_or_else(Uuid::now_v7),
                        "performed_on": performed_on,
                        "minutes": minutes,
                        "narrative": narrative,
                        "timekeeper": timekeeper,
                        "activity": activity,
                        "charge": charge,
                    })),
                )
            }
            Self::Delete { entry_id } => (
                Method::POST,
                format!("time-entries/{entry_id}/delete"),
                Some(json!({})),
            ),
            Self::Edit {
                id,
                hours,
                minutes,
                narrative,
                performed_on,
            } => (
                Method::PATCH,
                format!("{ROOT}/{id}"),
                Some(edit_body(
                    edit_minutes(hours.as_deref(), *minutes)?,
                    narrative.as_deref(),
                    *performed_on,
                )?),
            ),
            Self::Approve {
                id,
                charge,
                claim,
                narrative,
                minutes,
            } => {
                let decision = match (charge, claim) {
                    (Charge::PlanClaim, None) => {
                        return Err(anyhow!("--charge plan-claim needs --claim <uuid>"))
                    }
                    (Charge::Bill | Charge::NoCharge, Some(_)) => {
                        return Err(anyhow!("--claim goes with --charge plan-claim"))
                    }
                    (Charge::Bill, None) => "bill",
                    (Charge::NoCharge, None) => "no_charge",
                    (Charge::PlanClaim, Some(_)) => "plan_claim",
                };
                (
                    Method::POST,
                    format!("{ROOT}/{id}/approve"),
                    Some(json!({
                        "decision": decision, "claim_id": claim, "narrative": narrative, "minutes": minutes,
                    })),
                )
            }
            Self::Discard { id, reason } => (
                Method::POST,
                format!("{ROOT}/{id}/discard"),
                Some(json!({ "reason": reason })),
            ),
            Self::List { status } => (
                Method::GET,
                status.map_or_else(
                    || ROOT.to_owned(),
                    |status| format!("{ROOT}?status={}", status.as_str()),
                ),
                None,
            ),
            Self::Backfill { since, dry_run } => (
                Method::POST,
                format!("{ROOT}/backfill"),
                Some(json!({ "since": since, "dry_run": dry_run })),
            ),
        })
    }
}

/// An added entry's minutes and charge: hours or minutes, zero only when no charge, no charge chosen under review.
fn add_minutes_and_charge(
    hours: Option<&str>,
    minutes: Option<i32>,
    charge: AddCharge,
    review: bool,
) -> Result<(i32, Value)> {
    let minutes = match (hours, minutes) {
        (Some(hours), None) => hours_to_minutes(hours)?,
        (None, Some(minutes)) => minutes,
        _ => return Err(anyhow!("name --hours or --minutes")),
    };
    if minutes == 0 && charge == AddCharge::Bill {
        return Err(anyhow!(
            "0 hours is only for --charge no-charge; billable time needs at least 0.1"
        ));
    }
    let charge = match (review, charge) {
        (true, _) => Value::Null,
        (false, AddCharge::Bill) => Value::from("bill"),
        (false, AddCharge::NoCharge) => Value::from("no_charge"),
    };
    Ok((minutes, charge))
}

/// An edit's new minutes, from `--hours` or `--minutes`, if either is named.
fn edit_minutes(hours: Option<&str>, minutes: Option<i32>) -> Result<Option<i32>> {
    hours.map_or(Ok(minutes), |hours| hours_to_minutes(hours).map(Some))
}

/// A pending entry's edit as a saved Time Entry's: the store calls the narrative its description.
fn entry_edit_body(proposal_body: Value) -> Value {
    let mut body = proposal_body;
    if let Some(narrative) = body
        .as_object_mut()
        .and_then(|body| body.remove("narrative"))
    {
        body["description"] = narrative;
    }
    body
}

/// Where an edit goes: time still in review (pending, staged Jujutsu, discarded) goes to the review list, which answers
/// for itself; anything else is saved time, by its Time Entry id or the review id `time add` printed, and is edited
/// as a Time Entry.
fn edit_path(list: &Value, id: Uuid) -> Option<String> {
    const IN_REVIEW: [&str; 2] = ["pending_review", "discarded"];
    let id = id.to_string();
    let in_review = list.as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["id"].as_str() == Some(id.as_str())
                && IN_REVIEW.contains(&row["status"].as_str().unwrap_or_default())
        })
    });
    (!in_review).then(|| format!("time-entries/{id}"))
}

/// The fields an edit changes; at least one.
fn edit_body(
    minutes: Option<i32>,
    narrative: Option<&str>,
    performed_on: Option<NaiveDate>,
) -> Result<Value> {
    let mut body = serde_json::Map::new();
    for (key, value) in [
        ("minutes", minutes.map(Value::from)),
        ("narrative", narrative.map(Value::from)),
        (
            "performed_on",
            performed_on.map(|day| Value::from(day.to_string())),
        ),
    ] {
        if let Some(value) = value {
            body.insert(key.into(), value);
        }
    }
    if body.is_empty() {
        return Err(anyhow!("name --minutes, --narrative, or --performed-on"));
    }
    Ok(Value::Object(body))
}

/// Run one `navigator project time` verb against the Project's site.
pub async fn run(
    host: Option<&str>,
    project: Option<&str>,
    json: bool,
    action: TimeCmd,
) -> ExitCode {
    let backfill = matches!(action, TimeCmd::Backfill { .. });
    let result = async {
        let (route, token, _) = legal_plans::project_route(host, project).await?;
        let value = send(&route, &token, &action).await?;
        Ok(if json {
            serde_json::to_string_pretty(&value)?
        } else if backfill {
            render_backfill(&value)
        } else {
            render_rows(&value)
        })
    }
    .await;
    crate::billing::finish("project time", result)
}

pub(crate) async fn send(route: &str, token: &str, action: &TimeCmd) -> Result<Value> {
    let (method, path, body) = action.request()?;
    if let TimeCmd::Edit { id, .. } = action {
        let list = request(
            route,
            token,
            reqwest::Method::GET,
            "time-entry-proposals",
            None,
        )
        .await?;
        if let Some(path) = edit_path(&list, *id) {
            let body = body.map(entry_edit_body);
            let entry = request(route, token, method, &path, body).await?;
            return Ok(entry_as_row(&entry));
        }
    }
    request(route, token, method, &path, body).await
}

/// A saved Time Entry in the shape `time list` prints.
fn entry_as_row(entry: &Value) -> Value {
    json!({
        "id": entry["id"],
        "performed_on": entry["performed_on"],
        "minutes": entry["minutes"],
        "status": entry["billing_status"],
        "source": entry["source"],
        "narrative": entry["description"],
    })
}

async fn request(
    route: &str,
    token: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let client = remote::authenticated_client_builder(route)?.build()?;
    let mut request = client
        .request(method, format!("{route}/{path}"))
        .bearer_auth(token)
        .timeout(Duration::from_secs(60));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = remote::send(request)
        .await
        .context("send the time request")?;
    let status = response.status();
    let text = response.text().await.context("read the time response")?;
    if !status.is_success() {
        let reason = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|body| body["error"].as_str().map(str::to_owned))
            .unwrap_or(text);
        return Err(anyhow!("refused ({status}): {reason}"));
    }
    serde_json::from_str(&text).context("parse the time response")
}

fn row_line(row: &Value) -> String {
    let mut text = format!(
        "{} · {} · {} min · {} · {} · {}",
        row["performed_on"].as_str().unwrap_or_default(),
        row["id"].as_str().unwrap_or_default(),
        row["minutes"],
        row["status"].as_str().unwrap_or_default(),
        row["source"].as_str().unwrap_or_default(),
        row["narrative"].as_str().unwrap_or_default(),
    );
    if row["backfilled"].as_bool() == Some(true) {
        text.push_str(" · backfilled");
    }
    if let Some(entry) = row["entry_id"].as_str() {
        text.extend([" · Time Entry ", entry]);
    }
    if let (Some(rate), Some(amount)) = (
        row["rate_cents_per_hour"].as_i64(),
        row["amount_cents"].as_i64(),
    ) {
        text.extend([format!(
            " · ${}.{:02}/hour · ${}.{:02}",
            rate / 100,
            rate % 100,
            amount / 100,
            amount % 100
        )]);
        if let Some(source) = row["rate_source"].as_str() {
            text.extend([" · ", &source.replace('_', " "), " rate"]);
        }
    }
    text.push('\n');
    text
}

fn render_rows(value: &Value) -> String {
    if value["deleted"].as_bool() == Some(true) {
        return format!(
            "Deleted Time Entry {}\n",
            value["id"].as_str().unwrap_or_default()
        );
    }
    match value.as_array() {
        Some(rows) if rows.is_empty() => "No time\n".to_owned(),
        Some(rows) => rows.iter().map(row_line).collect(),
        None => row_line(value),
    }
}

fn render_backfill(value: &Value) -> String {
    let mut text = String::from("Default minutes\n");
    for row in value["default_minutes"].as_array().into_iter().flatten() {
        text.extend([format!(
            "  {:<17} {:>3} min  {}\n",
            row["kind"].as_str().unwrap_or_default(),
            row["minutes"],
            row["rule"].as_str().unwrap_or_default()
        )]);
    }
    let proposals = value["proposals"].as_array().map_or(&[][..], Vec::as_slice);
    let verb = if value["dry_run"].as_bool() == Some(true) {
        "Would propose"
    } else {
        "Proposed for review"
    };
    text.extend([format!("\n{verb}: {}\n", proposals.len())]);
    for proposal in proposals {
        text.extend([format!(
            "  {} · {} min · {} {} · {}{}\n",
            proposal["performed_on"].as_str().unwrap_or_default(),
            proposal["minutes"],
            proposal["source"].as_str().unwrap_or_default(),
            proposal["source_id"].as_str().unwrap_or_default(),
            proposal["narrative"].as_str().unwrap_or_default(),
            proposal["proposal_id"]
                .as_str()
                .map(|id| format!(" · {id}"))
                .unwrap_or_default(),
        )]);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Time {
        #[command(subcommand)]
        action: TimeCmd,
    }

    fn parse(args: &[&str]) -> TimeCmd {
        Time::try_parse_from(std::iter::once("time").chain(args.iter().copied()))
            .unwrap()
            .action
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn each_verb_names_its_door_and_body() {
        let request = Uuid::now_v7().to_string();
        let (method, path, body) = parse(&[
            "add",
            "--performed-on",
            "2026-11-20",
            "--minutes",
            "30",
            "--narrative",
            "Synthetic call",
            "--request-id",
            &request,
        ])
        .request()
        .unwrap();
        assert_eq!(
            (method.as_str(), path.as_str()),
            ("POST", "time-entry-proposals")
        );
        let body = body.unwrap();
        assert_eq!(body["request_id"], request.as_str());
        assert_eq!(body["charge"], "bill", "time is saved at once by default");
        let (_, _, body) = parse(&[
            "add",
            "--performed-on",
            "2026-11-20",
            "--hours",
            "0",
            "--charge",
            "no-charge",
            "--activity",
            "Research",
            "--description",
            "Test",
        ])
        .request()
        .unwrap();
        let body = body.unwrap();
        assert_eq!(
            (body["minutes"].clone(), body["charge"].clone()),
            (json!(0), json!("no_charge"))
        );
        assert_eq!(body["activity"], "Research");
        assert!(
            parse(&[
                "add",
                "--performed-on",
                "2026-11-20",
                "--hours",
                "0",
                "--narrative",
                "x"
            ])
            .request()
            .is_err(),
            "0 billable hours is refused"
        );
        let (_, _, body) = parse(&[
            "add",
            "--performed-on",
            "2026-11-20",
            "--hours",
            "1",
            "--narrative",
            "x",
            "--review",
        ])
        .request()
        .unwrap();
        assert_eq!(
            body.unwrap()["charge"],
            Value::Null,
            "--review leaves it pending"
        );
        let entry = Uuid::now_v7();
        let (method, path, body) = parse(&["delete", &entry.to_string()]).request().unwrap();
        assert_eq!(
            (method.as_str(), path, body),
            (
                "POST",
                format!("time-entries/{entry}/delete"),
                Some(json!({}))
            )
        );
        let id = Uuid::now_v7();
        let (method, path, body) = parse(&["edit", &id.to_string(), "--minutes", "18"])
            .request()
            .unwrap();
        assert_eq!(
            (method.as_str(), path),
            ("PATCH", format!("time-entry-proposals/{id}"))
        );
        assert_eq!(body, Some(json!({"minutes": 18})));
        assert!(parse(&["edit", &id.to_string()]).request().is_err());
        let (_, _, body) = parse(&["edit", &id.to_string(), "--hours", "0.7"])
            .request()
            .unwrap();
        assert_eq!(body, Some(json!({"minutes": 42})), "--hours reads tenths");
        assert!(
            parse(&["approve", &id.to_string(), "--charge", "plan-claim"])
                .request()
                .is_err()
        );
        let claim = Uuid::now_v7().to_string();
        let (_, path, body) = parse(&[
            "approve",
            &id.to_string(),
            "--charge",
            "plan-claim",
            "--claim",
            &claim,
        ])
        .request()
        .unwrap();
        assert_eq!(path, format!("time-entry-proposals/{id}/approve"));
        assert_eq!(body.unwrap()["decision"], "plan_claim");
        let (method, path, _) = parse(&["list", "--status", "pending-review"])
            .request()
            .unwrap();
        assert_eq!(
            (method.as_str(), path.as_str()),
            ("GET", "time-entry-proposals?status=pending_review")
        );
        let (_, _, body) = parse(&["backfill", "--dry-run"]).request().unwrap();
        assert_eq!(body, Some(json!({"since": null, "dry_run": true})));
    }

    #[test]
    fn an_edit_of_saved_time_goes_to_the_time_entry_and_pending_time_to_review() {
        let saved = Uuid::now_v7();
        let pending = Uuid::now_v7();
        let list = json!([
            {"id": pending.to_string(), "status": "pending_review"},
            {"id": saved.to_string(), "status": "unbilled"},
        ]);
        assert_eq!(
            edit_path(&list, saved),
            Some(format!("time-entries/{saved}"))
        );
        assert_eq!(edit_path(&list, pending), None);
        let added = Uuid::now_v7();
        assert_eq!(
            edit_path(&list, added),
            Some(format!("time-entries/{added}")),
            "the review id of time saved by `time add` names its entry"
        );
        assert_eq!(
            entry_edit_body(json!({"minutes": 42, "narrative": "Drafted a letter"})),
            json!({"minutes": 42, "description": "Drafted a letter"})
        );
        let row = entry_as_row(
            &json!({"id": saved.to_string(), "performed_on": "2026-11-20",
            "minutes": 42, "billing_status": "unbilled", "source": "manual", "description": "Drafted a letter"}),
        );
        assert_eq!(row["status"], "unbilled");
        assert_eq!(row["narrative"], "Drafted a letter");
    }

    #[test]
    fn a_saved_entry_prints_its_frozen_rate_source_and_amount() {
        let text = render_rows(&json!([{
            "performed_on": "2026-03-05", "id": "entry", "minutes": 18, "status": "unbilled",
            "source": "manual", "narrative": "Synthetic review",
            "rate_cents_per_hour": 10_000, "amount_cents": 3_000, "rate_source": "matter",
        }, {
            "performed_on": "2026-03-06", "id": "pending", "minutes": 6, "status": "pending_review",
            "source": "lawyer", "narrative": "Synthetic call",
        }]));
        let mut lines = text.lines();
        assert!(
            lines
                .next()
                .unwrap()
                .ends_with(" · $100.00/hour · $30.00 · matter rate"),
            "{text}"
        );
        assert!(!lines.next().unwrap().contains("/hour"), "{text}");
    }

    #[test]
    fn hours_are_tenths_rounded_up() {
        for (hours, minutes) in [
            ("0", 0),
            ("0.5", 30),
            ("1.2", 72),
            (".1", 6),
            ("1.25", 78),
            ("2", 120),
            ("24", 1440),
        ] {
            assert_eq!(hours_to_minutes(hours).unwrap(), minutes, "{hours}");
        }
        for bad in ["", ".", "abc", "1:15", "-1", "25", "100"] {
            assert!(hours_to_minutes(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_backfill_prints_the_minutes_table_and_each_source() {
        let text = render_backfill(&json!({
            "dry_run": true,
            "default_minutes": [{"kind": "call", "minutes": 12, "rule": "stated duration"}],
            "proposals": [{"performed_on": "2026-11-20", "minutes": 30, "source": "document",
                "source_id": "00000000-0000-0000-0000-000000000001", "narrative": "Prepared a letter"}],
        }));
        assert!(
            text.contains("call") && text.contains("stated duration"),
            "{text}"
        );
        assert!(text.contains("Would propose: 1"), "{text}");
        assert!(
            text.contains("document 00000000-0000-0000-0000-000000000001"),
            "{text}"
        );
    }

    #[test]
    fn the_remaining_decisions_and_statuses_name_their_door() {
        let id = Uuid::now_v7().to_string();
        let claim = Uuid::now_v7().to_string();
        assert!(parse(&["approve", &id, "--claim", &claim])
            .request()
            .is_err());
        let (_, _, body) = parse(&["approve", &id, "--charge", "no-charge"])
            .request()
            .unwrap();
        assert_eq!(body.unwrap()["decision"], "no_charge");
        let (method, path, body) = parse(&["discard", &id, "--reason", "duplicate"])
            .request()
            .unwrap();
        assert_eq!(
            (method.as_str(), path, body),
            (
                "POST",
                format!("time-entry-proposals/{id}/discard"),
                Some(json!({"reason": "duplicate"}))
            )
        );
        for (status, query) in [("billed", "billed"), ("discarded", "discarded")] {
            let (_, path, _) = parse(&["list", "--status", status]).request().unwrap();
            assert_eq!(path, format!("time-entry-proposals?status={query}"));
        }
        assert!(add_minutes_and_charge(None, None, AddCharge::Bill, false).is_err());
    }

    #[test]
    fn rows_print_deletions_flags_rates_and_backfill_proposals() {
        assert_eq!(
            render_rows(&json!({"deleted": true, "id": "entry-1"})),
            "Deleted Time Entry entry-1\n"
        );
        let row = render_rows(&json!({
            "performed_on": "2026-11-20", "id": "proposal-1", "minutes": 30,
            "status": "approved", "source": "manual", "narrative": "Synthetic call",
            "backfilled": true, "entry_id": "entry-2",
            "rate_cents_per_hour": 30050, "amount_cents": 15025, "rate_source": "firm_default",
        }));
        assert_eq!(
            row,
            "2026-11-20 · proposal-1 · 30 min · approved · manual · Synthetic call · backfilled \
             · Time Entry entry-2 · $300.50/hour · $150.25 · firm default rate\n"
        );
        let backfill = render_backfill(&json!({
            "dry_run": false,
            "proposals": [{"performed_on": "2026-11-20", "minutes": 6, "source": "email",
                           "source_id": "m-1", "narrative": "Synthetic reply"}],
        }));
        assert!(backfill.contains("Proposed for review: 1"), "{backfill}");
        assert!(
            backfill.contains("email m-1 · Synthetic reply\n"),
            "{backfill}"
        );
    }

    #[test]
    fn a_named_day_and_an_explicit_bill_reach_the_request() {
        let id = Uuid::now_v7().to_string();
        let (_, _, body) = parse(&["edit", &id, "--performed-on", "2026-11-21"])
            .request()
            .unwrap();
        assert_eq!(body.unwrap(), json!({"performed_on": "2026-11-21"}));
        let (_, _, body) = parse(&["approve", &id, "--charge", "bill"])
            .request()
            .unwrap();
        assert_eq!(body.unwrap()["decision"], "bill");
        let words = [
            (Status::PendingReview, "pending_review"),
            (Status::Approved, "approved"),
            (Status::Unbilled, "unbilled"),
            (Status::Billed, "billed"),
            (Status::Discarded, "discarded"),
        ];
        for (status, word) in words {
            let list = TimeCmd::List {
                status: Some(status),
            };
            let (_, path, _) = list.request().unwrap();
            assert_eq!(path, format!("time-entry-proposals?status={word}"));
        }
        let written = render_backfill(&json!({"proposals": [
            {"performed_on": "2026-11-20", "minutes": 6, "proposal_id": "proposal-9"}
        ]}));
        assert!(written.ends_with("· proposal-9\n"), "{written}");
    }

    #[tokio::test]
    async fn the_time_list_prints_rows_and_a_refusal_fails_the_command() {
        use crate::projects::test_login::{answer, site};
        let id = Uuid::now_v7();
        let (server, _login) = site(json!([{"id": id, "code": "sample"}])).await;
        let list = || TimeCmd::List { status: None };
        let host = server.uri();
        let code = run(Some(&host), Some("sample"), false, list()).await;
        assert_eq!(code, ExitCode::FAILURE);
        let route = format!("/app/api/projects/{id}/time-entry-proposals");
        answer(&server, "GET", &route, 200, json!([])).await;
        for as_json in [false, true] {
            let code = run(Some(&host), Some("sample"), as_json, list()).await;
            assert_eq!(code, ExitCode::SUCCESS);
        }
        let backfill = parse(&["backfill", "--dry-run"]);
        let (_, path, _) = backfill.request().unwrap();
        let route = format!("/app/api/projects/{id}/{path}");
        answer(&server, "POST", &route, 200, json!({"proposals": []})).await;
        let code = run(Some(&host), Some("sample"), false, backfill).await;
        assert_eq!(code, ExitCode::SUCCESS);
    }
}
