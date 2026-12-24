//! `navigator project notify-main-push --ci`: report one push to `main` to
//! the Project's private Slack channel from CI.
//!
//! Forgejo's `cd.yml` calls this after its `documents` and `seeds` steps to
//! make `POST /app/api/projects/{id}/events/main-push`. The run's OIDC token is exchanged
//! for the document-scoped session bound to this repository's live Project,
//! and the body carries the run's mechanism fields — a short SHA, the run
//! URL, the pusher's login, the outcome and the attempt — plus the subject
//! line of the checked-out `HEAD` commit, so the channel reads as a short log
//! of what changed.

use std::path::Path;

use anyhow::{anyhow, ensure, Context, Result};
use serde_json::{json, Value};

/// The gate outcome the workflow passes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Outcome {
    Pass,
    Fail,
}

impl Outcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
        }
    }
}

/// The run's mechanism fields, read from the runner's environment, and the
/// commit subject when one is known. The Forgejo runner exports `FORGEJO_*`
/// and the `GITHUB_*` compatibility names; either spelling is read.
fn event_body(
    get: impl Fn(&str) -> Option<String>,
    gate: Outcome,
    subject: Option<&str>,
) -> Result<Value> {
    let read = |names: &[&str]| {
        names
            .iter()
            .find_map(|name| get(name).filter(|value| !value.trim().is_empty()))
    };
    let sha = read(&["FORGEJO_SHA", "GITHUB_SHA"]).context("the run has no commit SHA")?;
    ensure!(
        sha.len() >= 7 && sha.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "the run's commit SHA is malformed"
    );
    let server =
        read(&["FORGEJO_SERVER_URL", "GITHUB_SERVER_URL"]).context("the run has no server URL")?;
    let repository =
        read(&["FORGEJO_REPOSITORY", "GITHUB_REPOSITORY"]).context("the run has no repository")?;
    // Forgejo's run page is addressed by the run number.
    let run =
        read(&["FORGEJO_RUN_NUMBER", "GITHUB_RUN_NUMBER"]).context("the run has no run number")?;
    let attempt: u32 = read(&["FORGEJO_RUN_ATTEMPT", "GITHUB_RUN_ATTEMPT"])
        .and_then(|attempt| attempt.parse().ok())
        .unwrap_or(1)
        .max(1);
    let author = read(&["FORGEJO_ACTOR", "GITHUB_ACTOR"]).context("the run has no actor")?;
    let mut body = json!({
        "short_sha": sha[..7].to_ascii_lowercase(),
        "run_url": format!("{}/{repository}/actions/runs/{run}", server.trim_end_matches('/')),
        "author_login": author,
        "gate": gate.as_str(),
        "run_attempt": attempt,
    });
    if let Some(subject) = subject.map(str::trim).filter(|subject| !subject.is_empty()) {
        body["subject"] = json!(subject);
    }
    Ok(body)
}

/// The subject line of the commit checked out in `dir`, or `None` when the
/// checkout is not a Git repository the runner can read. A missing subject
/// never blocks the notice; the server renders an event without one as it
/// always has.
fn head_subject(dir: &Path) -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["log", "-1", "--format=%s"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let subject = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!subject.is_empty()).then_some(subject)
}

/// Tries per notify request before the notice gives up.
const NOTIFY_ATTEMPTS: u32 = 3;
/// Wait before the nth retry of a notify request.
const NOTIFY_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(250);

/// One attempt of a notify request: the response body on success, classified
/// for the shared gate retry otherwise — a connect error, a timeout, or a
/// 500/502-504 status is transient; a 429 is waited out first; every other 4xx
/// is a deterministic refusal.
async fn attempt_notify(
    request: reqwest::RequestBuilder,
    what: &str,
) -> crate::remote::AttemptOutcome<Vec<u8>> {
    use crate::remote::{
        send_within_rate_limit, transient_status, transient_transport, AttemptOutcome,
    };
    let response = match send_within_rate_limit(request, what).await {
        Err(limited) => return AttemptOutcome::Terminal(limited.into()),
        Ok(Ok(response)) => response,
        Ok(Err(error)) if transient_transport(&error) => {
            return AttemptOutcome::Transient(anyhow::Error::new(error).context(what.to_owned()));
        }
        Ok(Err(error)) => {
            return AttemptOutcome::Terminal(anyhow::Error::new(error).context(what.to_owned()));
        }
    };
    let status = response.status();
    let body = match response.bytes().await {
        Ok(body) => body,
        Err(error) => {
            return AttemptOutcome::Terminal(anyhow::Error::new(error).context(what.to_owned()));
        }
    };
    if status.is_success() {
        return AttemptOutcome::Done(body.to_vec());
    }
    let failure = anyhow!(
        "{what} failed: {status}: {}",
        String::from_utf8_lossy(&body)
    );
    if transient_status(status) {
        AttemptOutcome::Transient(failure)
    } else {
        AttemptOutcome::Terminal(failure)
    }
}

/// Post `body` as the main-push event of the one Project the CI session sees.
/// Each request is retried before the notice gives up, so a one-off 503 or a
/// dropped connection does not silently swallow the notice.
async fn post(base: &str, token: &str, body: &Value) -> Result<()> {
    use crate::remote::retry_gate_call;
    let client = reqwest::Client::new();
    let list_what = "list the Project this run is bound to";
    let projects_body: Vec<u8> = retry_gate_call(NOTIFY_ATTEMPTS, NOTIFY_RETRY_DELAY, |_| {
        let request = client
            .get(format!("{base}/app/api/projects"))
            .bearer_auth(token);
        async move { attempt_notify(request, list_what).await }
    })
    .await?;
    let projects: Value = serde_json::from_slice(&projects_body)
        .with_context(|| "parse the projects list response".to_string())?;
    let id = projects
        .as_array()
        .and_then(|projects| projects.first())
        .and_then(|project| project["id"].as_str())
        .context("the CI session sees no Project")?
        .to_owned();
    retry_gate_call(NOTIFY_ATTEMPTS, NOTIFY_RETRY_DELAY, |_| {
        let request = client
            .post(format!("{base}/app/api/projects/{id}/events/main-push"))
            .bearer_auth(token)
            .json(body);
        async move { attempt_notify(request, "report the push to main").await }
    })
    .await?;
    Ok(())
}

/// Exchange the run's token, find the bound Project, and post the event.
pub async fn notify(dir: &Path, gate: Outcome) -> Result<()> {
    let manifest = super::manifest::read(dir).context("navigator.yaml is missing or invalid")?;
    let host = super::manifest::non_empty(manifest.host.as_deref())
        .ok_or_else(|| anyhow!("navigator.yaml has no host"))?;
    let subject = head_subject(dir);
    let runner = |name: &str| std::env::var(name).ok();
    let mut body = event_body(runner, gate, subject.as_deref())?;
    match forgejo_review(runner).await {
        Ok(Some(number)) => body["pull_request_number"] = json!(number),
        Ok(None) => (),
        Err(_) => {
            eprintln!("::warning::could not verify the pull request for the pushed Forgejo commit");
        }
    }
    if let Err(error) = send_notice(&host, &body).await {
        return warn_notice_lost(gate, error);
    }
    // The server has queued the notice for the Project's channel, to be
    // posted with the Firm's own Slack bot; a Firm that has not connected
    // Slack is refused above and warned about, never reported as delivered.
    println!(
        "Queued the main-push notice for the Project channel ({})",
        gate.as_str()
    );
    Ok(())
}

async fn forgejo_review(get: impl Fn(&str) -> Option<String>) -> Result<Option<u64>> {
    let Some(token) =
        get("NAVIGATOR_FORGEJO_ACTIONS_TOKEN").filter(|value| !value.trim().is_empty())
    else {
        return Ok(None);
    };
    let value = |forgejo, github| {
        [forgejo, github]
            .into_iter()
            .find_map(|name| get(name).filter(|value| !value.trim().is_empty()))
    };
    let root = value("FORGEJO_SERVER_URL", "GITHUB_SERVER_URL").context("missing forge origin")?;
    let repository =
        value("FORGEJO_REPOSITORY", "GITHUB_REPOSITORY").context("missing repository")?;
    let sha = value("FORGEJO_SHA", "GITHUB_SHA").context("missing commit")?;
    model::forgejo_governance::Forgejo::new(&root, &token)?
        .merged_pull_for_commit(&repository, &sha.to_ascii_lowercase())
        .await
}

/// The mint and the post, in order — the remote half of a notice.
async fn send_notice(host: &str, body: &Value) -> Result<()> {
    let (base, token) = crate::remote::resolve_ci_document(host).await?;
    post(&base, &token, body).await
}

/// A notice that never went out is still visible: a `::warning::`
/// annotation before the original error — the workflow, not this command, decides whether a lost
/// notice blocks the deployment.
fn warn_notice_lost(gate: Outcome, error: anyhow::Error) -> Result<()> {
    eprintln!(
        "::warning::could not report this push to the Project channel (gate: {}): {error:#}",
        gate.as_str()
    );
    Err(error)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        }
    }

    #[test]
    fn a_forgejo_run_reports_its_run_number_page_and_login() {
        let body = event_body(
            env(&[
                ("FORGEJO_ACTIONS", "true"),
                ("GITHUB_SHA", "ABCDEF0123456789abcdef0123456789abcdef01"),
                ("GITHUB_SERVER_URL", "https://forge.example/"),
                ("GITHUB_REPOSITORY", "example-firm/sample-estate"),
                ("GITHUB_RUN_NUMBER", "12"),
                ("GITHUB_ACTOR", "nick_s.law"),
            ]),
            Outcome::Fail,
            None,
        )
        .unwrap();
        assert_eq!(
            body,
            json!({
                "short_sha": "abcdef0",
                "run_url": "https://forge.example/example-firm/sample-estate/actions/runs/12",
                "author_login": "nick_s.law",
                "gate": "fail",
                "run_attempt": 1,
            })
        );
    }

    /// ENG-1285: the checked-out commit's subject rides along when known, and
    /// a blank one is left out rather than sent as an empty string.
    #[test]
    fn the_head_subject_is_sent_when_known() {
        let runner = [
            ("GITHUB_SHA", "abcdef0123456789abcdef0123456789abcdef01"),
            ("FORGEJO_SERVER_URL", "https://forge.example"),
            ("FORGEJO_REPOSITORY", "example-firm/sample-estate"),
            ("FORGEJO_RUN_NUMBER", "12"),
            ("FORGEJO_ACTOR", "counsel"),
        ];
        let body = event_body(env(&runner), Outcome::Pass, Some(" feat: add the will ")).unwrap();
        assert_eq!(body["subject"], "feat: add the will");
        let blank = event_body(env(&runner), Outcome::Pass, Some("   ")).unwrap();
        assert!(blank.get("subject").is_none());
    }

    #[test]
    fn the_head_subject_comes_from_the_checked_out_commit() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(head_subject(dir.path()), None, "not a repository");
        let git = |args: &[&str]| {
            let status = std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?}");
        };
        git(&["init", "-q"]);
        git(&[
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "feat: add the will\n\nA body line.",
        ]);
        assert_eq!(
            head_subject(dir.path()).as_deref(),
            Some("feat: add the will")
        );
    }

    #[test]
    fn a_run_without_a_commit_reports_nothing() {
        assert!(event_body(env(&[("GITHUB_SHA", "not-hex!")]), Outcome::Pass, None).is_err());
        assert!(event_body(env(&[]), Outcome::Pass, None).is_err());
    }

    #[tokio::test]
    async fn a_forgejo_notice_uses_the_review_that_merged_the_exact_commit() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let base = server.uri();
        let sha = "abcdef0123456789abcdef0123456789abcdef01";
        let repo = "firm/sample";
        for (commit, expected) in [(sha, Some(17)), ("different", None)] {
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/repos/{repo}/commits/{sha}/pull")))
                .and(header("authorization", "token checkout-token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "number":17,"merged":true,"merge_commit_sha":commit,
                    "base":{"ref":"main","repo":{"full_name":repo}}
                })))
                .expect(1)
                .mount(&server)
                .await;
            let runner = [
                ("FORGEJO_SERVER_URL", base.as_str()),
                ("FORGEJO_REPOSITORY", repo),
                ("FORGEJO_SHA", sha),
                ("NAVIGATOR_FORGEJO_ACTIONS_TOKEN", "checkout-token"),
            ];
            assert_eq!(forgejo_review(env(&runner)).await.unwrap(), expected);
            server.verify().await;
            server.reset().await;
        }
    }

    #[tokio::test]
    async fn the_event_goes_to_the_one_project_the_session_sees() {
        use wiremock::matchers::{body_json, header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .and(header("authorization", "Bearer ci-session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": "p-1"}])))
            .mount(&server)
            .await;
        let body = json!({"short_sha": "abcdef0", "gate": "pass"});
        Mock::given(method("POST"))
            .and(path("/app/api/projects/p-1/events/main-push"))
            .and(body_json(body.clone()))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;
        post(&server.uri(), "ci-session", &body).await.unwrap();
    }

    #[tokio::test]
    async fn a_session_that_sees_no_project_reports_nothing() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(202))
            .expect(0)
            .mount(&server)
            .await;
        let error = post(&server.uri(), "ci-session", &json!({}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no Project"), "{error}");
    }

    /// LAW-285: a one-off 503 on the projects lookup does not swallow the
    /// notice — the second attempt lists the Project and the event posts.
    #[tokio::test]
    async fn a_transient_projects_lookup_recovers_before_the_notice_gives_up() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": "p-1"}])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects/p-1/events/main-push"))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;

        post(&server.uri(), "ci-session", &json!({"gate": "pass"}))
            .await
            .unwrap();
    }

    /// A one-off 503 on the event post recovers the same way — the notice is
    /// retried before it can be lost.
    #[tokio::test]
    async fn a_transient_event_post_recovers_before_the_notice_gives_up() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": "p-1"}])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects/p-1/events/main-push"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects/p-1/events/main-push"))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;

        post(&server.uri(), "ci-session", &json!({"gate": "pass"}))
            .await
            .unwrap();
    }

    /// ENG-1595: a rate-limited lookup and post are waited out; a limit that
    /// holds is named as one.
    #[tokio::test]
    async fn a_rate_limited_notice_is_waited_out_then_named() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let limited = || ResponseTemplate::new(429).insert_header("retry-after", "0");
        let server = MockServer::start().await;
        for (verb, route) in [
            ("GET", "/app/api/projects"),
            ("POST", "/app/api/projects/p-1/events/main-push"),
        ] {
            Mock::given(method(verb))
                .and(path(route))
                .respond_with(limited())
                .up_to_n_times(4)
                .expect(4)
                .mount(&server)
                .await;
        }
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": "p-1"}])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects/p-1/events/main-push"))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;
        post(&server.uri(), "ci-session", &json!({"gate": "pass"}))
            .await
            .unwrap();

        let refusing = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(limited())
            .mount(&refusing)
            .await;
        let error = post(&refusing.uri(), "ci-session", &json!({}))
            .await
            .unwrap_err();
        assert!(crate::remote::is_rate_limited(&error), "{error:#}");
    }

    /// A refused notice is terminal with a visible warning naming what could
    /// not be sent — never a silent drop, never a blocked deployment.
    #[tokio::test]
    async fn a_refused_notice_is_terminal() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{"id": "p-1"}])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/projects/p-1/events/main-push"))
            .respond_with(ResponseTemplate::new(401))
            .expect(1)
            .mount(&server)
            .await;

        let error = post(&server.uri(), "ci-session", &json!({"gate": "pass"}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("401"), "{error}");
    }

    #[tokio::test]
    async fn a_run_without_a_forgejo_token_names_no_review() {
        assert_eq!(forgejo_review(env(&[])).await.unwrap(), None);
        assert!(
            forgejo_review(env(&[("NAVIGATOR_FORGEJO_ACTIONS_TOKEN", "token")]))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn an_unreachable_site_is_retried_then_reported() {
        let error = post("http://127.0.0.1:9", "token", &json!({}))
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("list the Project this run is bound to"),
            "{error:#}"
        );
    }

    /// A checkout without a host refuses before reading the run, and a notice
    /// whose CI session cannot be minted is warned about and returned.
    #[tokio::test]
    async fn a_notice_needs_a_host_and_warns_when_it_cannot_be_sent() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_notice_needs_a_host_and_warns_when_it_cannot_be_sent"
        )) {
            return;
        }
        for name in [
            "ACTIONS_ID_TOKEN_REQUEST_URL",
            "ACTIONS_ID_TOKEN_REQUEST_TOKEN",
            "NAVIGATOR_FORGEJO_ACTIONS_TOKEN",
            "GITHUB_SHA",
            "GITHUB_SERVER_URL",
            "GITHUB_REPOSITORY",
            "GITHUB_RUN_NUMBER",
            "GITHUB_ACTOR",
        ] {
            std::env::remove_var(name);
        }
        let dir = tempfile::tempdir().unwrap();
        assert!(notify(dir.path(), Outcome::Pass).await.is_err());
        std::fs::write(dir.path().join("navigator.yaml"), "project: sample\n").unwrap();
        let error = notify(dir.path(), Outcome::Pass).await.unwrap_err();
        assert!(error.to_string().contains("no host"), "{error:#}");
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project:\n  host: http://127.0.0.1:9\n  name: sample\n",
        )
        .unwrap();
        let error = notify(dir.path(), Outcome::Fail).await.unwrap_err();
        assert!(error.to_string().contains("commit SHA"), "{error:#}");
        for (name, value) in [
            ("FORGEJO_SHA", "abcdef0123456789abcdef0123456789abcdef01"),
            ("FORGEJO_SERVER_URL", "http://127.0.0.1:9"),
            ("FORGEJO_REPOSITORY", "firm/sample"),
            ("FORGEJO_RUN_NUMBER", "4"),
            ("FORGEJO_ACTOR", "synthetic"),
        ] {
            std::env::set_var(name, value);
        }
        assert!(notify(dir.path(), Outcome::Fail).await.is_err());
        std::env::set_var("NAVIGATOR_FORGEJO_ACTIONS_TOKEN", "token");
        assert!(notify(dir.path(), Outcome::Pass).await.is_err());
    }

    #[tokio::test]
    async fn a_malformed_projects_list_or_a_broken_answer_is_terminal() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not a list"))
            .expect(1)
            .mount(&server)
            .await;
        let error = post(&server.uri(), "t", &json!({})).await.unwrap_err();
        assert!(
            error.to_string().contains("parse the projects list"),
            "{error:#}"
        );
        let client = reqwest::Client::new();
        let refused = attempt_notify(client.get("not a url"), "list the Project").await;
        assert!(matches!(
            refused,
            crate::remote::AttemptOutcome::Terminal(error) if error.to_string() == "list the Project"
        ));
        let dropped = client.get(crate::test_paths::hangs_up_mid_body().await);
        assert!(matches!(
            attempt_notify(dropped, "list the Project").await,
            crate::remote::AttemptOutcome::Terminal(error) if error.to_string() == "list the Project"
        ));
    }

    /// The whole notice: the runner's token is exchanged, the bound Project is
    /// found, and the event is posted with the run's own facts.
    #[tokio::test]
    async fn a_minted_session_queues_the_notice_for_its_project() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_minted_session_queues_the_notice_for_its_project"
        )) {
            return;
        }
        let server = MockServer::start().await;
        let reply = |body: Value| ResponseTemplate::new(200).set_body_json(body);
        for (verb, route, body) in [
            ("GET", "/oidc", json!({"value": "runner-jwt"})),
            (
                "POST",
                crate::remote::DOCUMENT_MINT_PATH,
                json!({"token": "session", "exp": 1, "project_code": "sample"}),
            ),
            ("GET", "/app/api/projects", json!([{"id": "matter"}])),
            (
                "POST",
                "/app/api/projects/matter/events/main-push",
                json!({}),
            ),
        ] {
            Mock::given(method(verb))
                .and(path(route))
                .respond_with(reply(body))
                .expect(2)
                .mount(&server)
                .await;
        }
        for name in ["NAVIGATOR_FORGEJO_ACTIONS_TOKEN", "GITHUB_RUN_ATTEMPT"] {
            std::env::remove_var(name);
        }
        for (name, value) in [
            (
                "ACTIONS_ID_TOKEN_REQUEST_URL",
                format!("{}/oidc", server.uri()).as_str(),
            ),
            ("ACTIONS_ID_TOKEN_REQUEST_TOKEN", "request"),
            ("FORGEJO_SHA", "abcdef0123456789abcdef0123456789abcdef01"),
            ("FORGEJO_SERVER_URL", "https://forge.example.test"),
            ("FORGEJO_REPOSITORY", "firm/sample"),
            ("FORGEJO_RUN_NUMBER", "4"),
            ("FORGEJO_RUN_ATTEMPT", "2"),
            ("FORGEJO_ACTOR", "synthetic"),
        ] {
            std::env::set_var(name, value);
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  host: {}\n  name: sample\n", server.uri()),
        )
        .unwrap();
        notify(dir.path(), Outcome::Pass).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let event: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
        assert_eq!(event["run_attempt"], 2);
        assert_eq!(event["short_sha"], "abcdef0");
        assert!(event.get("pull_request_number").is_none());

        // With a checkout token the event names the review that merged.
        std::env::set_var("NAVIGATOR_FORGEJO_ACTIONS_TOKEN", "checkout-token");
        std::env::set_var("FORGEJO_SERVER_URL", server.uri());
        Mock::given(method("GET"))
            .and(path(
                "/api/v1/repos/firm/sample/commits/abcdef0123456789abcdef0123456789abcdef01/pull",
            ))
            .respond_with(reply(json!({
                "number": 17, "merged": true,
                "merge_commit_sha": "abcdef0123456789abcdef0123456789abcdef01",
                "base": {"ref": "main", "repo": {"full_name": "firm/sample"}}
            })))
            .mount(&server)
            .await;
        notify(dir.path(), Outcome::Pass).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        let event: Value = serde_json::from_slice(&requests.last().unwrap().body).unwrap();
        assert_eq!(event["pull_request_number"], 17);
    }
}
