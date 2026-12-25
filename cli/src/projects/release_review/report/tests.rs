use super::*;
use crate::projects::forge::{DeploymentRun, ReviewRef};
use crate::projects::release_review::{git_text, Ledger};
use std::{fs, path::PathBuf};

const TAG: &str = "26.12.24";

fn project(root: &Path, code: &str) -> Result<PathBuf> {
    let dir = root.join(code);
    fs::create_dir(&dir)?;
    fs::write(
        dir.join("navigator.yaml"),
        format!("project: {code}\nhost: firm.example.test\nversion: 26.12.22\n"),
    )?;
    git_text(&dir, &["init", "--quiet"])?;
    Ok(dir)
}

fn commit_version(dir: &Path, tag: &str) -> Result<String> {
    fs::write(
        dir.join("navigator.yaml"),
        format!("project: merged\nhost: firm.example.test\nversion: {tag}\n"),
    )?;
    git_text(dir, &["add", "navigator.yaml"])?;
    git_text(
        dir,
        &[
            "-c",
            "user.name=Test Contributor",
            "-c",
            "user.email=fixture@example.test",
            "-c",
            "commit.gpgSign=false",
            "commit",
            "-m",
            "Set release",
        ],
    )?;
    git_text(dir, &["rev-parse", "HEAD"])
}

#[test]
fn every_checkout_has_its_own_release_verdict_and_exact_evidence() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let merged = project(workspace.path(), "merged")?;
    let gate_held_checkout = project(workspace.path(), "gate-held")?;
    let empty = project(workspace.path(), "empty-source")?;
    let origin = "https://forge.example.test/sample/merged.git";
    git_text(&merged, &["remote", "add", "origin", origin])?;
    git_text(
        &merged,
        &[
            "remote",
            "add",
            "mirror",
            "https://mirror.example.test/sample/merged.git",
        ],
    )?;
    let ledger = Ledger::open(home.path(), TAG)?;
    let previous = commit_version(&merged, "26.12.22")?;
    let revision = commit_version(&merged, TAG)?;
    git_text(
        &merged,
        &["update-ref", "refs/remotes/origin/main", &revision],
    )?;
    let head = "a".repeat(40);
    let mut progress = ledger.repository(origin)?;
    progress.receipt.head = Some(head.clone());
    progress.receipt.review = Some(ReviewRef {
        number: 7,
        head_sha: head.clone(),
        url: "https://forge.example.test/sample/merged/pulls/7".into(),
    });
    progress.receipt.merge = Some(revision.clone());
    progress.receipt.deployments = vec![
        DeploymentRun {
            commit: revision.clone(),
            url: "https://forge.example.test/sample/merged/actions/1".into(),
            conclusion: Some("failure".into()),
            jobs: vec![],
        },
        DeploymentRun {
            commit: "c".repeat(40),
            url: "https://forge.example.test/sample/merged/actions/2".into(),
            conclusion: Some("success".into()),
            jobs: vec![],
        },
    ];
    progress.save()?;
    ledger.save_observation(
        &merged,
        &json!({"status":"review","checks":"passed","head":head,
            "base_sha":previous}),
    )?;
    ledger.save_observation(
        &gate_held_checkout,
        &json!({"status":"held","reason":"required check missing"}),
    )?;
    ledger.save_observation(&empty, &super::super::needs_scaffold_resume_row(&empty))?;

    // Reporting can run without taking the writer's lock while a rollout is running.
    let report = read(workspace.path(), home.path(), TAG)?;
    let rows = report["projects"]
        .as_array()
        .context("missing Project rows")?;
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["project"], "empty-source");
    assert_eq!(rows[0]["outcome"], "blocked");
    assert_eq!(rows[0]["reason"], "no tracked files on any branch");
    assert_eq!(rows[1]["project"], "gate-held");
    assert_eq!(rows[1]["outcome"], "held");
    assert_eq!(rows[1]["reason"], "required check missing");
    assert_eq!(rows[2]["project"], "merged");
    assert_eq!(rows[2]["review_state"], "merged");
    assert_eq!(rows[2]["reviewed_head"], head);
    assert_eq!(rows[2]["source_version_before"], "26.12.22");
    assert_eq!(rows[2]["source_version"], TAG);
    assert_eq!(rows[2]["ci"], "passed");
    assert_eq!(rows[2]["merge_revision"], revision);
    assert_eq!(rows[2]["cd"]["conclusion"], "failure");
    assert_eq!(rows[2]["outcome"], "blocked");
    assert_eq!(rows[2]["reason"], "deployment did not succeed");
    assert_eq!(rows[2]["mirror_parity"], "unavailable");
    assert_eq!(report["complete"], false);
    assert_eq!(serde_json::from_str::<Value>(&report.to_string())?, report);
    progress.receipt.deployments.push(DeploymentRun {
        commit: revision.clone(),
        url: "https://forge.example.test/sample/merged/actions/3".into(),
        conclusion: Some("success".into()),
        jobs: vec![],
    });
    progress.receipt.verified = true;
    progress.save()?;
    ledger.save_observation(
        &merged,
        &json!({"status":"review","head":head,"checks":"passed"}),
    )?;
    let report = read(workspace.path(), home.path(), TAG)?;
    assert_eq!(report["projects"][2]["outcome"], "merged");
    assert_eq!(report["projects"][2]["cd"]["conclusion"], "success");
    assert_eq!(report["projects"][2]["source_version_before"], "26.12.22");
    Ok(())
}

#[test]
fn a_report_without_rollout_evidence_writes_no_ledger() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    project(workspace.path(), "unobserved")?;
    let report = read(workspace.path(), home.path(), TAG)?;
    assert_eq!(report["projects"][0]["outcome"], "held");
    assert_eq!(
        report["projects"][0]["reason"],
        "no release observation recorded"
    );
    assert_eq!(report["complete"], false);
    assert!(!home.path().join(".navigator-release-reviews").exists());
    assert!(markdown(&report).contains("| unobserved |"));
    Ok(())
}
