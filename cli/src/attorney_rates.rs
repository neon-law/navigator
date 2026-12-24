//! Effective-dated Attorney Rates through the authenticated Navigator site.

use anyhow::{anyhow, Context, Result};
use chrono::NaiveDate;
use clap::Subcommand;
use serde_json::{json, Value};
use std::process::ExitCode;
use uuid::Uuid;

#[derive(Subcommand)]
pub enum RateAction {
    /// Add an hourly rate effective on the given date. Only a principal of the firm may.
    Set {
        /// The rate's timekeeper, by email or Person UUID. Defaults to you.
        #[arg(long)]
        attorney: Option<String>,
        #[arg(long)]
        cents_per_hour: i32,
        #[arg(long)]
        effective_on: NaiveDate,
    },
    /// Show the attorney's effective-dated rate history.
    List {
        /// The rate's timekeeper, by email or Person UUID. Defaults to you.
        #[arg(long)]
        attorney: Option<String>,
    },
}

#[derive(Clone, Copy)]
enum Scope {
    Firm,
    Project(Uuid),
}

/// Set or list one matter's rate history.
pub async fn project(host: Option<&str>, project: Option<&str>, action: RateAction) -> ExitCode {
    let result = async {
        let (host, code) = crate::projects::project_target(host, project)?;
        let (base, token) = crate::remote::resolve(host.as_deref())?;
        let project_id = crate::remote::visible_projects_on(&base, &token)
            .await?
            .into_iter()
            .find_map(|(id, candidate)| (candidate == code).then_some(id))
            .ok_or_else(|| anyhow!("Project is not available to this session"))?;
        operate(&base, &token, Scope::Project(project_id), action).await
    }
    .await;
    finish("project rate", result)
}

/// Set or list a Firm-wide default rate.
pub async fn firm(host: Option<&str>, action: RateAction) -> ExitCode {
    let result = async {
        let (base, token) = crate::remote::resolve(host)?;
        operate(&base, &token, Scope::Firm, action).await
    }
    .await;
    finish("firm rate", result)
}

async fn operate(base: &str, token: &str, scope: Scope, action: RateAction) -> Result<Value> {
    let attorney = match &action {
        RateAction::Set { attorney, .. } | RateAction::List { attorney } => attorney,
    };
    let person_id = match attorney.as_deref() {
        Some(identifier) => Some(person_id(base, token, identifier).await?),
        None => None,
    };
    let client = crate::remote::authenticated_client_builder(base)?.build()?;
    match action {
        RateAction::Set {
            cents_per_hour,
            effective_on,
            ..
        } => request(
            client
                .post(format!("{base}/app/api/attorney-rates"))
                .bearer_auth(token)
                .json(&json!({
                    "person_id": person_id,
                    "project_id": match scope { Scope::Firm => None, Scope::Project(id) => Some(id) },
                    "hourly_rate_cents": cents_per_hour,
                    "effective_on": effective_on,
                })),
            "set Attorney Rate",
        )
        .await,
        RateAction::List { .. } => {
            let mut url = reqwest::Url::parse(&format!("{base}/app/api/attorney-rates"))?;
            if let Some(person_id) = person_id {
                url.query_pairs_mut().append_pair("person_id", &person_id.to_string());
            }
            if let Scope::Project(project_id) = scope {
                url.query_pairs_mut()
                    .append_pair("project_id", &project_id.to_string());
            }
            let response = request(
                client.get(url).bearer_auth(token),
                "list Attorney Rates",
            )
            .await?;
            Ok(response)
        }
    }
}

async fn person_id(base: &str, token: &str, identifier: &str) -> Result<Uuid> {
    let email = identifier.trim();
    if let Ok(id) = Uuid::parse_str(email) {
        return Ok(id);
    }
    let mut url = reqwest::Url::parse(&format!("{base}/app/api/people"))?;
    url.query_pairs_mut()
        .append_pair("filter[email]", email)
        .append_pair("page[size]", "10");
    let directory = request(
        crate::remote::authenticated_client_builder(base)?
            .build()?
            .get(url)
            .bearer_auth(token),
        "find Attorney",
    )
    .await?;
    directory
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(|person| {
            let matches = person["email"]
                .as_str()
                .or_else(|| person.pointer("/attributes/email").and_then(Value::as_str))
                .is_some_and(|candidate| candidate.eq_ignore_ascii_case(email));
            matches
                .then(|| person.get("id").and_then(Value::as_str))
                .flatten()
                .and_then(|id| Uuid::parse_str(id).ok())
        })
        .ok_or_else(|| anyhow!("No Attorney matches the requested email"))
}

async fn request(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = request
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("{action} through Navigator"))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .with_context(|| format!("read {action} response"))?;
    if status == reqwest::StatusCode::FORBIDDEN && action == "set Attorney Rate" {
        return Err(anyhow!(
            "{action} refused: only the firm’s principals set or change rates, their own included"
        ));
    }
    if !status.is_success() {
        return Err(anyhow!("{action} refused: {status} {}", first_line(&body)));
    }
    serde_json::from_str(&body).with_context(|| format!("parse {action} response"))
}

fn first_line(body: &str) -> &str {
    body.lines().next().unwrap_or_default()
}

fn finish(command: &str, result: Result<Value>) -> ExitCode {
    let result = result.map(|value| serde_json::to_string_pretty(&value).unwrap_or_default());
    crate::billing::finish(command, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const EMAIL: &str = "lawyer@example.test";

    fn listed() -> RateAction {
        RateAction::List {
            attorney: Some(EMAIL.into()),
        }
    }

    fn set_rate() -> RateAction {
        RateAction::Set {
            attorney: Some(EMAIL.into()),
            cents_per_hour: 35_000,
            effective_on: NaiveDate::from_ymd_opt(2026, 4, 1).unwrap(),
        }
    }

    #[allow(clippy::needless_pass_by_value)]
    fn directory(rows: Value) -> Value {
        json!({"data": rows})
    }

    fn person(id: &str, email: &str) -> Value {
        json!({"id": id, "attributes": {"email": email}})
    }

    async fn mount_directory(server: &MockServer, rows: Value) {
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_json(directory(rows)))
            .mount(server)
            .await;
    }

    #[test]
    fn first_line_keeps_only_the_status_line() {
        assert_eq!(first_line(""), "");
        assert_eq!(first_line("rate overlap\nmore detail"), "rate overlap");
    }

    #[test]
    fn finish_exits_with_the_command_result() {
        assert_eq!(
            finish("project rate", Ok(json!({"hourly_rate_cents": 35000}))),
            ExitCode::SUCCESS
        );
        assert_eq!(
            finish(
                "firm rate",
                Err(anyhow!("set Attorney Rate refused: 422 overlap"))
            ),
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn project_and_firm_fail_before_a_session_is_required() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::project_and_firm_fail_before_a_session_is_required"
        )) {
            return;
        }
        let elsewhere = tempfile::tempdir().unwrap();
        std::env::set_current_dir(elsewhere.path()).unwrap();
        let error = crate::projects::project_target(None, None).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("run in a Project checkout or provide --project"),
            "{error}"
        );
        assert_eq!(project(None, None, listed()).await, ExitCode::FAILURE);

        let server = MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let path = crate::credentials::default_credentials_path();
        crate::credentials::save(&path, &crate::credentials::Credentials::default()).unwrap();
        assert_eq!(
            firm(None, listed()).await,
            ExitCode::FAILURE,
            "firm rate needs a stored login"
        );
        assert_eq!(
            project(Some(&server.uri()), Some("sample-matter"), listed()).await,
            ExitCode::FAILURE,
            "project rate reaches login only after the matter is named"
        );
        let error = crate::remote::resolve(None).unwrap_err();
        assert!(error.to_string().contains("no stored logins"), "{error:#}");
    }

    #[tokio::test]
    async fn set_and_list_use_the_matching_attorney_for_each_scope() {
        let server = MockServer::start().await;
        let attorney = Uuid::now_v7();
        let project_id = Uuid::now_v7();
        mount_directory(
            &server,
            json!([
                person("not-a-uuid", EMAIL),
                {"attributes": {"email": EMAIL}},
                person(&attorney.to_string(), "other@example.test"),
                {"id": attorney, "email": "Lawyer@Example.test"}
            ]),
        )
        .await;
        let saved = json!({"id": Uuid::now_v7(), "hourly_rate_cents": 35000});
        Mock::given(method("POST"))
            .and(path("/app/api/attorney-rates"))
            .and(body_json(json!({
                "person_id": attorney,
                "project_id": null,
                "hourly_rate_cents": 35000,
                "effective_on": "2026-04-01",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(&saved))
            .expect(1)
            .mount(&server)
            .await;
        let base = server.uri();
        let created = operate(&base, "test-token", Scope::Firm, set_rate())
            .await
            .unwrap();
        assert_eq!(created, saved);

        server.reset().await;
        let first = Uuid::now_v7();
        let second = Uuid::now_v7();
        mount_directory(
            &server,
            json!([
                person(&first.to_string(), EMAIL),
                person(&second.to_string(), EMAIL)
            ]),
        )
        .await;
        Mock::given(method("POST"))
            .and(path("/app/api/attorney-rates"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({"ok": true})))
            .mount(&server)
            .await;
        operate(&base, "test-token", Scope::Firm, set_rate())
            .await
            .unwrap();
        let posted = server.received_requests().await.unwrap();
        let body: Value = posted
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .unwrap();
        assert_eq!(body["person_id"], json!(first));

        server.reset().await;
        mount_directory(&server, json!([person(&attorney.to_string(), EMAIL)])).await;
        let history = json!({"data": [{"hourly_rate_cents": 35000}]});
        Mock::given(method("GET"))
            .and(path("/app/api/attorney-rates"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&history))
            .expect(1)
            .mount(&server)
            .await;
        let listed = operate(&base, "test-token", Scope::Project(project_id), listed())
            .await
            .unwrap();
        assert_eq!(listed, history);
        let requests = server.received_requests().await.unwrap();
        let rates = requests
            .iter()
            .find(|request| request.url.path() == "/app/api/attorney-rates")
            .unwrap();
        let query = rates.url.query().unwrap_or_default();
        assert!(query.contains(&attorney.to_string()), "{query}");
        assert!(query.contains(&project_id.to_string()), "{query}");
    }

    #[tokio::test]
    async fn a_person_id_or_default_scope_does_not_require_a_directory_search() {
        let server = MockServer::start().await;
        let attorney = Uuid::new_v4();
        let project = Uuid::new_v4();
        Mock::given(method("GET"))
            .and(path("/app/api/attorney-rates"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rates": []})))
            .expect(2)
            .mount(&server)
            .await;
        let base = server.uri();
        for attorney in [Some(attorney.to_string()), None] {
            operate(
                &base,
                "test-token",
                Scope::Project(project),
                RateAction::List { attorney },
            )
            .await
            .unwrap();
        }
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests.len(),
            2,
            "neither call consults the people directory"
        );
        assert!(requests[0]
            .url
            .query()
            .unwrap()
            .contains(&attorney.to_string()));
        assert!(!requests[1].url.query().unwrap().contains("person_id"));
    }

    #[tokio::test]
    async fn a_missing_attorney_or_refused_rate_names_the_failure() {
        let server = MockServer::start().await;
        let base = server.uri();
        for rows in [
            json!([]),
            json!([person(&Uuid::now_v7().to_string(), "other@example.test")]),
        ] {
            server.reset().await;
            mount_directory(&server, rows).await;
            let error = operate(&base, "test-token", Scope::Firm, listed())
                .await
                .unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("No Attorney matches the requested email"),
                "{error:#}"
            );
        }

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(404).set_body_string("unknown attorney\nmore"))
            .mount(&server)
            .await;
        let error = operate(&base, "test-token", Scope::Firm, listed())
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("find Attorney refused: 404"), "{message}");
        assert!(message.contains("unknown attorney"), "{message}");
        assert!(!message.contains("more"), "{message}");

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not-json"))
            .mount(&server)
            .await;
        let error = operate(&base, "test-token", Scope::Firm, set_rate())
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("parse find Attorney response"),
            "{error:#}"
        );

        server.reset().await;
        let attorney = Uuid::now_v7();
        mount_directory(&server, json!([person(&attorney.to_string(), EMAIL)])).await;
        Mock::given(method("POST"))
            .and(path("/app/api/attorney-rates"))
            .respond_with(ResponseTemplate::new(422).set_body_string("rate overlap"))
            .mount(&server)
            .await;
        let error = operate(
            &base,
            "test-token",
            Scope::Project(Uuid::now_v7()),
            set_rate(),
        )
        .await
        .unwrap_err();
        assert!(
            error.to_string().contains("set Attorney Rate refused: 422"),
            "{error:#}"
        );
        assert!(error.to_string().contains("rate overlap"), "{error:#}");

        server.reset().await;
        mount_directory(&server, json!([person(&attorney.to_string(), EMAIL)])).await;
        Mock::given(method("GET"))
            .and(path("/app/api/attorney-rates"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not-json"))
            .mount(&server)
            .await;
        let error = operate(&base, "test-token", Scope::Firm, listed())
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("parse list Attorney Rates response"),
            "{error:#}"
        );

        let error = operate("not a url", "test-token", Scope::Firm, listed())
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("relative URL"), "{error:#}");
    }

    #[tokio::test]
    async fn the_project_and_firm_commands_list_rates_for_a_signed_in_session() {
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let project_id = Uuid::from_u128(81);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!([{"id": project_id, "code": "acme"}])),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/attorney-rates"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"rates": []})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/attorney-rates"))
            .respond_with(ResponseTemplate::new(403).set_body_string("forbidden"))
            .mount(&server)
            .await;
        let list = || RateAction::List { attorney: None };
        assert_eq!(
            project(Some(&base), Some("acme"), list()).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            project(Some(&base), Some("beta"), list()).await,
            ExitCode::FAILURE
        );
        assert_eq!(firm(Some(&base), list()).await, ExitCode::SUCCESS);
        let set = RateAction::Set {
            attorney: Some(Uuid::from_u128(82).to_string()),
            cents_per_hour: 30_000,
            effective_on: NaiveDate::from_ymd_opt(2026, 5, 1).unwrap(),
        };
        let error = operate(&base, "synthetic-token", Scope::Firm, set)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("only the firm’s principals"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_lost_request_names_what_it_was_doing() {
        let lost = reqwest::Client::new().get("http://127.0.0.1:1/");
        let error = request(lost, "list Attorney Rates").await.unwrap_err();
        assert_eq!(error.to_string(), "list Attorney Rates through Navigator");
    }

    #[tokio::test]
    async fn a_rate_answer_cut_short_names_the_action() {
        let base = crate::test_paths::hangs_up_mid_body().await;
        let answer = request(reqwest::Client::new().get(base), "list Attorney Rates").await;
        let error = answer.unwrap_err().to_string();
        assert_eq!(error, "read list Attorney Rates response");
    }
}
