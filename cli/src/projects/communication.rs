//! `navigator project communication create|list` — log a call as an
//! internal-note [Communication](../../../docs/glossary/communication.md),
//! an email with its source and receipt relation, or an SMS, and read the firm view of
//! the log back.
//!
//! Communications stay server-only: no pointer is written under
//! `documents/`, and `project sync` carries none. The Project comes from
//! `navigator.yaml` the way `project deadline` reads it; `create --dry-run`
//! prints the request and sends nothing.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    projects::{manifest, surfaces},
    remote,
};

pub(super) async fn coordinates(
    host: Option<&str>,
    project: Option<&str>,
) -> Result<(String, String, Uuid)> {
    let local = manifest::read(Path::new("."));
    let project = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?;
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let (base, token) = remote::resolve(host)?;
    let id = surfaces::resolve_project_id(&base, &token, project).await?;
    Ok((base, token, id))
}

#[derive(Debug, thiserror::Error)]
#[error("communication {action} refused: {status} {body}")]
struct CommunicationRefused {
    action: String,
    status: reqwest::StatusCode,
    body: String,
}

async fn call(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = request
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("{action} communication"))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read communication response")?;
    if !status.is_success() {
        return Err(CommunicationRefused {
            action: action.to_owned(),
            status,
            body,
        }
        .into());
    }
    serde_json::from_str(&body).context("parse communication response")
}

fn finish(result: Result<Value>) -> ExitCode {
    match result {
        Ok(row) => {
            println!("{row}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project communication: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn meeting_command(
    host: Option<&str>,
    project: Option<&str>,
    summary: Option<(Uuid, &Path)>,
) -> ExitCode {
    finish(async {
        let (base, token, id) = coordinates(host,project).await?;
        let (action, payload) = match summary {
            Some((meeting, file)) => ("share-summary", json!({"meeting":meeting,"summary":std::fs::read_to_string(file).context("read reviewed summary")?})),
            None => ("import-meetings", json!({})),
        };
        call(reqwest::Client::new().post(format!("{base}/app/api/projects/{id}/communications/{action}")).bearer_auth(token).json(&payload),action).await
    }.await)
}

#[derive(Default)]
pub struct ThreadFilter<'a> {
    pub by_thread: bool,
    pub unfiled: bool,
    pub role: Option<&'a str>,
}

pub async fn list(
    host: Option<&str>,
    project: Option<&str>,
    channel: Option<&str>,
    direction: Option<&str>,
    attachments: bool,
    threads: ThreadFilter<'_>,
) -> ExitCode {
    finish(
        async {
            let (base, token, id) = coordinates(host, project).await?;
            let mut request = reqwest::Client::new()
                .get(format!("{base}/app/api/projects/{id}/communications"))
                .bearer_auth(token);
            // The door filters server-side; the CLI composes what it was
            // given (AC10's read joins attachments in the same response).
            let mut parameters = Vec::new();
            if let Some(channel) = channel.map(str::trim).filter(|c| !c.is_empty()) {
                parameters.push(("channel", channel.to_string()));
            }
            if let Some(direction) = direction.map(str::trim).filter(|d| !d.is_empty()) {
                parameters.push(("direction", direction.to_string()));
            }
            if attachments {
                parameters.push(("attachments", "true".to_string()));
            }
            if threads.by_thread || threads.unfiled {
                parameters.push(("by_thread", true.to_string()));
            }
            if threads.unfiled {
                parameters.push(("unfiled", true.to_string()));
            }
            if let Some(role) = threads.role {
                parameters.push(("role", role.to_string()));
            }
            if !parameters.is_empty() {
                request = request.query(&parameters);
            }
            call(request, "list").await
        }
        .await,
    )
}

pub async fn outbound_call(host: Option<&str>, project: Option<&str>, input: Value) -> ExitCode {
    finish(
        async {
            let (base, token, id) = coordinates(host, project).await?;
            call(
                remote::authenticated_client_builder(&base)?
                    .build()?
                    .post(format!(
                        "{base}/app/api/projects/{id}/communications/outbound-call"
                    ))
                    .bearer_auth(token)
                    .json(&input),
                "place outbound call",
            )
            .await
        }
        .await,
    )
}

pub async fn preview_call(host: Option<&str>, project: Option<&str>, input: Value) -> ExitCode {
    finish(
        async {
            let (base, token, id) = coordinates(host, project).await?;
            call(
                reqwest::Client::new()
                    .post(format!(
                        "{base}/app/api/projects/{id}/communications/call-preview"
                    ))
                    .bearer_auth(token)
                    .json(&input),
                "preview call",
            )
            .await
        }
        .await,
    )
}

pub async fn slack_note(
    host: Option<&str>,
    project: Option<&str>,
    request_id: Uuid,
    body_file: &Path,
) -> ExitCode {
    finish(
        async {
            let body =
                std::fs::read_to_string(body_file).context("read the approved Slack note")?;
            let (base, token, id) = coordinates(host, project).await?;
            call(
                remote::authenticated_client_builder(&base)?
                    .build()?
                    .post(format!(
                        "{base}/app/api/projects/{id}/communications/slack-note"
                    ))
                    .bearer_auth(token)
                    .json(&json!({"request_id":request_id,"body":body})),
                "post private Slack note",
            )
            .await
        }
        .await,
    )
}

pub async fn freshness(host: Option<&str>, project: Option<&str>) -> ExitCode {
    finish(
        async {
            let (base, token, id) = coordinates(host, project).await?;
            let mut status = call(
                reqwest::Client::new()
                    .get(format!("{base}/app/api/projects/{id}/status"))
                    .bearer_auth(token),
                "read client update",
            )
            .await?;
            let freshness = status
                .as_object_mut()
                .and_then(|fields| fields.remove("client_update"))
                .context("the deployment did not return client update freshness")?;
            if let Some(error) = freshness.get("error").and_then(Value::as_str) {
                return Err(anyhow!("{error}"));
            }
            Ok(freshness)
        }
        .await,
    )
}

pub async fn retire(host: Option<&str>, project: Option<&str>, id: Uuid, reason: &str) -> ExitCode {
    revise(host, project, id, "retire", &json!({"reason": reason})).await
}

/// Correct a filed email's direction (and with it its channel), keeping the
/// earlier values in the Communication's history.
pub async fn correct(
    host: Option<&str>,
    project: Option<&str>,
    id: Uuid,
    direction: &str,
    counterparty: Option<&str>,
    reason: &str,
) -> ExitCode {
    let body = json!({"direction": direction, "counterparty": counterparty, "reason": reason});
    revise(host, project, id, "correct", &body).await
}

async fn revise(
    host: Option<&str>,
    project: Option<&str>,
    id: Uuid,
    verb: &str,
    body: &Value,
) -> ExitCode {
    finish(
        async {
            let (base, token, project) = coordinates(host, project).await?;
            call(
                reqwest::Client::new()
                    .post(format!(
                        "{base}/app/api/projects/{project}/communications/{id}/{verb}"
                    ))
                    .bearer_auth(token)
                    .json(body),
                verb,
            )
            .await
        }
        .await,
    )
}

#[derive(serde::Serialize)]
pub struct MailingProof {
    pub article_number: String,
    pub mailed_on: chrono::NaiveDate,
    pub check_on: Option<chrono::NaiveDate>,
    pub kind: String,
    pub receipt_message: Uuid,
    pub document: Uuid,
}

pub async fn record_mailing_proof(
    host: Option<&str>,
    project: Option<&str>,
    packet: Uuid,
    proof: MailingProof,
) -> ExitCode {
    finish(
        async {
            let (base, token, project) = coordinates(host, project).await?;
            call(
                reqwest::Client::new()
                    .post(format!(
                        "{base}/app/api/projects/{project}/communications/{packet}/mailing-proof"
                    ))
                    .bearer_auth(token)
                    .json(&proof),
                "record mailing proof",
            )
            .await
        }
        .await,
    )
}

/// What `navigator project communication create` logs.
#[derive(Debug, Clone, Default)]
pub struct NewCommunication {
    pub channel: String,
    pub direction: String,
    pub counterparty: String,
    pub role: Option<String>,
    pub at: String,
    pub duration: Option<i64>,
    pub body_file: PathBuf,
    pub recorded: String,
    pub meet_and_confer: Option<String>,
    pub agreements: Vec<String>,
    pub confirms: Option<Uuid>,
    pub acknowledges: Option<Uuid>,
    pub source_ref: Option<String>,
    pub asset_id: Option<Uuid>,
    pub client_visible: bool,
    pub subject: Option<String>,
}

fn create_body(new: &NewCommunication) -> Result<Value> {
    let body = std::fs::read_to_string(&new.body_file)
        .with_context(|| format!("read {}", new.body_file.display()))?;
    if body.trim().is_empty() && !(new.channel == "sms" && new.asset_id.is_some()) {
        return Err(anyhow!("{} is empty", new.body_file.display()));
    }
    let mut request = json!({
        "channel": new.channel,
        "direction": new.direction,
        "counterparty": new.counterparty,
        "at": new.at,
        "body": body,
    });
    if let Some(role) = &new.role {
        request["role"] = json!(role);
    }
    if let Some(asset_id) = new.asset_id {
        request["asset_id"] = json!(asset_id);
    }
    if let Some(source_ref) = &new.source_ref {
        request["source_ref"] = json!(source_ref);
    }
    if let Some(acknowledges) = new.acknowledges {
        request["acknowledges"] = json!(acknowledges);
    }
    if new.channel == "call" {
        request["role"] = json!(new.role.clone().unwrap_or_else(|| "other".to_string()));
        request["recorded"] = json!(new.recorded);
        if let Some(minutes) = new.duration {
            request["duration_minutes"] = json!(minutes);
        }
        if let Some(issue) = &new.meet_and_confer {
            request["meet_and_confer"] = json!(issue);
        }
        if !new.agreements.is_empty() {
            request["agreements"] = json!(new.agreements);
        }
    } else if let Some(confirms) = new.confirms {
        request["confirms"] = json!(confirms);
    }
    if new.client_visible && matches!(new.channel.as_str(), "call" | "sms") {
        request["client_visible"] = json!(true);
    }
    if let Some(subject) = &new.subject {
        request["subject"] = json!(subject);
    }
    Ok(request)
}

pub async fn create(
    host: Option<&str>,
    project: Option<&str>,
    new: NewCommunication,
    dry_run: bool,
) -> ExitCode {
    finish(
        async {
            if dry_run {
                let body = create_body(&new)?;
                eprintln!(
                    "dry run: `navigator project communication create` would send this and write nothing"
                );
                return Ok(body);
            }
            let row = create_row(host, project, &new).await?;
            if let Some(ids) = row.get("possible_duplicate_ids") {
                eprintln!("Possible duplicate Communications on this Project: {ids}");
            }
            Ok(row)
        }
        .await,
    )
}

/// Log `new` on the Project and return the stored Communication.
///
/// # Errors
///
/// When the body file cannot be read, the Project cannot be resolved, or
/// the server refuses the row.
pub async fn create_row(
    host: Option<&str>,
    project: Option<&str>,
    new: &NewCommunication,
) -> Result<Value> {
    let body = create_body(new)?;
    let (base, token, id) = coordinates(host, project).await?;
    let result = call(
        reqwest::Client::new()
            .post(format!("{base}/app/api/projects/{id}/communications"))
            .bearer_auth(&token)
            .json(&body),
        "create",
    )
    .await;
    match result {
        Err(error)
            if error
                .downcast_ref::<CommunicationRefused>()
                .is_some_and(|refusal| {
                    matches!(
                        refusal.status,
                        reqwest::StatusCode::FORBIDDEN | reqwest::StatusCode::NOT_FOUND
                    )
                }) =>
        {
            if let Ok(identity) = crate::login::fetch_whoami(&base, &token).await {
                return Err(error.context(format!("signed in as {}", identity.label())));
            }
            Err(error)
        }
        other => other,
    }
}

/// What `navigator project communication note` logs (LAW-230).
#[derive(Debug, Clone)]
pub struct NewNote {
    pub body_file: PathBuf,
    pub subject: Option<String>,
}

fn note_body(new: &NewNote, at: &str) -> Result<Value> {
    let body = std::fs::read_to_string(&new.body_file)
        .with_context(|| format!("read {}", new.body_file.display()))?;
    if body.trim().is_empty() {
        return Err(anyhow!("{} is empty", new.body_file.display()));
    }
    let mut request = json!({
        "channel": "note",
        "direction": "internal",
        "at": at,
        "body": body,
    });
    if let Some(subject) = &new.subject {
        request["subject"] = json!(subject);
    }
    Ok(request)
}

/// Log a firm-internal matter note (LAW-230). A note has no counterparty
/// and no client visibility — it renders on the workbench's Notes tab and
/// never on a client view.
pub async fn note(
    host: Option<&str>,
    project: Option<&str>,
    new: NewNote,
    dry_run: bool,
) -> ExitCode {
    finish(
        async {
            let at = chrono::Utc::now().to_rfc3339();
            let body = note_body(&new, &at)?;
            if dry_run {
                eprintln!(
                    "dry run: `navigator project communication note` would send this and write nothing"
                );
                return Ok(body);
            }
            let (base, token, id) = coordinates(host, project).await?;
            call(
                reqwest::Client::new()
                    .post(format!("{base}/app/api/projects/{id}/communications"))
                    .bearer_auth(token)
                    .json(&body),
                "create",
            )
            .await
        }
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::{call, create_body, finish, note_body, NewCommunication, NewNote};
    use anyhow::anyhow;
    use std::process::ExitCode;

    #[test]
    fn a_call_carries_its_structure_and_an_email_carries_what_it_confirms() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("call.md");
        std::fs::write(&note, "Discussed the schedule.\n").unwrap();
        let call = create_body(&NewCommunication {
            channel: "call".into(),
            direction: "outbound".into(),
            counterparty: "counsel@example.com".into(),
            role: Some("opposing_counsel".into()),
            at: "2026-10-09T15:00:00-07:00".into(),
            duration: Some(20),
            body_file: note.clone(),
            recorded: "none".into(),
            meet_and_confer: Some("Set One".into()),
            agreements: vec!["Extend to 2026-11-02".into()],
            ..NewCommunication::default()
        })
        .unwrap();
        assert_eq!(call["role"], "opposing_counsel");
        assert_eq!(call["duration_minutes"], 20);
        assert_eq!(call["agreements"][0], "Extend to 2026-11-02");
        assert!(call.get("confirms").is_none());

        let id = uuid::Uuid::now_v7();
        let email = create_body(&NewCommunication {
            channel: "email_outbound".into(),
            direction: "outbound".into(),
            counterparty: "counsel@example.com".into(),
            at: "2026-10-09T16:00:00-07:00".into(),
            body_file: note,
            confirms: Some(id),
            ..NewCommunication::default()
        })
        .unwrap();
        assert_eq!(email["confirms"], id.to_string());
        assert!(email.get("role").is_none());

        std::fs::write(dir.path().join("empty.md"), "  \n").unwrap();
        assert!(create_body(&NewCommunication {
            channel: "call".into(),
            body_file: dir.path().join("empty.md"),
            ..NewCommunication::default()
        })
        .is_err());
    }
    #[test]
    fn a_photo_only_text_carries_the_channel_direction_and_asset() {
        let dir = tempfile::tempdir().unwrap();
        let body = dir.path().join("empty.md");
        std::fs::write(&body, "").unwrap();
        let asset_id = uuid::Uuid::now_v7();
        let request = create_body(&NewCommunication {
            channel: "sms".into(),
            direction: "inbound".into(),
            counterparty: "Synthetic Client".into(),
            body_file: body,
            asset_id: Some(asset_id),
            ..NewCommunication::default()
        })
        .unwrap();
        assert_eq!(request["channel"], "sms");
        assert_eq!(request["direction"], "inbound");
        assert_eq!(request["asset_id"], asset_id.to_string());
        assert_eq!(request["body"], "");
    }

    #[test]
    fn a_note_is_internal_without_a_counterparty() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("note.md");
        std::fs::write(&note, "Client confirmed the schedule.\n").unwrap();
        let request = note_body(
            &NewNote {
                body_file: note,
                subject: Some("Call notes".into()),
            },
            "2026-10-30T17:00:00+00:00",
        )
        .unwrap();
        assert_eq!(request["channel"], "note");
        assert_eq!(request["direction"], "internal");
        assert_eq!(request["subject"], "Call notes");
        assert_eq!(request["at"], "2026-10-30T17:00:00+00:00");
        assert!(request.get("counterparty").is_none());
        assert!(request.get("client_visible").is_none());

        std::fs::write(dir.path().join("empty.md"), "  \n").unwrap();
        assert!(note_body(
            &NewNote {
                body_file: dir.path().join("empty.md"),
                subject: None,
            },
            "2026-10-30T17:00:00+00:00",
        )
        .is_err());
    }

    #[test]
    fn email_request_preserves_source_role_and_receipt_link() {
        let dir = tempfile::tempdir().unwrap();
        let body = dir.path().join("receipt.md");
        std::fs::write(&body, "Receipt acknowledged.").unwrap();
        let target = uuid::Uuid::now_v7();
        let email = create_body(&NewCommunication {
            channel: "email_inbound".into(),
            direction: "inbound".into(),
            role: Some("opposing_counsel".into()),
            source_ref: Some("gmail:synthetic/receipt".into()),
            acknowledges: Some(target),
            body_file: body,
            ..NewCommunication::default()
        })
        .unwrap();
        assert_eq!(email["role"], "opposing_counsel");
        assert_eq!(email["source_ref"], "gmail:synthetic/receipt");
        assert_eq!(email["acknowledges"], target.to_string());
    }

    #[test]
    fn a_call_report_carries_its_duration_agreements_and_visibility() {
        let dir = tempfile::tempdir().unwrap();
        let body = dir.path().join("notes.md");
        std::fs::write(&body, "Discussed the meet and confer.").unwrap();
        let call = create_body(&NewCommunication {
            channel: "call".into(),
            direction: "outbound".into(),
            counterparty: "Opposing counsel".into(),
            role: Some("opposing_counsel".into()),
            at: "2026-10-30T15:00:00+00:00".into(),
            duration: Some(45),
            body_file: body,
            recorded: "no".into(),
            meet_and_confer: Some("VR-2026-000123".into()),
            agreements: vec!["Extend the deadline one week".into()],
            client_visible: true,
            subject: Some("Meet and confer held".into()),
            ..NewCommunication::default()
        })
        .unwrap();
        assert_eq!(call["role"], "opposing_counsel");
        assert_eq!(call["recorded"], "no");
        assert_eq!(call["duration_minutes"], 45);
        assert_eq!(call["meet_and_confer"], "VR-2026-000123");
        assert_eq!(call["agreements"][0], "Extend the deadline one week");
        assert_eq!(call["client_visible"], true);
        assert_eq!(call["subject"], "Meet and confer held");
        // A call never names a receipt relation.
        assert!(call.get("confirms").is_none());
        assert!(call.get("acknowledges").is_none());
    }

    #[test]
    fn an_email_receipt_carries_its_confirms_relation() {
        let dir = tempfile::tempdir().unwrap();
        let body = dir.path().join("email.md");
        std::fs::write(&body, "The executed filing is attached.").unwrap();
        let confirmed = uuid::Uuid::now_v7();
        let email = create_body(&NewCommunication {
            channel: "email_outbound".into(),
            direction: "outbound".into(),
            counterparty: "Clerk".into(),
            at: "2026-10-30T16:00:00+00:00".into(),
            body_file: body,
            confirms: Some(confirmed),
            ..NewCommunication::default()
        })
        .unwrap();
        assert_eq!(email["confirms"], confirmed.to_string());
        // A call-only field stays off an email.
        assert!(email.get("duration_minutes").is_none());
        assert!(email.get("client_visible").is_none());
    }

    #[test]
    fn an_empty_or_missing_body_file_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let blank = dir.path().join("blank.md");
        std::fs::write(&blank, "  \n").unwrap();
        let empty = create_body(&NewCommunication {
            body_file: blank.clone(),
            ..NewCommunication::default()
        })
        .unwrap_err();
        assert!(empty
            .to_string()
            .contains(blank.display().to_string().as_str()));

        let absent = create_body(&NewCommunication {
            body_file: dir.path().join("absent.md"),
            ..NewCommunication::default()
        })
        .unwrap_err();
        assert!(absent.to_string().contains("absent.md"));
    }

    #[test]
    fn a_note_optionally_names_its_subject() {
        let dir = tempfile::tempdir().unwrap();
        let body = dir.path().join("note.md");
        std::fs::write(&body, "Called the client back; she will review the draft.").unwrap();
        let note = note_body(
            &NewNote {
                body_file: body,
                subject: Some("Client call-back".into()),
            },
            "2026-10-30T16:30:00+00:00",
        )
        .unwrap();
        assert_eq!(note["channel"], "note");
        assert_eq!(note["direction"], "internal");
        assert_eq!(note["subject"], "Client call-back");

        let plain = dir.path().join("plain.md");
        std::fs::write(&plain, "").unwrap();
        let error = note_body(
            &NewNote {
                body_file: plain,
                subject: None,
            },
            "2026-10-30T16:30:00+00:00",
        )
        .unwrap_err();
        assert!(error.to_string().contains("is empty"));
    }

    #[test]
    fn finish_maps_the_result_to_an_exit_code() {
        assert_eq!(
            finish(Ok(serde_json::json!({"channel": "note"}))),
            ExitCode::SUCCESS
        );
        assert_eq!(finish(Err(anyhow!("boom"))), ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_failed_or_refused_call_names_its_action() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/app/api/projects/00000000-0000-0000-0000-000000000000/communications",
            ))
            .respond_with(ResponseTemplate::new(500).set_body_string("no such matter"))
            .mount(&server)
            .await;
        let error = call(
            reqwest::Client::new().get(format!(
                "{}/app/api/projects/00000000-0000-0000-0000-000000000000/communications",
                server.uri()
            )),
            "list",
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("communication list refused"),
            "{error}"
        );

        // A connection failure is also named, not swallowed.
        let unreachable = call(
            reqwest::Client::new().get("http://127.0.0.1:1/app/api/projects/x/communications"),
            "list",
        )
        .await
        .unwrap_err();
        assert!(
            unreachable.to_string().contains("list communication"),
            "{unreachable}"
        );
    }

    /// A forbidden create names the signed-in identity, so the lawyer can see
    /// which account the Project refused.
    #[tokio::test]
    async fn a_forbidden_create_names_the_signed_in_account() {
        let project = uuid::Uuid::now_v7();
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project, "code": "sample-matter"}
        ]))
        .await;
        crate::projects::test_login::answer(
            &server,
            "POST",
            &format!("/app/api/projects/{project}/communications"),
            403,
            serde_json::json!({"error": "forbidden"}),
        )
        .await;
        crate::projects::test_login::answer(
            &server,
            "GET",
            "/auth/cli/whoami",
            200,
            serde_json::json!({"email": "lawyer@example.test", "role": "lawyer", "exp": 0}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let body_file = dir.path().join("note.md");
        std::fs::write(&body_file, "Synthetic call summary.").unwrap();
        let new = super::NewCommunication {
            channel: "email".into(),
            direction: "inbound".into(),
            counterparty: "client@example.test".into(),
            role: None,
            at: "2026-12-01T12:00:00Z".into(),
            duration: None,
            body_file,
            recorded: "no".into(),
            meet_and_confer: None,
            agreements: Vec::new(),
            confirms: None,
            acknowledges: None,
            source_ref: None,
            asset_id: None,
            client_visible: false,
            subject: None,
        };
        let error = super::create_row(Some(&server.uri()), Some("sample-matter"), &new)
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("signed in as lawyer@example.test (lawyer)"),
            "{message}"
        );
        assert!(message.contains("403"), "{message}");
    }

    /// Each revision, meeting and note verb posts to its own route and maps
    /// the site's answer to an exit code.
    #[tokio::test]
    async fn revision_meeting_and_note_verbs_post_to_their_routes() {
        let project = uuid::Uuid::now_v7();
        let communication = uuid::Uuid::now_v7();
        let meeting = uuid::Uuid::now_v7();
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project, "code": "sample-matter"}
        ]))
        .await;
        let routes = format!("/app/api/projects/{project}/communications");
        for suffix in [
            format!("/{communication}/retire"),
            format!("/{communication}/correct"),
            "/import-meetings".to_owned(),
            "/share-summary".to_owned(),
            String::new(),
        ] {
            crate::projects::test_login::answer(
                &server,
                "POST",
                &format!("{routes}{suffix}"),
                200,
                serde_json::json!({"ok": true}),
            )
            .await;
        }
        let host = Some(server.uri());
        let host = host.as_deref();
        let matter = Some("sample-matter");
        let success = std::process::ExitCode::SUCCESS;
        assert_eq!(
            super::retire(host, matter, communication, "duplicate").await,
            success
        );
        assert_eq!(
            super::correct(host, matter, communication, "outbound", None, "typo").await,
            success
        );
        assert_eq!(super::meeting_command(host, matter, None).await, success);
        let dir = tempfile::tempdir().unwrap();
        let summary = dir.path().join("summary.md");
        std::fs::write(&summary, "Synthetic reviewed summary.").unwrap();
        assert_eq!(
            super::meeting_command(host, matter, Some((meeting, summary.as_path()))).await,
            success
        );
        assert_ne!(
            super::meeting_command(host, matter, Some((meeting, &dir.path().join("absent")))).await,
            success
        );
        let body_file = dir.path().join("note.md");
        std::fs::write(&body_file, "Synthetic internal note.").unwrap();
        let note = super::NewNote {
            body_file,
            subject: None,
        };
        assert_eq!(super::note(host, matter, note, false).await, success);
    }

    #[tokio::test]
    async fn a_note_previews_without_a_session_and_refuses_a_host_without_one() {
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        let dir = tempfile::tempdir().unwrap();
        let body_file = dir.path().join("note.md");
        std::fs::write(&body_file, "Called the court clerk.").unwrap();
        let new = || super::NewNote {
            body_file: body_file.clone(),
            subject: Some("Clerk call".into()),
        };
        assert_eq!(
            super::note(None, Some("sample-estate"), new(), true).await,
            std::process::ExitCode::SUCCESS
        );
        assert_ne!(
            super::note(
                Some("http://127.0.0.1:9"),
                Some("sample-estate"),
                new(),
                false
            )
            .await,
            std::process::ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn the_checkout_names_the_project_and_host_when_no_flag_does() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_checkout_names_the_project_and_host_when_no_flag_does"
        )) {
            return;
        }
        let id = uuid::Uuid::now_v7();
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": id, "code": "sample-matter"}
        ]))
        .await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let error = super::coordinates(None, None).await.unwrap_err();
        assert!(error.to_string().contains("pass --project"), "{error:#}");
        let manifest = format!(
            "project:\n  host: {}\n  name: sample-matter\n",
            server.uri()
        );
        std::fs::write("navigator.yaml", manifest).unwrap();
        let (base, _, found) = super::coordinates(None, None).await.unwrap();
        assert_eq!((base, found), (server.uri(), id));
    }

    #[tokio::test]
    async fn a_logged_call_keeps_its_role_and_an_unnamed_refusal_keeps_its_status() {
        let project = uuid::Uuid::now_v7();
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project, "code": "sample-matter"}
        ]))
        .await;
        let host = server.uri();
        let dir = tempfile::tempdir().unwrap();
        let body_file = dir.path().join("call.md");
        std::fs::write(&body_file, "Synthetic call summary.").unwrap();
        let mut new = super::NewCommunication {
            channel: "call".into(),
            direction: "inbound".into(),
            counterparty: "client@example.test".into(),
            role: None,
            at: "2026-12-01T12:00:00Z".into(),
            duration: Some(5),
            body_file,
            recorded: "no".into(),
            meet_and_confer: None,
            agreements: Vec::new(),
            confirms: None,
            acknowledges: None,
            source_ref: None,
            asset_id: None,
            client_visible: false,
            subject: None,
        };
        assert_eq!(super::create_body(&new).unwrap()["role"], "other");
        new.role = Some("court".into());
        assert_eq!(super::create_body(&new).unwrap()["role"], "court");

        // The site answers no identity, so the refusal stands on its own.
        let error = super::create_row(Some(&host), Some("sample-matter"), &new)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("404"), "{error:#}");
        let route = format!("/app/api/projects/{project}/communications");
        crate::projects::test_login::answer(
            &server,
            "POST",
            &route,
            200,
            serde_json::json!({"id": "logged"}),
        )
        .await;
        let row = super::create_row(Some(&host), Some("sample-matter"), &new)
            .await
            .unwrap();
        assert_eq!(row["id"], "logged");
        let note = super::NewNote {
            body_file: dir.path().join("absent.md"),
            subject: None,
        };
        let error = super::note_body(&note, "2026-12-01T12:00:00Z").unwrap_err();
        assert!(error.to_string().ends_with("absent.md"), "{error:#}");
    }
}
