//! Lawyer-facing commands for a Jujutsu checkout, independent of its forge.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::Subcommand;

use super::{forge_forgejo::ForgejoForge, jj, jj_log, lifecycle, push, repository, workspace};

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
    /// Land the change and verify deployment.
    Push {
        #[arg(long, default_value = "@")]
        revision: String,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// File an explicitly selected, Git-ignored document in the working-copy change.
        #[arg(long = "document", value_name = "PATH")]
        documents: Vec<PathBuf>,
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
        JjCommand::Push {
            revision,
            dir,
            documents,
        } => push::dispatch_jj(&dir, &revision, &documents).await,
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

    #[tokio::test]
    async fn every_command_fails_outside_a_project_checkout() {
        let empty = tempfile::tempdir().unwrap();
        let dir = || empty.path().to_path_buf();
        let revision = || "@".to_string();
        for action in [
            JjCommand::Setup { dir: dir() },
            JjCommand::Log { dir: dir() },
            JjCommand::Push {
                revision: revision(),
                dir: dir(),
                documents: Vec::new(),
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
    async fn the_log_reads_a_tracked_checkout() {
        let _jj = crate::projects::test_login::jj_stand_in();
        let tracked = tempfile::tempdir().unwrap();
        let store = tracked.path().join(".jj");
        std::fs::create_dir(&store).unwrap();
        let dir = || tracked.path().to_path_buf();
        assert_eq!(run(JjCommand::Log { dir: dir() }).await, ExitCode::SUCCESS);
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
