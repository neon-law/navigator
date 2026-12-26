//! Inspect a commit's checked-in files, including its own Git index, independently of local edits.
use super::{
    document_check,
    lifecycle::{git, git_text},
    manifest, push, repository,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::{os::unix::fs::PermissionsExt as _, path::Path, process::ExitCode};

// Hooks and GUI clients may export an alternate index or object database.
fn scoped_command(program: impl AsRef<std::ffi::OsStr>, dir: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(program);
    command.current_dir(dir).env_remove("GITHUB_REPOSITORY");
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    ] {
        command.env_remove(key);
    }
    command
}

pub(super) fn check_snapshot_links(root: &Path) -> Result<()> {
    // Only the private checkout is writable. A tracked symlink can otherwise
    // direct a layout repair into another checkout, even through a directory.
    let canonical = root.canonicalize()?;
    for entry in walkdir::WalkDir::new(root)
        .into_iter()
        .filter_entry(|e| e.file_name() != ".git")
    {
        let entry = entry?;
        if entry.file_type().is_symlink() {
            let target = entry
                .path()
                .canonicalize()
                .context("resolve a tracked symlink before simulating repairs")?;
            ensure!(
                target.starts_with(&canonical) && !target.starts_with(canonical.join(".git")),
                "tracked symlink leaves the snapshot"
            );
        }
    }
    Ok(())
}

pub(super) fn require_regular_snapshot(root: &Path) -> Result<()> {
    check_snapshot_links(root)?;
    // A valid link can still redirect a repair into some other tracked path.
    ensure!(
        !walkdir::WalkDir::new(root)
            .into_iter()
            .filter_entry(|entry| entry.file_name() != ".git")
            .any(|entry| entry.is_ok_and(|entry| entry.file_type().is_symlink())),
        "release preparation requires regular repository files"
    );
    Ok(())
}

const PLAN_PREFIX: &str = "navigator repository preview planned changes: ";

fn simulate_repairs(root: &Path) -> Result<BTreeSet<String>> {
    let simulated = crate::commands::run_repository_gate(root, false, false);
    ensure!(
        simulated == ExitCode::SUCCESS || simulated == ExitCode::FAILURE,
        "repair simulation unavailable"
    );
    let mut paths = BTreeSet::new();
    for args in [
        vec!["diff", "--no-renames", "--name-only", "-z", "HEAD"],
        vec!["ls-files", "--others", "-z"],
    ] {
        let output = git(root, &args)?;
        ensure!(output.status.success(), "could not list simulated repairs");
        paths.extend(
            std::str::from_utf8(&output.stdout)?
                .split_terminator('\0')
                .map(str::to_owned),
        );
    }
    Ok(paths)
}

pub(super) fn checkout(repo: &Path, sha: &str, root: &Path) -> Result<()> {
    // A local clone keeps history for removed-pointer checks. Its private index
    // also lets the layout gate inspect tracking and ignore rules at this SHA.
    git_text(
        repo,
        &[
            "clone",
            "--quiet",
            "--no-checkout",
            "--local",
            "--",
            ".",
            root.to_str().context("invalid scratch path")?,
        ],
    )?;
    git_text(root, &["checkout", "--quiet", "--detach", sha])?;
    Ok(())
}

/// The live document check as the report prints it, in a stable order.
fn live_documents(root: &Path, mut outcome: document_check::Outcome) -> Result<Value> {
    outcome.fixes.sort();
    outcome.errors.sort();
    outcome.warnings.sort();
    let ignored = push::ignored_pointer_paths(root, &outcome.fixes)?;
    let status = if outcome.errors.is_empty() && outcome.fixes.is_empty() {
        "passed"
    } else {
        "failed"
    };
    Ok(
        json!({"status":status,"errors":outcome.errors,"repairs":outcome.fixes,"warnings":outcome.warnings,"ignored_pointers":ignored}),
    )
}

/// The child owns its temporary checkout and may change its working directory.
pub(crate) async fn inspect(sha: &str, repair: bool, repository_preview: bool) -> Result<ExitCode> {
    let temp = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let root = temp.path();
    checkout(Path::new("."), sha, root)?;
    std::env::set_current_dir(root)?;
    let root = Path::new(".");
    if repository_preview {
        require_regular_snapshot(root)?;
    } else {
        check_snapshot_links(root)?;
    }
    let manifest = manifest::read(root).context("revision needs a Project manifest")?;
    ensure!(manifest.project.is_some(), "revision needs a Project code");
    let pin = manifest.version.context("revision needs a release pin")?;
    ensure!(
        repository_preview || pin == crate::cli_version(),
        "run preflight with the Project's pinned Navigator release {pin}"
    );

    if repository_preview {
        let planned_changes = repository::repair_skills(root)?;
        // The CI-mode gate reads tracked paths. Stage new generated files in
        // the snapshot's private index so its layout matches a release topic.
        git_text(root, &["add", "-A"])?;
        println!("{PLAN_PREFIX}{}", json!(planned_changes));
    }
    if !repair || repository_preview {
        return Ok(crate::commands::run_repository_gate(root, true, false));
    }
    let live = document_check::publish_preflight(root).await;
    let live = match live {
        Ok(outcome) => live_documents(root, outcome)?,
        Err(err) => {
            json!({"status":"unavailable", "detail": format!("{err:#}")})
        }
    };
    let repair_result = simulate_repairs(root);
    let repair_error = repair_result.as_ref().err().map(|err| format!("{err:#}"));
    let repairs = repair_result.unwrap_or_default();
    println!(
        "{}",
        json!({"revision":sha,"release":pin,"passed":repair_error.is_none() && repairs.is_empty() && live["status"] == "passed",
        "live_documents":live,"local_repairs":repairs,"repair_error":repair_error})
    );
    Ok(ExitCode::SUCCESS)
}

/// Check the authoritative tree after previewing the installed release's generated files.
/// A release proposal still needs its own pinned gate at its signed revision.
pub(super) fn repository_preview(repo: &Path, revision: &str) -> Result<Value> {
    repository_preview_with(&std::env::current_exe()?, repo, revision)
}

fn repository_preview_with(executable: &Path, repo: &Path, revision: &str) -> Result<Value> {
    let output = scoped_command(executable, repo)
        .args([
            "release",
            "inspect-tree",
            "--revision",
            revision,
            "--repository-preview",
        ])
        .output()?;
    let status = gate_status(output.status);
    let logs = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let planned_changes: Vec<String> = logs
        .lines()
        .find_map(|line| line.strip_prefix(PLAN_PREFIX))
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or_default();
    let diagnostics: BTreeSet<_> = logs
        .lines()
        .filter(|line| !line.starts_with(PLAN_PREFIX))
        .collect();
    Ok(json!({
        "status":status,"revision":revision,"rules_release":crate::cli_version(),
        "diagnostics":diagnostics,"planned_changes":planned_changes
    }))
}

fn gate_status(status: std::process::ExitStatus) -> &'static str {
    match status.code() {
        Some(0) => "passed",
        Some(1) => "failed",
        _ => "unavailable",
    }
}

pub(super) fn report(repo: &Path, revision: &str) -> Result<Value> {
    report_with(&std::env::current_exe()?, repo, revision)
}

/// `executable` is the Navigator binary whose child process inspects the commit.
fn report_with(executable: &Path, repo: &Path, revision: &str) -> Result<Value> {
    let selected = scoped_command("git", repo)
        .args([
            "rev-parse",
            "--verify",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ])
        .output()?;
    ensure!(
        selected.status.success(),
        "could not resolve the selected Project revision"
    );
    let sha = std::str::from_utf8(&selected.stdout)?.trim();
    let inspect = |repair: bool| -> Result<_> {
        let mut command = scoped_command(executable, repo);
        command.args(["release", "inspect-tree", "--revision", sha]);
        if repair {
            command.arg("--repair");
        }
        Ok(command.output()?)
    };
    let checked = inspect(false)?;
    let status = gate_status(checked.status);
    let logs = format!(
        "{}{}",
        String::from_utf8_lossy(&checked.stdout),
        String::from_utf8_lossy(&checked.stderr)
    );
    let diagnostics: BTreeSet<_> = logs.lines().collect();
    let live = inspect(true)?;
    let mut report: Value = if live.status.success() {
        // The local gate prints its diagnostics before the worker's final JSON record.
        serde_json::from_str(
            std::str::from_utf8(&live.stdout)?
                .lines()
                .last()
                .context("repair report missing")?,
        )?
    } else {
        json!({"revision":sha, "passed":false, "live_documents":{"status":"unavailable"}, "error":String::from_utf8_lossy(&live.stderr).trim()})
    };
    report["repository"] = json!({"status":status,"diagnostics":diagnostics});
    report["passed"] = json!(checked.status.success() && report["passed"] == true);
    Ok(report)
}

pub(crate) fn run(repo: &Path, revision: &str) -> ExitCode {
    print_report(report(repo, revision))
}

fn print_report(report: Result<Value>) -> ExitCode {
    match report {
        Ok(report) => {
            println!("{report}");
            crate::commands::passed(report["passed"] == true)
        }
        Err(err) => {
            println!("{}", json!({"passed":false, "error":format!("{err:#}")}));
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::check_snapshot_links;

    #[test]
    fn only_symlinks_that_stay_inside_the_snapshot_pass() {
        let outside = tempfile::tempdir().unwrap();
        let snapshot = tempfile::tempdir().unwrap();
        let root = snapshot.path();
        std::fs::create_dir_all(root.join(".git")).unwrap();
        std::fs::write(root.join("navigator.yaml"), "project: sample\n").unwrap();
        std::os::unix::fs::symlink(root.join("navigator.yaml"), root.join("inside")).unwrap();
        check_snapshot_links(root).unwrap();

        std::os::unix::fs::symlink(root.join(".git"), root.join("into-git")).unwrap();
        let error = check_snapshot_links(root).unwrap_err();
        assert!(error.to_string().contains("leaves the snapshot"));
        std::fs::remove_file(root.join("into-git")).unwrap();

        std::os::unix::fs::symlink(outside.path(), root.join("outside")).unwrap();
        assert!(check_snapshot_links(root).is_err());
        std::fs::remove_file(root.join("outside")).unwrap();

        std::os::unix::fs::symlink(root.join("missing"), root.join("dangling")).unwrap();
        let error = check_snapshot_links(root).unwrap_err();
        assert!(format!("{error:#}").contains("resolve a tracked symlink"));
    }

    #[test]
    fn a_revision_the_repository_lacks_is_not_checked_out() {
        let repo = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let missing = scratch.path().join("absent");
        let error = super::checkout(&missing, "HEAD", scratch.path()).unwrap_err();
        assert!(!error.to_string().is_empty());
        let run = |args: &[&str]| super::git_text(repo.path(), args).unwrap();
        run(&["init", "--quiet", "-b", "main"]);
        std::fs::write(repo.path().join("notes.md"), "kept\n").unwrap();
        run(&["add", "notes.md"]);
        run(&[
            "-c",
            "user.name=Synthetic",
            "-c",
            "user.email=synthetic@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "-m",
            "Base",
        ]);
        super::checkout(repo.path(), "HEAD", scratch.path()).unwrap();
        assert!(scratch.path().join("notes.md").is_file());
        assert!(super::checkout(repo.path(), "HEAD", scratch.path()).is_err());
        assert_eq!(
            super::run(scratch.path(), "no-such-revision"),
            std::process::ExitCode::FAILURE
        );
    }

    /// The live check passes with nothing to repair, and reports its findings
    /// by path whatever order the site answered in.
    #[test]
    fn a_live_document_report_passes_when_empty_and_sorts_its_findings() {
        use super::document_check::{CheckFailure, Outcome};
        let dir = tempfile::tempdir().unwrap();
        super::git_text(dir.path(), &["init", "--quiet"]).unwrap();
        let report = |locations: &[&str]| {
            let finding = |location: &&str| CheckFailure {
                location: (*location).into(),
                message: "digest differs".into(),
            };
            let outcome = Outcome {
                errors: locations.iter().map(finding).collect(),
                fixes: Vec::new(),
                warnings: Vec::new(),
            };
            super::live_documents(dir.path(), outcome).unwrap()
        };
        assert_eq!(report(&[])["status"], "passed");
        let failed = report(&["blobs/b.yaml", "blobs/a.yaml"]);
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["errors"][0]["location"], "blobs/a.yaml");
    }

    /// The report passes only when both child inspections do, and a child that
    /// cannot run leaves the live documents unavailable.
    #[test]
    fn a_report_combines_the_gate_and_the_repair_inspections() {
        use std::os::unix::fs::PermissionsExt as _;
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir(&repo).unwrap();
        let run = |args: &[&str]| super::git_text(&repo, args).unwrap();
        run(&["init", "--quiet", "-b", "main"]);
        let identity = [
            "-c",
            "user.name=Synthetic",
            "-c",
            "user.email=agent@example.com",
        ];
        let commit = ["-c", "commit.gpgsign=false", "commit", "--quiet"];
        let message = ["--allow-empty", "-m", "Base"];
        run(&[&identity[..], &commit[..], &message[..]].concat());
        let inspector = temp.path().join("inspector");
        let passed = r#"echo note; case "$*" in *--repair*) echo '{"passed":true}';; esac"#;
        for (script, status, passes) in [
            (passed, "passed", true),
            ("echo '{\"passed\":true}'; exit 1", "failed", false),
            ("echo broken >&2; exit 9", "unavailable", false),
        ] {
            std::fs::write(&inspector, format!("#!/bin/sh\n{script}\n")).unwrap();
            let mode = std::fs::Permissions::from_mode(0o755);
            std::fs::set_permissions(&inspector, mode).unwrap();
            let report = super::report_with(&inspector, &repo, "HEAD").unwrap();
            assert_eq!(report["repository"]["status"], status);
            assert_eq!(report["passed"], passes);
            let code = super::print_report(Ok(report));
            assert_eq!(code == std::process::ExitCode::SUCCESS, passes);
        }
        let report = super::report_with(&inspector, &repo, "HEAD").unwrap();
        assert_eq!(report["live_documents"]["status"], "unavailable");
        assert_eq!(report["error"], "broken");
        std::fs::write(&inspector, "#!/bin/sh\necho not-json\n").unwrap();
        assert!(super::report_with(&inspector, &repo, "HEAD").is_err());
    }

    #[test]
    fn a_repository_preview_keeps_the_revision_and_installed_rules_with_findings() {
        use std::os::unix::fs::PermissionsExt as _;
        let repo = tempfile::tempdir().unwrap();
        let worker = repo.path().join("inspector");
        let revision = "a".repeat(40);
        std::fs::write(
            &worker,
            format!(
                "#!/bin/sh\n[ \"$*\" = 'release inspect-tree --revision {revision} --repository-preview' ] || exit 2\necho 'navigator repository preview planned changes: [\"AGENTS.md\"]'\necho 'Draft metadata is incomplete' >&2\nexit 1\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&worker, std::fs::Permissions::from_mode(0o755)).unwrap();
        let report = super::repository_preview_with(&worker, repo.path(), &revision).unwrap();
        assert_eq!(report["revision"], revision);
        assert_eq!(report["rules_release"], crate::cli_version());
        assert_eq!(report["status"], "failed");
        assert_eq!(report["planned_changes"], serde_json::json!(["AGENTS.md"]));
        assert!(super::repository_preview(&repo.path().join("missing"), &revision).is_err());
        assert_eq!(
            report["diagnostics"],
            serde_json::json!(["Draft metadata is incomplete"])
        );
    }
}
