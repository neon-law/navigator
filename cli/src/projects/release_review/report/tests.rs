use super::*;
use crate::projects::forge::{DeploymentJob, DeploymentRun, ReviewRef};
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

fn published() -> DeploymentJob {
    DeploymentJob {
        name: "Publish".into(),
        conclusion: Some("success".into()),
    }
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
        jobs: vec![published()],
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
    assert_eq!(report["projects"][2]["publish_outcome"], "success");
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

/// One damaged record blocks its own Project and hides no other row.
#[test]
fn each_row_carries_its_own_review_mirror_and_integrations() -> Result<()> {
    let workspace = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    let ledger = Ledger::open(home.path(), TAG)?;
    let save = |code: &str, row: Value| -> Result<PathBuf> {
        let dir = project(workspace.path(), code)?;
        ledger.save_observation(&dir, &row)?;
        Ok(dir)
    };
    let directory = Ledger::directory(home.path(), TAG)?;
    save("damaged", json!({}))?;
    for entry in fs::read_dir(&directory)? {
        fs::write(entry?.path(), "not json")?;
    }
    let mirrored = save("mirrored", json!({"status":"already_current"}))?;
    save("review-draft", json!({"status":"review","draft":true}))?;
    save("review-open", json!({"status":"review","draft":false}))?;
    let bare = workspace.path().join("without-git");
    fs::create_dir(&bare)?;
    let not_provisioned = manifest::NOT_PROVISIONED;
    fs::write(
        bare.join("navigator.yaml"),
        format!(
            "project:\n  name: without-git\n  host: firm.example.test\n  \
             private_slack_channel: {not_provisioned}\n  drive_folder_id: synthetic-folder\n"
        ),
    )?;

    let older = commit_version(&mirrored, "26.12.22")?;
    let newer = commit_version(&mirrored, TAG)?;
    let url = "https://mirror.example.test/sample/mirrored.git";
    git_text(&mirrored, &["remote", "add", "mirror", url])?;
    let point = |remote: &str, revision: &str| {
        let reference = format!("refs/remotes/{remote}/main");
        git_text(&mirrored, &["update-ref", &reference, revision])
    };
    point("origin", &newer)?;
    point("mirror", &newer)?;
    let report = read(workspace.path(), home.path(), TAG)?;
    let row = |code: &str| {
        let rows = report["projects"].as_array().into_iter().flatten();
        let mut found = rows.filter(|row| row["project"] == code);
        found.next().cloned().unwrap_or_default()
    };
    assert_eq!(row("damaged")["outcome"], "blocked");
    assert!(row("damaged")["reason"]
        .as_str()
        .is_some_and(|reason| reason.starts_with("read saved release observation")));
    assert_eq!(row("mirrored")["outcome"], "current");
    assert_eq!(row("mirrored")["mirror_parity"], "local refs match");
    assert_eq!(row("review-draft")["review_state"], "draft");
    assert_eq!(row("review-open")["review_state"], "open");
    assert_eq!(row("review-open")["outcome"], "pending");
    let integrations = &row("without-git")["integrations"];
    assert_eq!(integrations["slack"], "not provisioned");
    assert_eq!(integrations["drive"], "recorded in manifest");
    assert_eq!(integrations["notion"], "not recorded");

    point("mirror", &older)?;
    let moved = read(workspace.path(), home.path(), TAG)?;
    assert_eq!(moved["projects"][1]["mirror_parity"], "local refs differ");
    Ok(())
}

/// The command succeeds only when every Project has finished.
#[test]
fn the_exit_status_says_whether_the_rollout_is_complete() -> Result<()> {
    if crate::test_paths::run_in_subprocess(concat!(
        module_path!(),
        "::the_exit_status_says_whether_the_rollout_is_complete"
    )) {
        return Ok(());
    }
    let workspace = tempfile::tempdir()?;
    let home = tempfile::tempdir()?;
    std::env::set_var("HOME", home.path());
    let _root = crate::test_paths::Override::new(
        &crate::test_paths::WORKSPACE,
        workspace.path().to_path_buf(),
    );
    let ledger = Ledger::open(home.path(), TAG)?;
    let dir = project(workspace.path(), "current")?;
    ledger.save_observation(&dir, &json!({"status":"already_current"}))?;
    assert_eq!(run(TAG, true), ExitCode::SUCCESS);
    project(workspace.path(), "unobserved")?;
    assert_eq!(run(TAG, false), ExitCode::FAILURE);
    assert_eq!(run("not-a-release", false), ExitCode::FAILURE);
    Ok(())
}
