//! Read the observations from the fleet release ledger without changing the rollout.

use std::{path::Path, process::ExitCode};

use anyhow::{Context, Result};
use serde_json::{json, Value};

use super::{git_text, ledger::Ledger, manifest, pin_at, workspace_skills};

pub(crate) fn run(tag: &str, json: bool) -> ExitCode {
    let result = (|| {
        let root = crate::projects::workspace_root::root()?;
        let home = std::env::home_dir().context("cannot locate the private release ledger")?;
        read(&root, &home, tag)
    })();
    match result {
        Ok(report) => {
            if json {
                println!("{report}");
            } else {
                print!("{}", markdown(&report));
            }
            if report["complete"] == true {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("navigator release report: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn read(root: &Path, home: &Path, tag: &str) -> Result<Value> {
    let ledger = Ledger::report_directory(home, tag)?;
    let root = root.canonicalize().context("open the release workspace")?;
    let projects = workspace_skills::project_directories(&root)?
        .into_iter()
        .map(|dir| {
            project_row(&dir, &ledger).unwrap_or_else(|error| {
                json!({"project":dir.file_name().map(|name| name.to_string_lossy()),
                    "outcome":"blocked","reason":format!("{error:#}")})
            })
        })
        .collect::<Vec<_>>();
    let complete = projects.iter().all(|row| {
        matches!(
            row["outcome"].as_str(),
            Some("current" | "merged" | "skipped")
        )
    });
    Ok(json!({"release":tag,"complete":complete,"projects":projects}))
}

fn project_row(dir: &Path, ledger: &Path) -> Result<Value> {
    let name = dir
        .file_name()
        .context("Project checkout has no directory name")?
        .to_string_lossy();
    let manifest = manifest::read(dir);
    let observation = Ledger::read_observation(ledger, dir)?;
    let origin = git_read(dir, &["remote", "get-url", "origin"]);
    let receipt = origin
        .as_deref()
        .map(|origin| Ledger::read_receipt(ledger, origin))
        .transpose()?
        .flatten()
        .unwrap_or_default();
    let head = receipt
        .review
        .as_ref()
        .map(|review| review.head_sha.as_str());
    let merge = receipt.merge.as_deref();
    let deployment = merge.and_then(|sha| {
        receipt
            .deployments
            .iter()
            .rev()
            .find(|run| run.commit == sha)
    });
    let main = revision(dir, "refs/remotes/origin/main");
    let previous = observation["base_sha"]
        .as_str()
        .and_then(|sha| pin_at(dir, sha).ok());
    let version = merge
        .or(main.as_deref())
        .and_then(|sha| pin_at(dir, sha).ok());
    let latest_check = (head.is_some() && observation["head"].as_str() == head)
        .then(|| observation["checks"].as_str())
        .flatten();
    let review_state = if merge.is_some() {
        "merged"
    } else {
        match observation["draft"].as_bool() {
            Some(true) => "draft",
            Some(false) => "open",
            None => "unavailable",
        }
    };
    let record = observation["status"].as_str();
    let observed_reason = observation["error"]
        .as_str()
        .or_else(|| observation["reason"].as_str());
    let (outcome, reason) = match record {
        Some("held") => ("held", observed_reason),
        Some("needs scaffold resume" | "unresolved") => ("blocked", observed_reason),
        Some("skipped" | "archived") => ("skipped", observed_reason),
        _ if observed_reason.is_some() => ("blocked", observed_reason),
        _ if deployment.is_some_and(|run| {
            run.conclusion
                .as_deref()
                .is_some_and(|status| status != "success")
        }) =>
        {
            ("blocked", Some("deployment did not succeed"))
        }
        _ if receipt.verified
            && deployment.is_some_and(|run| run.conclusion.as_deref() == Some("success")) =>
        {
            ("merged", observed_reason)
        }
        Some("already_current") if merge.is_none() => ("current", observed_reason),
        _ if record.is_some() || head.is_some() => ("pending", None),
        _ => ("held", Some("no release observation recorded")),
    };
    let integration = |value: Option<&str>| match value {
        Some(value) if manifest::is_not_provisioned(value) => "not provisioned",
        Some(value) if !value.trim().is_empty() => "recorded in manifest",
        _ => "not recorded",
    };
    Ok(json!({
        "project":name,
        "firm":manifest.as_ref().and_then(|m| m.firm.as_deref()),
        "brand":manifest.as_ref().and_then(|m| m.brand.as_deref()),
        "host":manifest.as_ref().and_then(|m| m.host.as_deref()),
        "source_version_before":previous,
        "source_version":version,
        "outcome":outcome,
        "reason":reason,
        "review_url":receipt.review.as_ref().map(|review| &review.url),
        "review_state":review_state,
        "reviewed_head":head,
        "ci":latest_check,
        "merge_revision":merge,
        "cd":deployment,
        "publish_outcome":deployment.and_then(|run| run.jobs.iter()
            .find(|job| job.name.eq_ignore_ascii_case("publish"))
            .and_then(|job| job.conclusion.as_deref())),
        "mirror_parity":mirror_parity(dir, main.as_deref()),
        "integrations":{
            "slack":integration(manifest.as_ref().and_then(|m| m.private_slack_channel.as_deref())),
            "notion":integration(manifest.as_ref().and_then(|m| m.private_notion_page.as_deref())),
            "drive":integration(manifest.as_ref().and_then(|m| m.drive_folder_id.as_deref())),
        },
    }))
}

fn git_read(dir: &Path, args: &[&str]) -> Option<String> {
    if dir.join(".git").exists() {
        git_text(dir, args).ok()
    } else {
        None
    }
}

fn revision(dir: &Path, reference: &str) -> Option<String> {
    git_read(dir, &["rev-parse", "--verify", reference])
}

fn mirror_parity(dir: &Path, main: Option<&str>) -> &'static str {
    let Some(remote) = ["mirror", "github"]
        .into_iter()
        .find(|name| git_read(dir, &["remote", "get-url", name]).is_some())
    else {
        return "not configured";
    };
    match main.zip(revision(dir, &format!("refs/remotes/{remote}/main"))) {
        Some((primary, mirror)) if primary == mirror => "local refs match",
        Some(_) => "local refs differ",
        None => "unavailable",
    }
}

fn markdown(report: &Value) -> String {
    use std::fmt::Write as _;

    let columns = [
        ("Project", "/project"),
        ("Firm", "/firm"),
        ("Brand", "/brand"),
        ("Host", "/host"),
        ("Previous version", "/source_version_before"),
        ("Source version", "/source_version"),
        ("Outcome", "/outcome"),
        ("Reason", "/reason"),
        ("Review", "/review_state"),
        ("Review URL", "/review_url"),
        ("Reviewed head", "/reviewed_head"),
        ("CI", "/ci"),
        ("Merge revision", "/merge_revision"),
        ("CD", "/cd/conclusion"),
        ("Publish", "/publish_outcome"),
        ("Mirror", "/mirror_parity"),
        ("Slack", "/integrations/slack"),
        ("Notion", "/integrations/notion"),
        ("Drive", "/integrations/drive"),
    ];
    let mut out = format!("# Fleet release {}\n\n", cell(&report["release"]));
    let header = columns.iter().map(|(name, _)| *name).collect::<Vec<_>>();
    writeln!(out, "| {} |", header.join(" | ")).expect("writing to a String");
    writeln!(out, "| {} |", vec!["---"; columns.len()].join(" | ")).expect("writing to a String");
    for row in report["projects"].as_array().into_iter().flatten() {
        let values = columns
            .iter()
            .map(|(_, path)| cell(row.pointer(path).unwrap_or(&Value::Null)))
            .collect::<Vec<_>>();
        writeln!(out, "| {} |", values.join(" | ")).expect("writing to a String");
    }
    out
}

fn cell(value: &Value) -> String {
    value
        .as_str()
        .unwrap_or("—")
        .replace('|', "\\|")
        .replace(['\n', '\r'], " ")
}

#[cfg(test)]
mod tests;
