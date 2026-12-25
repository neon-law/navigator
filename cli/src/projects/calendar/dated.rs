use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    process::ExitCode,
};

use crate::remote;

use super::{
    super::{deadline_brief, task},
    Instant,
};

pub(super) async fn run(
    host: Option<&str>,
    date: &str,
    zone: Option<&str>,
    horizon: i64,
    json: bool,
) -> ExitCode {
    let result: Result<Value> = async {
        let zone = deadline_brief::local_zone(zone)?;
        let (day, start, end, now) = dates(date, zone, Utc::now())?;
        let (base, token) = remote::resolve(host)?;
        let (deadlines, calendar, tasks) = tokio::join!(
            deadline_brief::agenda_rows(&base, &token, day, now, zone, horizon),
            super::post(
                &base,
                &token,
                "/app/api/calendars/events",
                json!({"start": start, "end": end})
            ),
            task::read_host(&base, &token, None),
        );
        let mut report = assemble(day, start, end, now, deadlines, calendar);
        append_tasks(&mut report, &base, day, tasks);
        report["timezone"] = json!(zone.name());
        Ok(report)
    }
    .await;
    match result {
        Ok(report) => {
            if json {
                println!("{report}");
            } else {
                print(&report);
            }
            crate::commands::passed(report["complete"] == true)
        }
        Err(error) => {
            eprintln!("navigator calendar: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn dates(
    date: &str,
    zone: Tz,
    now: DateTime<Utc>,
) -> Result<(NaiveDate, Instant, Instant, DateTime<Utc>)> {
    let day = if date == "today" {
        now.with_timezone(&zone).date_naive()
    } else {
        date.parse().context("--date must be YYYY-MM-DD or today")?
    };
    let midnight = |date: NaiveDate| {
        zone.from_local_datetime(&date.and_time(NaiveTime::MIN))
            .earliest()
            .map(|time| time.fixed_offset())
            .context("agenda date has no local midnight in the selected time zone")
    };
    let next = day.succ_opt().context("agenda date is too late")?;
    Ok((day, midnight(day)?, midnight(next)?, now))
}

fn recorded_gmail_draft_ids(description: Option<&str>) -> BTreeSet<&str> {
    description
        .into_iter()
        .flat_map(str::lines)
        .filter_map(|line| {
            let line = line.trim();
            line.strip_prefix("Gmail draft ID:")
                .or_else(|| line.strip_prefix("Gmail API draft ID:"))
        })
        .map(|id| id.trim().trim_end_matches('.'))
        .filter(|id| {
            !id.is_empty()
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte))
        })
        .collect()
}

fn assemble(
    day: NaiveDate,
    start: Instant,
    end: Instant,
    now: DateTime<Utc>,
    deadlines: Result<Value>,
    calendar: Result<Value>,
) -> Value {
    let mut entries = Vec::new();
    let mut overdue = Vec::new();
    let mut schedule = Value::Null;
    let mut appearances = Value::Null;
    let mut hearing_days = Value::Null;
    let mut deadline_rows = Value::Null;
    let deadline_coverage = match deadlines {
        Ok(mut report) => {
            schedule = std::mem::take(&mut report["work_schedule"]);
            appearances = std::mem::take(&mut report["appearances"]);
            hearing_days = std::mem::take(&mut report["hearing_days"]);
            deadline_rows = report["deadlines"].clone();
            if let Some(capacity) = schedule["capacity"].as_object_mut() {
                capacity.retain(|date, _| date == &day.to_string());
            }
            for row in report["deadlines"].as_array().into_iter().flatten() {
                let Some(due) = row["due_at"]
                    .as_str()
                    .and_then(|value| value.parse::<Instant>().ok())
                else {
                    continue;
                };
                let court = matches!(
                    row["category"].as_str(),
                    Some("hearing" | "status_conference" | "trial_day" | "deposition")
                ) || row["calendar_role"] == "hearing"
                    || row["authority_kind"] == "court_order";
                let mut entry = row.clone();
                entry["kind"] = json!("deadline");
                let civil = row["due_on"]["date"]
                    .as_str()
                    .and_then(|value| value.parse::<NaiveDate>().ok());
                entry["at"] = civil.map_or_else(|| json!(due), |date| json!(date));
                entry["all_day"] = json!(civil.is_some());
                entry["court"] = json!(court);
                entry["priority"] = json!(court || row["at_risk"] == true);
                let draft_ids = recorded_gmail_draft_ids(row["description"].as_str());
                if !draft_ids.is_empty() {
                    entry["gmail_draft_ids"] = json!(draft_ids);
                }
                if due < now {
                    overdue.push(entry);
                } else if civil.map_or_else(|| due >= start && due < end, |date| date == day) {
                    entries.push((!court, if civil.is_some() { start } else { due }, entry));
                }
            }
            json!({"complete": report["complete"], "projects": report["coverage"]})
        }
        Err(error) => json!({"complete": false, "error": error.to_string()}),
    };
    let calendar_coverage = match calendar {
        Ok(events) if events.is_array() => {
            let mut unreadable = 0;
            for event in events.as_array().into_iter().flatten() {
                let begins = &event["start"];
                let instant = begins["dateTime"]
                    .as_str()
                    .and_then(|value| value.parse::<Instant>().ok());
                let all_day = begins["date"]
                    .as_str()
                    .and_then(|value| value.parse::<NaiveDate>().ok())
                    .is_some();
                if let Some(at) = instant.or(all_day.then_some(start)) {
                    entries.push((true, at.max(start), json!({
                        "kind": "calendar_event", "at": at, "all_day": all_day, "priority": false,
                        "title": event["summary"].as_str().unwrap_or("Calendar event"),
                        "event": event,
                    })));
                } else {
                    unreadable += 1;
                }
            }
            json!({"complete": unreadable == 0, "unreadable_events": unreadable})
        }
        Ok(gap) => json!({"complete": false, "detail": gap}),
        Err(error) => json!({"complete": false, "error": error.to_string()}),
    };
    entries.sort_by_key(|(ordinary, at, _)| (*ordinary, *at));
    json!({
        "date": day, "as_of": now,
        "complete": deadline_coverage["complete"] == true && calendar_coverage["complete"] == true,
        "coverage": {"deadlines": deadline_coverage, "calendar": calendar_coverage},
        "entries": entries.into_iter().map(|(_, _, entry)| entry).collect::<Vec<_>>(),
        "overdue": overdue,
        "work_schedule": schedule,
        "appearances": appearances,
        "hearing_days": hearing_days,
        "deadlines": deadline_rows,
    })
}

fn append_tasks(report: &mut Value, base: &str, day: NaiveDate, tasks: Result<task::HostTasks>) {
    let mut undated = BTreeMap::new();
    let coverage = match tasks {
        Err(error) => json!({"complete": false, "error": format!("{error:#}")}),
        Ok(tasks) => {
            let coverage = tasks.coverage();
            deadline_brief::append_appearance_tasks(report, &tasks.rows);
            for mut row in tasks.rows.into_iter().filter(task::is_open) {
                let Some(code) = row["project_code"].as_str() else {
                    continue;
                };
                let Some(date) = task::due_date(&row) else {
                    if let Some(id) = row["project_id"].as_str() {
                        *undated.entry((code.to_owned(), id.to_owned())).or_insert(0) += 1;
                    }
                    continue;
                };
                if date > day {
                    continue;
                }
                row["url"] = json!(format!("{base}/app/projects/{code}/tasks"));
                row["kind"] = json!("task");
                row["at"] = json!(date);
                row["all_day"] = json!(true);
                let field = if date < day { "overdue" } else { "entries" };
                if let Some(rows) = report[field].as_array_mut() {
                    rows.push(row);
                }
            }
            coverage
        }
    };
    report["complete"] = json!(report["complete"] == true && coverage["complete"] == true);
    report["coverage"]["tasks"] = coverage;
    report["undated_tasks"] = json!(undated
        .into_iter()
        .map(|((code, id), count)| {
            json!({"project_code": code, "project_id": id, "count": count})
        })
        .collect::<Vec<_>>());
}

fn deadline_owner_line(row: &Value) -> Option<String> {
    row["owner_person_id"]
        .as_str()
        .map(|owner| format!("    Owner: {owner}"))
}

fn print(report: &Value) {
    println!(
        "Agenda for {} ({})",
        report["date"].as_str().unwrap_or_default(),
        report["timezone"].as_str().unwrap_or_default()
    );
    let schedule = deadline_brief::scheduling_console(report);
    if !schedule.is_empty() {
        println!("{schedule}");
    }
    for (field, label, task) in [
        ("entries", "Scheduled and due", false),
        ("entries", "Tasks due", true),
        ("overdue", "Overdue deadlines", false),
        ("overdue", "Overdue Tasks", true),
    ] {
        let rows = report[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| (row["kind"] == "task") == task);
        if task && rows.clone().next().is_none() {
            continue;
        }
        println!("{label}");
        for row in rows {
            let when = row["due_local"].as_str().unwrap_or_else(|| {
                if row["all_day"] == true {
                    "All day"
                } else {
                    row["at"].as_str().unwrap_or_default()
                }
            });
            let court = if row["court"] == true {
                "Court • "
            } else {
                ""
            };
            let risk = if row["at_risk"] == true {
                "At risk • "
            } else {
                ""
            };
            let project = row["project_code"]
                .as_str()
                .map_or(String::new(), |code| format!(" • {code}"));
            println!(
                "  {when} • {court}{risk}{}{project}",
                row["title"].as_str().unwrap_or_default()
            );
            for id in row["gmail_draft_ids"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
            {
                println!("    Gmail draft ID: {id}");
            }
            if let Some(line) = deadline_owner_line(row) {
                println!("{line}");
            }
            if let Some(action) = row["blocker"]["next_action"].as_str() {
                println!("    Next action: {action}");
                let assignee = row["assignee_id"].as_str().unwrap_or("Unassigned");
                println!("    Assignee: {assignee}");
            }
            if let Some(at) = row["submit_by"].as_str() {
                println!("    Submit by {at}");
            }
            if let (Some(start), Some(end)) = (
                row["busy_window"][0].as_str(),
                row["busy_window"][1].as_str(),
            ) {
                println!("    Busy {start} – {end}");
            }
        }
    }
    if let Some(undated) = report["undated_tasks"]
        .as_array()
        .filter(|counts| !counts.is_empty())
    {
        println!("Open Tasks without a due date");
        for project in undated {
            println!(
                "  {} • {}",
                project["project_code"].as_str().unwrap_or_default(),
                project["count"]
            );
        }
    }
    if report["complete"] != true {
        println!("Incomplete coverage: {}", report["coverage"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_local_day_tracks_dst_and_keeps_calendar_gaps_visible() {
        let (day, start, end, now) = dates(
            "today",
            chrono_tz::America::New_York,
            "2026-03-08T12:00:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!((end - start).num_hours(), 23);
        let report = assemble(
            day,
            start,
            end,
            now,
            Ok(json!({"complete": true, "deadlines": []})),
            Ok(json!({"unreadable": [{"missing": "scope"}]})),
        );
        assert_eq!(report["complete"], false);
        assert_eq!(
            report["coverage"]["calendar"]["detail"]["unreadable"][0]["missing"],
            "scope"
        );
    }

    #[test]
    fn the_agenda_lists_a_civil_deadline_only_on_its_recorded_date() {
        let now = "2028-07-12T12:00:00Z".parse().unwrap();
        let brief = json!({"complete":true, "deadlines":[{
            "due_on":{"date":"2028-07-12", "timezone":"America/Los_Angeles", "cutoff":"23:59:00"},
            "due_at":"2028-07-13T06:59:00Z", "title":"Synthetic response"
        }]});
        for (date, expected_count) in [("2028-07-12", 1), ("2028-07-13", 0)] {
            let (day, start, end, now) = dates(date, chrono_tz::America::New_York, now).unwrap();
            let report = assemble(day, start, end, now, Ok(brief.clone()), Ok(json!([])));
            let entries = report["entries"].as_array().unwrap();
            assert_eq!(entries.len(), expected_count);
            if let Some(entry) = entries.first() {
                assert_eq!(entry["all_day"], true);
                assert_eq!(entry["at"], "2028-07-12");
            }
        }
    }

    #[test]
    fn court_work_leads_the_day_and_overdue_work_stays_separate() {
        let (day, start, end, now) = dates(
            "2026-11-24",
            chrono_tz::America::New_York,
            "2026-11-24T15:00:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(day.to_string(), "2026-11-24");
        let brief = json!({"complete": true, "deadlines": [
            {"due_at": "2026-11-24T12:00:00Z", "title": "Past internal"},
            {"due_at": "2026-11-24T17:00:00Z", "title": "Internal", "at_risk": true},
            {"due_at": "2026-11-24T18:00:00Z", "title": "Hearing", "category": "hearing"},
            {"due_at": "2026-11-25T06:00:00Z", "title": "Tomorrow"}
        ]});
        let calendar =
            json!([{"summary": "Meeting", "start": {"dateTime": "2026-11-24T16:00:00Z"}}]);
        let report = assemble(day, start, end, now, Ok(brief), Ok(calendar));
        assert_eq!(report["entries"][0]["title"], "Hearing");
        assert_eq!(report["entries"][1]["title"], "Meeting");
        assert_eq!(report["entries"][2]["title"], "Internal");
        assert_eq!(report["entries"][2]["court"], false);
        assert_eq!(report["entries"][2]["at_risk"], true);
        assert_eq!(report["overdue"][0]["title"], "Past internal");
        assert_eq!(report["entries"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn unreadable_rows_and_failed_sources_leave_the_agenda_incomplete() {
        let (day, start, end, now) = dates(
            "2026-11-24",
            chrono_tz::America::New_York,
            "2026-11-24T15:00:00Z".parse().unwrap(),
        )
        .unwrap();
        let failed = assemble(
            day,
            start,
            end,
            now,
            Err(anyhow::anyhow!("deadlines unavailable")),
            Err(anyhow::anyhow!("calendar unavailable")),
        );
        assert_eq!(
            failed["coverage"]["deadlines"]["error"],
            "deadlines unavailable"
        );
        assert_eq!(
            failed["coverage"]["calendar"]["error"],
            "calendar unavailable"
        );

        let brief = json!({"complete": true,
        "work_schedule": {"capacity": {"2026-11-24": 4, "2026-11-25": 6}},
        "deadlines": [
            {"due_at": "not a time", "title": "Unparsed"},
            {"due_at": "2026-11-24T18:00:00Z", "title": "Filing", "submit_by": "1:00 PM",
             "project_code": "sample-litigation", "authority_kind": "court_order",
             "owner_person_id": "00000000-0000-0000-0000-000000000001",
             "description": "Cover email is ready.\nGmail draft ID: synthetic-draft."},
        ]});
        let calendar = json!([{"summary": "Unknown", "start": {}},
                              {"summary": "Offsite", "start": {"date": "2026-11-24"}}]);
        let mut report = assemble(day, start, end, now, Ok(brief), Ok(calendar));
        assert_eq!(
            report["work_schedule"]["capacity"],
            json!({"2026-11-24": 4})
        );
        assert_eq!(report["coverage"]["calendar"]["unreadable_events"], 1);
        let drafts = json!(["synthetic-draft"]);
        assert_eq!(report["entries"][0]["gmail_draft_ids"], drafts);
        assert_eq!(report["entries"].as_array().unwrap().len(), 2);
        assert_eq!(
            deadline_owner_line(&report["entries"][0]).as_deref(),
            Some("    Owner: 00000000-0000-0000-0000-000000000001")
        );
        assert_eq!(deadline_owner_line(&report["entries"][1]), None);
        append_tasks(
            &mut report,
            "https://navigator.example.com",
            day,
            Err(anyhow::anyhow!("tasks unavailable")),
        );
        assert_eq!(report["complete"], false);
        assert_eq!(report["coverage"]["tasks"]["error"], "tasks unavailable");
        report["timezone"] = json!("America/New_York");
        print(&report);
    }

    /// Task rows without a Project are dropped, later Tasks are left for their own
    /// day, and the printed agenda carries the busy window and submission time.
    #[test]
    fn tasks_join_the_day_they_fall_due() {
        let (day, start, end, now) = dates(
            "2026-11-24",
            chrono_tz::America::New_York,
            "2026-11-24T15:00:00Z".parse().unwrap(),
        )
        .unwrap();
        let mut report = assemble(
            day,
            start,
            end,
            now,
            Ok(json!({"complete": true, "deadlines": []})),
            Ok(json!([])),
        );
        let task = |title: &str, due: Value| {
            json!({"id": title, "title": title, "state": "todo", "due_on": due,
                "project_code": "sample-litigation", "project_id": "p-1"})
        };
        let mut orphan = task("Orphan", json!("2026-11-24"));
        orphan["project_code"] = Value::Null;
        let mut tasks = task::HostTasks::default();
        tasks.rows.extend([
            orphan,
            task("Today", json!("2026-11-24")),
            task("Late", json!("2026-11-20")),
            task("Later", json!("2026-12-24")),
            task("Undated", Value::Null),
        ]);
        append_tasks(&mut report, "https://navigator.example.com", day, Ok(tasks));
        let titles = |field: &str| -> Vec<String> {
            let rows = report[field].as_array().unwrap();
            rows.iter().map(|row| row["title"].to_string()).collect()
        };
        assert_eq!(titles("entries"), ["\"Today\""]);
        assert_eq!(titles("overdue"), ["\"Late\""]);
        assert_eq!(report["undated_tasks"][0]["count"], 1);
        assert_eq!(report["complete"], true);
        report["entries"][0]["submit_by"] = json!("1:00 PM");
        report["entries"][0]["at_risk"] = json!(true);
        report["entries"][0]["blocker"] = json!({"next_action": "Confirm the synthetic exhibits"});
        report["entries"][0]["busy_window"] = json!(["9:00 AM", "10:00 AM"]);
        print(&report);
    }
}
