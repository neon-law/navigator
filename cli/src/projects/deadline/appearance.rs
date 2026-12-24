//! Read the operative evidence already recorded on a court Deadline.

use std::process::ExitCode;

use anyhow::{anyhow, ensure, Result};
use chrono::{DateTime, Utc};
use model::project_deadlines::{is_court_hearing, HearingAttendance, HearingMode};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::remote;

use super::super::deadline_brief::{project_deadlines, Deadline};

pub async fn run(host: Option<&str>, project: Option<&str>, deadline: Uuid) -> ExitCode {
    super::finish(read(host, project, deadline).await)
}

async fn read(host: Option<&str>, project: Option<&str>, deadline: Uuid) -> Result<Value> {
    let (base, token, project_id, code) = super::coordinates_with_code(host, project).await?;
    let client = remote::authenticated_client_builder(&base)?.build()?;
    let row = project_deadlines(&client, &base, &token, project_id)
        .await?
        .into_iter()
        .find(|row| row.id == deadline && row.project_id == project_id)
        .ok_or_else(|| anyhow!("No such Deadline on the requested Project"))?;
    plan(&row, &code, Utc::now())
}

fn plan(row: &Deadline, project: &str, now: DateTime<Utc>) -> Result<Value> {
    let category = row.category.as_deref().and_then(|value| value.parse().ok());
    ensure!(
        is_court_hearing(&row.calendar_role, category),
        "This Deadline is not a court hearing"
    );
    let starts_at = DateTime::parse_from_rfc3339(&row.due_at)?;
    let attendance = row
        .hearing
        .as_ref()
        .and_then(|hearing| hearing.attendance.as_ref());
    let mode = attendance.map_or(HearingMode::Unknown, HearingAttendance::mode);
    let evidence = row.source_document_id.is_some() || !row.source.trim().is_empty();
    let request_cutoff = attendance.and_then(|attendance| attendance.request_cutoff);
    let next_step = if row.status != "open" || starts_at <= now {
        "review_hearing_status"
    } else if !evidence || mode == HearingMode::Unknown {
        "review_operative_attendance_instructions"
    } else if request_cutoff.is_some_and(|cutoff| cutoff <= now) {
        "review_passed_request_cutoff"
    } else {
        "verify_registration_requirements_with_the_court"
    };
    Ok(json!({
        "deadline_id": row.id,
        "project_code": project,
        "title": row.title,
        "deadline_status": row.status,
        "scheduled_at": starts_at,
        "owner_person_id": row.owner_person_id,
        "authority": row.authority,
        "source": row.source,
        "source_document_id": row.source_document_id,
        "attendance": attendance,
        "attendance_mode": mode,
        "registration": "unsupported_provider",
        "next_step": next_step,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_preserves_condition_and_deadline_without_claiming_registration() {
        let row = serde_json::from_value(json!({
            "id": Uuid::nil(), "project_id": Uuid::nil(), "status": "open",
            "due_at": "2027-01-02T12:00:00-08:00", "calendar_role": "hearing",
            "source": "Synthetic hearing notice",
            "hearing": {"attendance": {"mode": "remote", "remote_allowed": true,
                         "request_cutoff": "2027-01-01T12:00:00-08:00"}}
        }))
        .unwrap();
        let before = plan(
            &row,
            "sample-litigation",
            "2027-01-01T19:59:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(
            before["attendance"]["request_cutoff"],
            "2027-01-01T12:00:00-08:00"
        );
        assert_eq!(
            before["next_step"],
            "verify_registration_requirements_with_the_court"
        );
        assert_eq!(before["registration"], "unsupported_provider");
        let after = plan(
            &row,
            "sample-litigation",
            "2027-01-01T20:01:00Z".parse().unwrap(),
        )
        .unwrap();
        assert_eq!(after["next_step"], "review_passed_request_cutoff");
    }

    fn hearing(status: &str, source: &str, attendance: &Value) -> Deadline {
        serde_json::from_value(json!({
            "id": Uuid::from_u128(7), "project_id": Uuid::from_u128(8), "status": status,
            "due_at": "2027-01-02T12:00:00-08:00", "calendar_role": "hearing",
            "source": source, "hearing": {"attendance": attendance},
        }))
        .unwrap()
    }

    #[test]
    fn the_next_step_asks_for_review_until_the_record_supports_registration() {
        let now = "2027-01-01T00:00:00Z".parse().unwrap();
        let remote = json!({"mode": "remote", "remote_allowed": true});
        let step =
            |row: &Deadline| plan(row, "sample-litigation", now).unwrap()["next_step"].clone();
        assert_eq!(
            step(&hearing("completed", "Synthetic notice", &remote)),
            "review_hearing_status"
        );
        assert_eq!(
            step(&hearing("open", "  ", &remote)),
            "review_operative_attendance_instructions"
        );
        let unknown = plan(
            &hearing("open", "Synthetic notice", &Value::Null),
            "sample-litigation",
            now,
        )
        .unwrap();
        assert_eq!(
            unknown["next_step"],
            "review_operative_attendance_instructions"
        );
        assert_eq!(unknown["attendance"], Value::Null);

        let mut task = hearing("open", "Synthetic notice", &Value::Null);
        task.calendar_role = "task".into();
        task.hearing = None;
        let error = plan(&task, "sample-litigation", now)
            .unwrap_err()
            .to_string();
        assert_eq!(error, "This Deadline is not a court hearing");
    }

    #[tokio::test]
    async fn the_command_reads_only_a_deadline_on_the_requested_project() {
        use crate::projects::test_login::{answer, site};
        let project = Uuid::from_u128(8);
        let (server, _login) = site(json!([{"id": project, "code": "sample-litigation"}])).await;
        let host = server.uri();
        let row = json!({
            "id": Uuid::from_u128(7), "project_id": project, "status": "open",
            "due_at": "2027-01-02T12:00:00-08:00", "calendar_role": "hearing",
            "source": "Synthetic notice",
        });
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{project}/deadlines"),
            200,
            json!([row]),
        )
        .await;
        let read_one = |id| read(Some(&host), Some("sample-litigation"), id);
        let found = read_one(Uuid::from_u128(7)).await.unwrap();
        assert_eq!(found["project_code"], "sample-litigation");
        assert_eq!(found["deadline_id"], Uuid::from_u128(7).to_string());
        let error = read_one(Uuid::from_u128(9)).await.unwrap_err().to_string();
        assert_eq!(error, "No such Deadline on the requested Project");
        assert_eq!(
            run(Some(&host), Some("sample-litigation"), Uuid::from_u128(9)).await,
            ExitCode::FAILURE
        );
    }

    #[test]
    fn a_row_is_a_hearing_by_its_category_when_it_carries_one() {
        let mut row = hearing(
            "open",
            "Synthetic hearing notice",
            &json!({"mode": "remote"}),
        );
        let now = "2027-01-01T12:00:00Z".parse().unwrap();
        row.category = Some("not-a-category".into());
        assert_eq!(plan(&row, "sample", now).unwrap()["project_code"], "sample");
    }
}
