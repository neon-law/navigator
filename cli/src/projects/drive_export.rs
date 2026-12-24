//! `navigator project drive-export --ci`: start this merge's Drive Export and
//! wait for it. Navigator copies the documents; this command only asks and
//! reports. `navigator push` reads the same result for its merge commit.

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde::Deserialize;

use crate::remote::{authenticated_client_builder, send_within_rate_limit};

const POLL: Duration = Duration::from_secs(5);
/// Longer than the server's own limit, so its answer arrives first.
const WAIT: Duration = Duration::from_mins(35);
/// Failed requests in a row before the wait ends. A rollout replaces every
/// server process in less.
const MAX_FAILURES: u32 = 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Running,
    Exported,
    Failed,
    Refused,
    NoDestination,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Report {
    copied: usize,
    unchanged: usize,
    purged: usize,
    removed: Vec<String>,
    failed: Vec<String>,
    reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Run {
    status: Status,
    report: Report,
}

impl Run {
    fn describe(&self) -> String {
        let report = &self.report;
        let mut lines = vec![match self.status {
            Status::Running => "still running".to_string(),
            Status::NoDestination => {
                "skipped: the Firm has no Drive Export drive. An Owner can set one on the Firm's edit page."
                    .to_string()
            }
            Status::Exported | Status::Failed | Status::Refused => {
                let word = match self.status {
                    Status::Exported => "complete",
                    Status::Refused => "refused",
                    _ => "failed",
                };
                match &report.reason {
                    Some(reason) => format!("{word}: {reason}"),
                    None => format!(
                        "{word}: {} copied, {} already current, {} purged",
                        report.copied, report.unchanged, report.purged
                    ),
                }
            }
        }];
        lines.extend(
            report
                .failed
                .iter()
                .map(|entry| format!("  not copied: {entry}")),
        );
        lines.extend(
            report
                .removed
                .iter()
                .map(|path| format!("  review: still in Drive, no longer in the Project: {path}")),
        );
        lines.join("\n")
    }

    fn landed(&self) -> bool {
        matches!(self.status, Status::Exported | Status::NoDestination)
    }
}

/// Start the export for the merge this CD run is on, and wait for its result.
pub async fn run(dir: &Path) -> Result<()> {
    let manifest = super::manifest::read(dir).context("navigator.yaml is missing or invalid")?;
    let host = super::manifest::non_empty(manifest.host.as_deref())
        .ok_or_else(|| anyhow!("navigator.yaml has no host"))?;
    let run = wait(&host, POLL, WAIT).await?;
    println!("Drive Export {}", run.describe());
    ensure!(run.landed(), "the Drive Export did not finish");
    Ok(())
}

async fn wait(host: &str, poll: Duration, limit: Duration) -> Result<Run> {
    let started = tokio::time::Instant::now();
    let mut session: Option<(String, String)> = None;
    let mut failures = 0;
    loop {
        let (base, token) = match session.take() {
            Some(session) => session,
            None => crate::remote::resolve_ci_drive_export(host).await?,
        };
        match ask(&base, &token).await {
            Ok(Answer::Run(run)) if run.status != Status::Running => return Ok(run),
            Ok(Answer::Run(_)) => {
                failures = 0;
                session = Some((base, token));
            }
            // The session is shorter than a long export; the next turn mints another.
            Ok(Answer::Expired) => failures += 1,
            Err(error) => {
                failures += 1;
                if failures >= MAX_FAILURES {
                    return Err(error);
                }
                session = Some((base, token));
            }
        }
        ensure!(
            failures < MAX_FAILURES,
            "the Drive Export session was refused"
        );
        ensure!(
            started.elapsed() < limit,
            "the Drive Export did not finish within {} minutes",
            limit.as_secs() / 60
        );
        tokio::time::sleep(poll).await;
    }
}

enum Answer {
    Run(Run),
    Expired,
}

async fn ask(base: &str, token: &str) -> Result<Answer> {
    let request = authenticated_client_builder(base)?
        .timeout(Duration::from_secs(30))
        .build()?
        .post(format!("{base}/app/api/drive-export"))
        .bearer_auth(token);
    let response = send_within_rate_limit(request, "start the Drive Export").await??;
    match response.status() {
        reqwest::StatusCode::UNAUTHORIZED => Ok(Answer::Expired),
        status if status.is_success() => Ok(Answer::Run(
            response.json().await.context("read the Drive Export")?,
        )),
        status => bail!("start the Drive Export: {status}"),
    }
}

/// What the Project's host recorded for `commit`, as one readable result.
/// Delivery is already verified, so an unreadable result is reported, not raised.
pub(super) async fn for_commit(dir: &Path, commit: &str) -> String {
    match read_for_commit(dir, commit).await {
        Ok(Some(run)) => run.describe(),
        Ok(None) => "no export recorded for this merge".into(),
        Err(error) => format!("result unavailable: {error:#}"),
    }
}

async fn read_for_commit(dir: &Path, commit: &str) -> Result<Option<Run>> {
    let manifest = super::manifest::read(dir).context("navigator.yaml is missing or invalid")?;
    let code = manifest
        .project
        .as_deref()
        .context("navigator.yaml has no project")?;
    let (base, token) = crate::remote::resolve(manifest.host.as_deref())?;
    let id = super::surfaces::resolve_project_id(&base, &token, code).await?;
    let request = authenticated_client_builder(&base)?
        .timeout(Duration::from_secs(30))
        .build()?
        .get(format!("{base}/app/api/projects/{id}/drive-export"))
        .query(&[("commit", commit)])
        .bearer_auth(&token);
    let response = send_within_rate_limit(request, "read the Drive Export").await??;
    match response.status() {
        reqwest::StatusCode::NOT_FOUND => Ok(None),
        status if status.is_success() => Ok(Some(
            response.json().await.context("read the Drive Export")?,
        )),
        status => bail!("read the Drive Export: {status}"),
    }
}

#[cfg(test)]
mod tests;
