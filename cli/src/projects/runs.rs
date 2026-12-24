//! List, read and re-run a repository's Forgejo Actions runs through the
//! Forgejo API, with the Git credential `navigator jj push` uses.
//!
//! A log can carry document file names. It goes to the terminal only: nothing
//! here stores one, forwards one, or puts one in an error.

use std::future::Future;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use futures::StreamExt as _;
use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use super::forge_forgejo::ForgejoForge;
use super::push::{CHECK_POLL, CHECK_TIMEOUT};
use super::{lifecycle, workspace};

/// A verb with no usable credential ends inside this bound. The credential
/// helper stops itself after 30 seconds with the browser off, and the first
/// API read gets what is left.
const SIGN_IN_BOUND: Duration = Duration::from_secs(55);
/// Runs listed by `navigator jj runs`.
const LISTED: usize = 20;
/// Lines of a failed step's log `navigator jj push` prints.
const TAIL_LINES: usize = 40;
const READS: usize = 4;

#[derive(Deserialize)]
struct Listed {
    workflow_runs: Option<Vec<Run>>,
}

#[derive(Deserialize)]
struct Run {
    id: u64,
    index_in_repo: u64,
    workflow_id: String,
    commit_sha: String,
    status: String,
    html_url: String,
    created: Option<String>,
}

#[derive(Deserialize)]
struct Job {
    id: u64,
    name: String,
    status: String,
    #[serde(default)]
    attempt: u64,
    steps: Option<Vec<Step>>,
}

#[derive(Deserialize)]
struct Step {
    number: u64,
    name: String,
    status: String,
}

/// One line of `navigator jj runs`.
#[derive(Serialize)]
struct Row {
    number: u64,
    workflow: String,
    commit: String,
    status: String,
    attempt: u64,
    created: Option<String>,
}

/// The `--workflow`, `--commit` and `--status` filters of the list.
#[derive(Default)]
pub struct Filter {
    pub workflow: Option<String>,
    pub commit: Option<String>,
    pub status: Option<String>,
}

impl Filter {
    /// The list query. Each value is checked rather than escaped, and a
    /// refused one is never echoed.
    fn query(&self) -> Result<String> {
        let mut query = format!("limit={LISTED}");
        for (name, value) in [
            ("workflow_id", &self.workflow),
            ("head_sha", &self.commit),
            ("status", &self.status),
        ] {
            let Some(value) = value else { continue };
            ensure!(
                !value.is_empty()
                    && value
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')),
                "a run filter takes a workflow file name such as cd.yml, a commit id, or a status such as failure"
            );
            query = format!("{query}&{name}={value}");
        }
        Ok(query)
    }
}

/// Answer `response` when Forgejo served it, and otherwise say why not
/// without repeating anything the response carried.
fn served(forge: &ForgejoForge, response: reqwest::Response) -> Result<reqwest::Response> {
    match response.status() {
        status if status.is_success() => Ok(response),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => bail!("{}", forge.refusal()),
        StatusCode::NOT_FOUND => {
            bail!("Forgejo has no such run, job or log in this repository")
        }
        status => bail!("Forgejo answered {status}"),
    }
}

async fn read(forge: &ForgejoForge, suffix: &str) -> Result<reqwest::Response> {
    served(forge, forge.repository_call(Method::GET, suffix).await?)
}

async fn json<T: serde::de::DeserializeOwned>(forge: &ForgejoForge, suffix: &str) -> Result<T> {
    read(forge, suffix)
        .await?
        .json()
        .await
        .map_err(reqwest::Error::without_url)
        .context("decode the Forgejo answer")
}

async fn listed(forge: &ForgejoForge, query: &str) -> Result<Vec<Run>> {
    let listed: Listed = json(forge, &format!("actions/runs?{query}")).await?;
    Ok(listed.workflow_runs.unwrap_or_default())
}

/// The run Forgejo shows as `number`. Its API id is a different number.
async fn numbered(forge: &ForgejoForge, number: u64) -> Result<Run> {
    listed(forge, &format!("run_number={number}"))
        .await?
        .into_iter()
        .find(|run| run.index_in_repo == number)
        .context("this repository has no run with that number")
}

/// The run's jobs at their latest attempt, without their steps.
async fn jobs(forge: &ForgejoForge, run: &Run) -> Result<Vec<Job>> {
    json(forge, &format!("actions/runs/{}/jobs", run.id)).await
}

/// The run's jobs with the steps of their latest attempt.
async fn jobs_with_steps(forge: &ForgejoForge, run: &Run) -> Result<Vec<Job>> {
    let mut detailed = Vec::new();
    for job in jobs(forge, run).await? {
        detailed.push(json(forge, &format!("actions/jobs/{}", job.id)).await?);
    }
    Ok(detailed)
}

fn latest_attempt(jobs: &[Job]) -> u64 {
    jobs.iter().map(|job| job.attempt).max().unwrap_or(0)
}

async fn log(
    forge: &ForgejoForge,
    job: &Job,
    attempt: Option<u64>,
    step: Option<u64>,
) -> Result<String> {
    let attempt = attempt.map_or_else(String::new, |attempt| format!("attempt={attempt}&"));
    let step = step.map_or_else(String::new, |step| format!("step={step}"));
    read(
        forge,
        &format!("actions/jobs/{}/logs?{attempt}{step}", job.id),
    )
    .await?
    .text()
    .await
    .map_err(reqwest::Error::without_url)
    .context("read the Forgejo log")
}

/// How long ago `created` was, in the largest whole unit.
fn age(created: Option<&str>, now: chrono::DateTime<chrono::Utc>) -> String {
    let Some(created) = created.and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok()) else {
        return "-".into();
    };
    let minutes = (now - created.with_timezone(&chrono::Utc))
        .num_minutes()
        .max(0);
    match minutes {
        0..60 => format!("{minutes}m"),
        60..1440 => format!("{}h", minutes / 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// `navigator jj runs`: the repository's recent runs, newest first.
async fn write_list(
    forge: &ForgejoForge,
    filter: &Filter,
    as_json: bool,
    out: &mut (dyn Write + Send),
) -> Result<()> {
    let runs = listed(forge, &filter.query()?).await?;
    let attempts: Vec<Result<u64>> = futures::stream::iter(&runs)
        .map(|run| async move { Ok(latest_attempt(&jobs(forge, run).await?)) })
        .buffered(READS)
        .collect()
        .await;
    let mut rows = Vec::new();
    for (run, attempt) in runs.into_iter().zip(attempts) {
        rows.push(Row {
            number: run.index_in_repo,
            workflow: run.workflow_id,
            commit: run.commit_sha,
            status: run.status,
            attempt: attempt?,
            created: run.created,
        });
    }
    if as_json {
        writeln!(out, "{}", serde_json::to_string_pretty(&rows)?)?;
        return Ok(());
    }
    let now = chrono::Utc::now();
    for row in &rows {
        writeln!(
            out,
            "#{:<6} {:<12} {:<10} {:<10} attempt {:<3} {}",
            row.number,
            row.workflow,
            row.commit.get(..10).unwrap_or(&row.commit),
            row.status,
            row.attempt,
            age(row.created.as_deref(), now),
        )?;
    }
    if rows.is_empty() {
        writeln!(out, "no runs match")?;
    }
    Ok(())
}

/// Which log `navigator jj runs show --log` prints.
#[derive(Clone, Copy, Default)]
pub struct LogChoice {
    /// Print the log at all.
    pub log: bool,
    /// Only the steps that failed.
    pub failed: bool,
    /// An earlier attempt than the latest.
    pub attempt: Option<u64>,
}

/// `navigator jj runs show`: each job and step with its outcome, then the log
/// the caller chose. Forgejo keeps step outcomes for the latest attempt only,
/// so an earlier attempt's log is printed whole.
async fn write_run(
    forge: &ForgejoForge,
    number: u64,
    choice: LogChoice,
    out: &mut (dyn Write + Send),
) -> Result<()> {
    let run = numbered(forge, number).await?;
    let jobs = jobs_with_steps(forge, &run).await?;
    writeln!(
        out,
        "#{} {} {}",
        run.index_in_repo, run.workflow_id, run.status
    )?;
    for job in &jobs {
        writeln!(
            out,
            "{}: {} (attempt {})",
            job.name, job.status, job.attempt
        )?;
        for step in job.steps.iter().flatten() {
            writeln!(out, "  {} {}: {}", step.number, step.name, step.status)?;
        }
    }
    if !choice.log {
        return Ok(());
    }
    for job in &jobs {
        let earlier = choice.attempt.is_some_and(|attempt| attempt != job.attempt);
        if choice.failed && !earlier {
            for step in failed_steps(job) {
                writeln!(out, "== {} / {} ==", job.name, step.name)?;
                out.write_all(
                    log(forge, job, choice.attempt, Some(step.number))
                        .await?
                        .as_bytes(),
                )?;
            }
        } else {
            writeln!(out, "== {} ==", job.name)?;
            out.write_all(log(forge, job, choice.attempt, None).await?.as_bytes())?;
        }
    }
    Ok(())
}

fn failed_steps(job: &Job) -> impl Iterator<Item = &Step> {
    job.steps
        .iter()
        .flatten()
        .filter(|step| step.status == "failure")
}

/// Every job log of run `number`, for `hudson ops forgejo logs`.
pub async fn write_logs(
    forge: &ForgejoForge,
    number: u64,
    out: &mut (dyn Write + Send),
) -> Result<()> {
    let run = numbered(forge, number).await?;
    for job in jobs(forge, &run).await? {
        writeln!(out, "== {} (attempt {}) ==", job.name, job.attempt)?;
        out.write_all(log(forge, &job, None, None).await?.as_bytes())?;
    }
    Ok(())
}

/// The first failed step of each failed job of the run at `run_url`, with the
/// end of its log. For the terminal only.
pub(super) async fn write_failure(
    forge: &ForgejoForge,
    run_url: &str,
    out: &mut (dyn Write + Send),
) -> Result<()> {
    let number = run_url
        .rsplit('/')
        .next()
        .and_then(|number| number.parse().ok())
        .context("the run's address does not end in its number")?;
    let run = numbered(forge, number).await?;
    for job in jobs_with_steps(forge, &run).await? {
        let Some(step) = failed_steps(&job).next() else {
            continue;
        };
        let text = log(forge, &job, None, Some(step.number)).await?;
        let lines: Vec<&str> = text.lines().collect();
        writeln!(
            out,
            "{} failed at step \"{}\"; the end of its log:",
            job.name, step.name
        )?;
        for line in &lines[lines.len().saturating_sub(TAIL_LINES)..] {
            writeln!(out, "  {line}")?;
        }
    }
    Ok(())
}

/// `navigator jj runs rerun`: ask Forgejo to run a finished run again and,
/// when `watch` is set, wait for the new attempt's outcome.
async fn rerun_with(
    forge: &ForgejoForge,
    number: u64,
    watch: bool,
    out: &mut (dyn Write + Send),
    sleep: super::push::Sleep,
) -> Result<()> {
    let run = numbered(forge, number).await?;
    let before = latest_attempt(&jobs(forge, &run).await?);
    let response = forge
        .repository_call(Method::POST, &format!("actions/runs/{}/rerun", run.id))
        .await?;
    match response.status() {
        StatusCode::FORBIDDEN => bail!(
            "this sign-in can read the repository's runs and logs, and re-running one needs write access to the repository"
        ),
        StatusCode::BAD_REQUEST => {
            bail!("Forgejo re-runs only a finished run; this one has not finished")
        }
        _ => served(forge, response)?,
    };
    writeln!(out, "re-run requested: {}", run.html_url)?;
    if !watch {
        return Ok(());
    }
    let deadline = Instant::now() + CHECK_TIMEOUT;
    loop {
        let run = numbered(forge, number).await?;
        let finished = matches!(
            run.status.as_str(),
            "success" | "failure" | "cancelled" | "skipped"
        );
        if finished && latest_attempt(&jobs(forge, &run).await?) > before {
            writeln!(out, "the re-run ended: {}", run.status)?;
            ensure!(run.status == "success", "the re-run did not succeed");
            return Ok(());
        }
        ensure!(
            Instant::now() < deadline,
            "the re-run did not finish within {} seconds",
            CHECK_TIMEOUT.as_secs()
        );
        sleep(CHECK_POLL).await;
    }
}

/// Bind the checkout to its recorded origin and read its Git credential, the
/// way `navigator jj push` does, then make the verb's first read. A missing
/// or refused sign-in ends here within [`SIGN_IN_BOUND`], naming the step.
async fn signed_in<T>(
    dir: &Path,
    first: impl AsyncFnOnce(&ForgejoForge) -> Result<T>,
) -> Result<(ForgejoForge, T)> {
    within(SIGN_IN_BOUND, async {
        let origin = lifecycle::git_text(dir, &["remote", "get-url", "origin"])?;
        workspace::verify_checkout_binding(dir, &origin).await?;
        let forge = ForgejoForge::from_checkout(dir)?;
        let read = first(&forge).await?;
        Ok((forge, read))
    })
    .await
}

async fn within<T>(bound: Duration, work: impl Future<Output = Result<T>>) -> Result<T> {
    tokio::time::timeout(bound, work).await.unwrap_or_else(|_| {
        bail!(
            "Forgejo did not answer within {} seconds; check the sign-in for this origin (docs/project-repositories.md#the-navigator-release-token)",
            bound.as_secs()
        )
    })
}

pub(super) async fn list(dir: &Path, filter: &Filter, as_json: bool) -> Result<()> {
    let mut out = Vec::new();
    signed_in(dir, async |forge| {
        write_list(forge, filter, as_json, &mut out).await
    })
    .await?;
    Ok(std::io::stdout().write_all(&out)?)
}

pub(super) async fn show(dir: &Path, number: u64, choice: LogChoice) -> Result<()> {
    let (forge, _) = signed_in(dir, async |forge| numbered(forge, number).await).await?;
    write_run(&forge, number, choice, &mut std::io::stdout()).await
}

pub(super) async fn rerun(dir: &Path, number: u64, watch: bool) -> Result<()> {
    let (forge, _) = signed_in(dir, async |forge| numbered(forge, number).await).await?;
    rerun_with(
        &forge,
        number,
        watch,
        &mut std::io::stdout(),
        super::push::wait,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::super::forge::Forge as _;
    use super::*;
    use serde_json::{json, Value};
    use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const REPO: &str = "/api/v1/repos/example/sample";
    const BEARER: &str = "synthetic-bearer";

    fn forge(server: &MockServer) -> ForgejoForge {
        ForgejoForge::new(&server.uri(), "example/sample", BEARER.into()).unwrap()
    }

    fn run(id: u64, number: u64, workflow: &str, status: &str) -> Value {
        json!({
            "id": id, "index_in_repo": number, "workflow_id": workflow, "status": status,
            "commit_sha": "0123456789abcdef0123456789abcdef01234567",
            "html_url": format!("https://forge.example.test/example/sample/actions/runs/{number}"),
            "created": "2026-01-05T10:00:00Z",
        })
    }

    fn run_twelve() -> Value {
        run(90, 12, "cd.yml", "failure")
    }

    async fn get(server: &MockServer, route: &str, body: Value) {
        Mock::given(method("GET"))
            .and(path(format!("{REPO}/{route}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    /// Run 12 (API id 90) with one job, 7, whose step 3 failed on attempt 2.
    async fn failed_run(server: &MockServer) {
        Mock::given(method("GET"))
            .and(path(format!("{REPO}/actions/runs")))
            .and(query_param("run_number", "12"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "workflow_runs": [run(91, 120, "cd.yml", "success"), run(90, 12, "cd.yml", "failure")] }),
            ))
            .mount(server)
            .await;
        let job = json!({ "id": 7, "name": "documents", "status": "failure", "attempt": 2 });
        get(server, "actions/runs/90/jobs", json!([job])).await;
        let mut detail = job;
        detail["steps"] = json!([
            { "number": 0, "name": "Set up job", "status": "success" },
            { "number": 3, "name": "navigator project gate", "status": "failure" },
        ]);
        get(server, "actions/jobs/7", detail).await;
    }

    async fn log_of(server: &MockServer, query: &[(&str, &str)], body: &str) {
        let mut mock = Mock::given(method("GET")).and(path(format!("{REPO}/actions/jobs/7/logs")));
        for (name, value) in query {
            mock = mock.and(query_param(*name, *value));
        }
        mock.respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(server)
            .await;
    }

    fn text(out: Vec<u8>) -> String {
        String::from_utf8(out).unwrap()
    }

    #[tokio::test]
    async fn the_list_names_each_runs_number_workflow_commit_status_and_attempt() -> Result<()> {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(format!("{REPO}/actions/runs")))
            .and(query_param("workflow_id", "cd.yml"))
            .and(query_param("status", "failure"))
            .and(query_param("limit", "20"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({ "workflow_runs": [run(90, 12, "cd.yml", "failure")], "total_count": 1 }),
            ))
            .mount(&server)
            .await;
        get(
            &server,
            "actions/runs/90/jobs",
            json!([{ "id": 7, "name": "documents", "status": "failure", "attempt": 2 }]),
        )
        .await;
        let filter = Filter {
            workflow: Some("cd.yml".into()),
            status: Some("failure".into()),
            commit: None,
        };

        let mut out = Vec::new();
        write_list(&forge(&server), &filter, false, &mut out).await?;
        let line = text(out);
        for part in ["#12", "cd.yml", "0123456789", "failure", "attempt 2"] {
            assert!(line.contains(part), "{line}");
        }

        let mut out = Vec::new();
        write_list(&forge(&server), &filter, true, &mut out).await?;
        let rows: Value = serde_json::from_slice(&out)?;
        assert_eq!(rows[0]["number"], 12);
        assert_eq!(rows[0]["attempt"], 2);
        assert!(rows[0].get("id").is_none(), "the API id is not the number");
        Ok(())
    }

    #[tokio::test]
    async fn an_empty_list_says_so_and_a_filter_takes_plain_names_only() -> Result<()> {
        let server = MockServer::start().await;
        get(&server, "actions/runs", json!({ "workflow_runs": null })).await;
        let mut out = Vec::new();
        write_list(&forge(&server), &Filter::default(), false, &mut out).await?;
        assert_eq!(text(out), "no runs match\n");

        let odd = "cd.yml&run_number=1";
        let filter = Filter {
            workflow: Some(odd.into()),
            ..Filter::default()
        };
        let error = filter.query().unwrap_err().to_string();
        assert!(error.contains("workflow file name"), "{error}");
        assert!(!error.contains(odd));
        Ok(())
    }

    /// The number in the web address is resolved to the run's API id, and
    /// `--log --failed` reads only the failed step's log.
    #[tokio::test]
    async fn show_prints_each_step_and_only_the_failed_steps_log() -> Result<()> {
        let server = MockServer::start().await;
        failed_run(&server).await;
        log_of(&server, &[("step", "3")], "gate: one pointer is behind\n").await;
        Mock::given(method("GET"))
            .and(path(format!("{REPO}/actions/jobs/7/logs")))
            .and(query_param_is_missing("step"))
            .respond_with(ResponseTemplate::new(200).set_body_string("the whole log\n"))
            .expect(0)
            .mount(&server)
            .await;

        let mut out = Vec::new();
        let choice = LogChoice {
            log: true,
            failed: true,
            attempt: None,
        };
        write_run(&forge(&server), 12, choice, &mut out).await?;
        let shown = text(out);
        for part in [
            "#12 cd.yml failure",
            "documents: failure (attempt 2)",
            "  0 Set up job: success",
            "  3 navigator project gate: failure",
            "== documents / navigator project gate ==",
            "gate: one pointer is behind",
        ] {
            assert!(shown.contains(part), "{shown}");
        }

        let mut out = Vec::new();
        write_run(&forge(&server), 12, LogChoice::default(), &mut out).await?;
        assert!(!text(out).contains("gate: one pointer"));
        Ok(())
    }

    /// Forgejo keeps step outcomes for the latest attempt only, so an earlier
    /// attempt's log is read whole, by its attempt number.
    #[tokio::test]
    async fn an_earlier_attempt_or_a_plain_log_is_read_whole() -> Result<()> {
        let server = MockServer::start().await;
        failed_run(&server).await;
        log_of(&server, &[("attempt", "1")], "the first attempt\n").await;
        Mock::given(method("GET"))
            .and(path(format!("{REPO}/actions/jobs/7/logs")))
            .and(query_param_is_missing("attempt"))
            .respond_with(ResponseTemplate::new(200).set_body_string("the latest attempt\n"))
            .mount(&server)
            .await;
        for (attempt, expected) in [(Some(1), "the first attempt"), (None, "the latest attempt")] {
            for failed in [attempt.is_some(), false] {
                let mut out = Vec::new();
                let choice = LogChoice {
                    log: true,
                    failed,
                    attempt,
                };
                write_run(&forge(&server), 12, choice, &mut out).await?;
                let shown = text(out);
                assert!(shown.contains("== documents =="), "{shown}");
                assert!(shown.contains(expected), "{shown}");
            }
        }

        let mut out = Vec::new();
        write_logs(&forge(&server), 12, &mut out).await?;
        assert_eq!(
            text(out),
            "== documents (attempt 2) ==\nthe latest attempt\n"
        );
        Ok(())
    }

    #[tokio::test]
    async fn push_gets_the_failed_step_and_the_end_of_its_log() -> Result<()> {
        let server = MockServer::start().await;
        failed_run(&server).await;
        let lines: Vec<String> = (1..=TAIL_LINES + 5).map(|n| format!("line {n}")).collect();
        let long = lines.join("\n");
        log_of(&server, &[("step", "3")], &long).await;

        let mut out = Vec::new();
        let url = "https://forge.example.test/example/sample/actions/runs/12";
        write_failure(&forge(&server), url, &mut out).await?;
        let shown = text(out);
        assert!(
            shown.starts_with("documents failed at step \"navigator project gate\""),
            "{shown}"
        );
        assert!(shown.contains("  line 6\n") && shown.ends_with("  line 45\n"));
        assert!(!shown.contains("  line 5\n"), "only the end of the log");

        let mut out = Vec::new();
        let forge = forge(&server);
        let unnumbered = write_failure(&forge, "https://forge.example.test/run", &mut out);
        assert!(unnumbered.await.is_err());

        // `push` prints the same text, and a job with no failed step is passed over.
        let run = |url: &str| super::super::forge::DeploymentRun {
            url: url.into(),
            commit: "abc".into(),
            conclusion: Some("failure".into()),
            jobs: Vec::new(),
        };
        let detail = forge.failure_detail(&run(url)).await;
        assert_eq!(detail.as_deref(), Some(shown.as_str()));
        assert!(forge.failure_detail(&run("run")).await.is_none());
        server.reset().await;
        let job =
            json!({ "id": 7, "name": "documents", "status": "success", "attempt": 1, "steps": [] });
        get(
            &server,
            "actions/runs",
            json!({ "workflow_runs": [run_twelve()] }),
        )
        .await;
        get(&server, "actions/runs/90/jobs", json!([job])).await;
        get(&server, "actions/jobs/7", job).await;
        assert_eq!(forge.failure_detail(&run(url)).await.as_deref(), Some(""));
        Ok(())
    }

    /// The run list answers in order: the finished run, the new attempt still
    /// running, then its outcome.
    async fn rerun_ending(server: &MockServer, outcome: &str) {
        for (status, times) in [("failure", 1), ("running", 1), (outcome, u64::MAX)] {
            Mock::given(method("GET"))
                .and(path(format!("{REPO}/actions/runs")))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({ "workflow_runs": [run(90, 12, "cd.yml", status)] })),
                )
                .up_to_n_times(times)
                .mount(server)
                .await;
        }
        for (attempt, times) in [(1, 1), (2, u64::MAX)] {
            Mock::given(method("GET"))
                .and(path(format!("{REPO}/actions/runs/90/jobs")))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    json!([{ "id": 7, "name": "documents", "status": "x", "attempt": attempt }]),
                ))
                .up_to_n_times(times)
                .mount(server)
                .await;
        }
    }

    fn no_sleep(_: Duration) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    #[tokio::test]
    async fn a_watched_rerun_ends_with_the_new_attempts_outcome() -> Result<()> {
        for (outcome, watch, passes) in [
            ("success", true, true),
            ("failure", true, false),
            ("failure", false, true),
        ] {
            let server = MockServer::start().await;
            rerun_ending(&server, outcome).await;
            Mock::given(method("POST"))
                .and(path(format!("{REPO}/actions/runs/90/rerun")))
                .and(header("content-length", "0"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            let mut out = Vec::new();
            let result = rerun_with(&forge(&server), 12, watch, &mut out, no_sleep).await;
            assert_eq!(result.is_ok(), passes, "{outcome} {watch}");
            let shown = text(out);
            assert!(shown.contains("re-run requested"), "{shown}");
            assert_eq!(shown.contains("the re-run ended"), watch, "{shown}");
        }
        Ok(())
    }

    /// Read-only access lists runs and reads logs; a re-run is refused in
    /// words that say what is missing. An unfinished run says so too.
    #[tokio::test]
    async fn a_refused_rerun_says_what_it_needs() {
        for (status, needs) in [(403, "write access"), (400, "finished run")] {
            let server = MockServer::start().await;
            rerun_ending(&server, "failure").await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
            let mut out = Vec::new();
            let error = rerun_with(&forge(&server), 12, true, &mut out, no_sleep)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(needs), "{error}");
            assert!(out.is_empty());
        }
    }

    /// A refused credential names the sign-in step. Neither the answer nor
    /// the error repeats the credential or what Forgejo sent back.
    #[tokio::test]
    async fn a_refused_or_unknown_read_names_the_step_and_repeats_nothing() {
        for (status, says) in [
            (401, "git credential approve"),
            (403, "git credential approve"),
            (404, "no such run"),
            (500, "500"),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(status).set_body_string("private-forge-answer"))
                .mount(&server)
                .await;
            let mut out = Vec::new();
            let error = write_run(&forge(&server), 12, LogChoice::default(), &mut out)
                .await
                .unwrap_err();
            let message = format!("{error:#}");
            assert!(message.contains(says), "{message}");
            assert!(!message.contains(BEARER) && !message.contains("private-forge-answer"));
            assert!(out.is_empty());
        }
    }

    #[tokio::test]
    async fn an_unknown_number_or_an_unreachable_forge_is_an_error() {
        let server = MockServer::start().await;
        get(
            &server,
            "actions/runs",
            json!({ "workflow_runs": [run(91, 120, "cd.yml", "success")] }),
        )
        .await;
        let mut out = Vec::new();
        let error = write_run(&forge(&server), 12, LogChoice::default(), &mut out)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no run with that number"));

        let gone =
            ForgejoForge::new("http://127.0.0.1:1", "example/sample", BEARER.into()).unwrap();
        let error = write_logs(&gone, 12, &mut out).await.unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("reach the Forgejo API"), "{message}");
        assert!(!message.contains("run_number"), "{message}");
    }

    /// A sign-in that never answers ends at the bound and names the step.
    #[tokio::test]
    async fn a_stalled_sign_in_ends_at_the_bound() {
        let started = Instant::now();
        let stalled = within(
            Duration::from_millis(20),
            std::future::pending::<Result<()>>(),
        );
        let error = stalled.await.unwrap_err().to_string();
        assert!(error.contains("check the sign-in"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(SIGN_IN_BOUND < Duration::from_mins(1));
    }

    #[test]
    fn an_age_is_the_largest_whole_unit() {
        let now = chrono::DateTime::parse_from_rfc3339("2026-01-05T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        for (created, expected) in [
            (Some("2026-01-05T11:45:00Z"), "15m"),
            (Some("2026-01-05T07:00:00Z"), "5h"),
            (Some("2026-01-02T12:00:00Z"), "3d"),
            (Some("2026-01-06T12:00:00Z"), "0m"),
            (Some("not a time"), "-"),
            (None, "-"),
        ] {
            assert_eq!(age(created, now), expected);
        }
    }

    fn hour_passes(_: Duration) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(async {
            tokio::time::pause();
            tokio::time::advance(CHECK_TIMEOUT).await;
            tokio::time::resume();
        })
    }

    /// A re-run that never ends stops at the bound and says how long it waited.
    #[tokio::test]
    async fn a_rerun_that_never_finishes_ends_at_the_bound() {
        let server = MockServer::start().await;
        rerun_ending(&server, "running").await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let mut out = Vec::new();
        let error = rerun_with(&forge(&server), 12, true, &mut out, hour_passes)
            .await
            .unwrap_err()
            .to_string();
        let waited = format!("within {} seconds", CHECK_TIMEOUT.as_secs());
        assert!(error.contains(&waited), "{error}");
    }

    /// A reader that closes after `room` writes, as `head` does.
    struct ClosesAfter {
        room: usize,
    }

    impl Write for ClosesAfter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.room == 0 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.room -= 1;
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Output that closes early ends the command wherever it was writing.
    #[tokio::test]
    async fn a_closed_reader_ends_each_listing() {
        let server = MockServer::start().await;
        failed_run(&server).await;
        log_of(&server, &[("step", "3")], "one\ntwo\n").await;
        get(
            &server,
            "actions/runs",
            json!({ "workflow_runs": [run_twelve()] }),
        )
        .await;
        let forge = forge(&server);
        let choice = LogChoice {
            log: true,
            failed: true,
            attempt: None,
        };
        let url = "https://forge.example.test/example/sample/actions/runs/12";
        let mut finished = [false; 3];
        for room in 0..40 {
            let mut out = [(); 3].map(|()| ClosesAfter { room });
            let [listed, shown, failure] = &mut out;
            for (finished, result) in finished.iter_mut().zip([
                write_list(&forge, &Filter::default(), false, listed).await,
                write_run(&forge, 12, choice, shown).await,
                write_failure(&forge, url, failure).await,
            ]) {
                match result {
                    Ok(()) => *finished = true,
                    Err(error) => {
                        assert!(!*finished, "more room cannot fail: {error:#}");
                        let error = error.downcast_ref::<std::io::Error>().unwrap();
                        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe);
                    }
                }
            }
        }
        assert_eq!(finished, [true; 3]);
        ClosesAfter { room: 0 }.flush().unwrap();
    }

    /// The verbs bind the checkout to its recorded origin, then read or re-run
    /// with the person's Git credential for it.
    #[tokio::test]
    async fn the_verbs_read_the_checkouts_own_forge() -> Result<()> {
        use crate::projects::{test_forge, test_login};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_verbs_read_the_checkouts_own_forge"
        )) {
            return Ok(());
        }
        let forge = test_forge::TestForge::start("firm/sample").await;
        let id = uuid::Uuid::from_u128(1);
        let (site, _login) = test_login::site(json!([{ "id": id, "code": "sample" }])).await;
        test_forge::bind(&site, id, "sample", &forge.remote()).await;
        let manifest = format!("project:\n  host: {}\n  name: sample\n", site.uri());
        let dir = forge.checkout("sample", &[("navigator.yaml", &manifest)]);

        Mock::given(path("/api/v1/repos/firm/sample/actions/runs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "workflow_runs": [] })))
            .up_to_n_times(1)
            .mount(&forge.server)
            .await;
        let error = show(&dir, 12, LogChoice::default()).await.unwrap_err();
        assert!(
            error.to_string().contains("no run with that number"),
            "{error:#}"
        );

        let runs = json!({ "workflow_runs": [run_twelve()] });
        forge.answer("/actions/runs", 200, runs).await;
        let job =
            json!({ "id": 7, "name": "documents", "status": "failure", "attempt": 1, "steps": [] });
        forge
            .answer("/actions/runs/90/jobs", 200, json!([job]))
            .await;
        forge.answer("/actions/jobs/7", 200, job).await;
        let route = "/api/v1/repos/firm/sample/actions/runs/90/rerun";
        test_login::answer(&forge.server, "POST", route, 204, json!({})).await;
        list(&dir, &Filter::default(), true).await?;
        show(&dir, 12, LogChoice::default()).await?;
        rerun(&dir, 12, false).await?;
        let requests = forge.server.received_requests().await.unwrap();
        let asked = |verb: &str, path: &str| {
            requests
                .iter()
                .any(|call| call.method.as_str() == verb && call.url.path() == path)
        };
        assert!(asked("POST", route));
        assert!(asked("GET", "/api/v1/repos/firm/sample/actions/jobs/7"));

        lifecycle::git_text(
            &dir,
            &[
                "remote",
                "set-url",
                "origin",
                "https://else.example.test/a/b.git",
            ],
        )
        .unwrap();
        let error = list(&dir, &Filter::default(), true).await.unwrap_err();
        assert!(
            error.to_string().contains("recorded source URL"),
            "{error:#}"
        );
        Ok(())
    }
}
