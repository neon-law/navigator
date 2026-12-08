//! Lawyer-facing commands for a Jujutsu checkout, independent of its forge.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::Subcommand;

use super::{
    forge_forgejo::ForgejoForge, jj, jj_billing, jj_log, lifecycle, push, repository, workspace,
};

#[derive(Subcommand)]
pub enum JjCommand {
    /// Set up Jujutsu in this Git checkout.
    Setup {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Show changes, authors and conflicts.
    Log {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// List open pull requests, their authors and requested reviewers on this Project's forge.
    Reviews {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Write explicit time or stage an existing Billing Annotation for lawyer review.
    ///
    /// With --since, stage every Billing Annotation you wrote in that span and list your changes without hours.
    StageTime {
        #[arg(long, default_value = "@")]
        revision: String,
        /// The checkout, or with --all the folder holding the Project checkouts.
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Actual hours in tenths, for example 0.2.
        #[arg(long, requires = "date", conflicts_with = "since")]
        hours: Option<String>,
        /// Work date in YYYY-MM-DD form.
        #[arg(long, requires = "hours", value_parser = crate::commands::parse_calendar_date)]
        date: Option<chrono::NaiveDate>,
        /// Backfill changes authored from this day: YYYY-MM-DD, today, yesterday, this-week, last-week, 7d or 2w.
        #[arg(long, conflicts_with = "revision")]
        since: Option<String>,
        /// The last day of the backfill in YYYY-MM-DD form; defaults to today.
        #[arg(long, requires = "since", value_parser = crate::commands::parse_calendar_date)]
        until: Option<chrono::NaiveDate>,
        /// Backfill every Jujutsu Project checkout under --dir.
        #[arg(long, requires = "since")]
        all: bool,
    },
    /// Stage annotated time, land the change and verify deployment.
    Push {
        #[arg(long, default_value = "@")]
        revision: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
    },
    /// Reconcile the checkout's repository review policy.
    Policy {
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Report drift without changing repository policy.
        #[arg(long)]
        dry_run: bool,
        /// Require this forge team's approval for changes to the Project's main branch.
        #[arg(long)]
        review_team: Option<String>,
    },
}

pub async fn run(action: JjCommand) -> ExitCode {
    let result = match action {
        JjCommand::Setup { dir } => jj::run(&dir),
        JjCommand::Log { dir } => jj_log::run(&dir),
        JjCommand::Reviews { dir } => super::reviews::list(&dir).await,
        JjCommand::StageTime {
            since: Some(since),
            until,
            all,
            dir,
            ..
        } => backfill(&dir, &since, until, all).await,
        JjCommand::StageTime {
            revision,
            dir,
            hours,
            date,
            ..
        } => jj_billing::stage_in(&dir, &revision, hours.as_deref().zip(date))
            .await
            .map(|()| {
                println!("Time staged for review in Project Billing.");
            }),
        JjCommand::Push { revision, dir } => push::dispatch_jj(&dir, &revision).await,
        JjCommand::Policy {
            dir,
            dry_run,
            review_team,
        } => policy(&dir, dry_run, review_team.as_deref()).await,
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator jj: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Stage a span of Billing Annotations in one checkout, or in every Jujutsu Project checkout under `dir`.
async fn backfill(
    dir: &Path,
    since: &str,
    until: Option<chrono::NaiveDate>,
    all: bool,
) -> Result<()> {
    let span = jj_billing::Span::parse(since, until, chrono::Local::now().date_naive())?;
    if !all {
        return jj_billing::backfill(dir, span).await;
    }
    let checkouts: Vec<_> = super::workspace_skills::checkouts(dir)
        .into_iter()
        .filter(|checkout| checkout.dir.join(".jj").is_dir())
        .collect();
    anyhow::ensure!(
        !checkouts.is_empty(),
        "no Jujutsu Project checkouts under {}",
        dir.display()
    );
    let mut failed = Vec::new();
    for checkout in checkouts {
        println!("== {}", checkout.code);
        if let Err(error) = jj_billing::backfill(&checkout.dir, span).await {
            eprintln!("navigator jj: {}: {error:#}", checkout.code);
            failed.push(checkout.code);
        }
    }
    anyhow::ensure!(
        failed.is_empty(),
        "time was not staged for {}",
        failed.join(", ")
    );
    Ok(())
}

async fn policy(dir: &Path, dry_run: bool, review_team: Option<&str>) -> Result<()> {
    let origin = lifecycle::git_text(dir, &["remote", "get-url", "origin"])?;
    if let Some(team) = review_team {
        anyhow::ensure!(
            model::workspace::is_valid_slug(team),
            "use the review team's slug"
        );
        workspace::verify_checkout_binding(dir, &origin).await?;
        if let Some(target) = crate::github_setup::RepositoryTarget::from_origin(&origin)? {
            return crate::github_setup::require_review_team(&target, team, dry_run).await;
        }
        return ForgejoForge::from_checkout(dir)?
            .require_review_team(team, dry_run)
            .await;
    }
    if let Some(target) = crate::github_setup::RepositoryTarget::from_origin(&origin)? {
        crate::github_setup::run_async(
            &target,
            dry_run,
            crate::published_cli_version(),
            repository::DEFAULT_WORKFLOW_HOME,
        )
        .await
    } else {
        workspace::verify_checkout_binding(dir, &origin).await?;
        ForgejoForge::from_remote(&origin)?
            .reconcile_policy(dry_run)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_login::{answer, checkout, site};
    use serde_json::json;

    #[test]
    fn staging_accepts_explicit_time_and_date_together() {
        use clap::Parser as _;

        #[derive(clap::Parser)]
        struct Args {
            #[command(subcommand)]
            _action: JjCommand,
        }

        let input = ["jj", "stage-time", "--hours", "0.2", "--date", "2026-11-20"];
        assert!(Args::try_parse_from(input).is_ok());
        assert!(Args::try_parse_from(&input[..4]).is_err());
        assert!(Args::try_parse_from(["jj", "stage-time", "--date", "2026-11-20"]).is_err());
        assert!(Args::try_parse_from(["jj", "stage-time"]).is_ok());
        // A backfill takes a span, optionally an end day and every checkout, but never explicit time.
        let parses = |args: &[&str]| {
            Args::try_parse_from(
                std::iter::once("jj")
                    .chain(std::iter::once("stage-time"))
                    .chain(args.iter().copied()),
            )
            .is_ok()
        };
        assert!(parses(&["--since", "last-week"]));
        assert!(parses(&[
            "--since",
            "2026-11-01",
            "--until",
            "2026-11-30",
            "--all"
        ]));
        assert!(!parses(&["--until", "2026-11-30"]));
        assert!(!parses(&["--all"]));
        assert!(!parses(&["--since", "7d", "--revision", "@-"]));
        assert!(!parses(&[
            "--since",
            "7d",
            "--hours",
            "0.2",
            "--date",
            "2026-11-20"
        ]));
    }

    #[tokio::test]
    async fn a_workspace_backfill_reports_each_checkout_that_could_not_stage() {
        let backfill_all = |dir: PathBuf| JjCommand::StageTime {
            revision: "@".into(),
            dir,
            hours: None,
            date: None,
            since: Some("7d".into()),
            until: None,
            all: true,
        };
        let root = tempfile::tempdir().unwrap();
        // One checkout is backfilled where it stands.
        assert_eq!(
            backfill(root.path(), "7d", None, false)
                .await
                .unwrap_err()
                .to_string(),
            "run from a Jujutsu checkout root"
        );
        let error = backfill(root.path(), "7d", None, true).await.unwrap_err();
        assert!(error
            .to_string()
            .starts_with("no Jujutsu Project checkouts under"));

        let _jj = crate::projects::test_login::jj_stand_in();
        for code in ["matter-a", "matter-b", "plain-git"] {
            let checkout = root.path().join(code);
            std::fs::create_dir(&checkout).unwrap();
            std::fs::write(
                checkout.join("navigator.yaml"),
                format!("project:\n  name: {code}\n  host: signed-out.example.test\n"),
            )
            .unwrap();
            if code != "plain-git" {
                std::fs::create_dir(checkout.join(".jj")).unwrap();
            }
        }
        // Both Jujutsu checkouts are tried; neither is signed in, and the Git-only one is not a backfill target.
        let error = backfill(root.path(), "7d", None, true).await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "time was not staged for matter-a, matter-b"
        );
        assert_eq!(
            run(backfill_all(root.path().to_path_buf())).await,
            ExitCode::FAILURE
        );
        assert!(backfill(root.path(), "soon", None, true).await.is_err());
    }

    #[tokio::test]
    async fn every_command_fails_outside_a_project_checkout() {
        let empty = tempfile::tempdir().unwrap();
        let dir = || empty.path().to_path_buf();
        let revision = || "@".to_string();
        for action in [
            JjCommand::Setup { dir: dir() },
            JjCommand::Log { dir: dir() },
            JjCommand::StageTime {
                revision: revision(),
                dir: dir(),
                hours: None,
                date: None,
                since: None,
                until: None,
                all: false,
            },
            JjCommand::Push {
                revision: revision(),
                dir: dir(),
            },
            JjCommand::Policy {
                dir: dir(),
                dry_run: true,
                review_team: None,
            },
        ] {
            assert_eq!(run(action).await, ExitCode::FAILURE);
        }
    }

    #[tokio::test]
    async fn the_log_and_staging_read_a_tracked_checkout() {
        let _jj = crate::projects::test_login::jj_stand_in();
        let tracked = tempfile::tempdir().unwrap();
        let store = tracked.path().join(".jj");
        std::fs::create_dir(&store).unwrap();
        let dir = || tracked.path().to_path_buf();
        assert_eq!(run(JjCommand::Log { dir: dir() }).await, ExitCode::SUCCESS);
        // A selected change whose checkout has no manifest cannot stage time.
        let record = json!({
            "commit_id": "commit-one", "change_id": "change-one", "author": "a@example.com",
            "description": "Subject\n\nBilling-Time: 0.2 2026-11-20 00000000-0000-4000-8000-000000000001",
            "signed": true, "conflict": false, "divergent": false,
        });
        std::fs::write(store.join("log"), format!("{record}\n")).unwrap();
        let stage = JjCommand::StageTime {
            revision: "@".into(),
            dir: dir(),
            hours: None,
            date: None,
            since: None,
            until: None,
            all: false,
        };
        assert_eq!(run(stage).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn forgejo_policy_is_reconciled_only_for_the_projects_recorded_source() {
        let id = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let root = server.uri();
        let origin = format!("{root}/sample-firm/sample-matter.git");
        let manifest = format!("project:\n  name: sample-matter\n  host: {root}\n");
        let dir = checkout(&manifest, Some(&origin));
        let project = |origin: &str| {
            json!({
                "code": "sample-matter", "status": "open", "firm_id": null, "brand": "sample",
                "repository_remotes": {"origin": origin, "forgejo": null, "forgejo_status": "missing"},
            })
        };
        let door = format!("/app/api/projects/{id}");
        answer(
            &server,
            "GET",
            &door,
            200,
            project("https://forge.example.test/else"),
        )
        .await;
        let error = policy(dir.path(), true, None).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("checkout origin must match the Project's recorded source URL"));
    }
}
