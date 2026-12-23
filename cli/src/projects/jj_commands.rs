//! Lawyer-facing commands for a Jujutsu checkout, independent of its forge.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::Result;
use clap::Subcommand;

use super::{forge_forgejo::ForgejoForge, jj, jj_log, lifecycle, push, runs, workspace};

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
        /// Check every live document in the Project before pushing, not only
        /// the Pointers this change adds, edits, or removes.
        #[arg(long)]
        full_document_check: bool,
    },
    /// List this repository's Forgejo Actions runs, or read and re-run one.
    #[command(args_conflicts_with_subcommands = true)]
    Runs {
        #[command(subcommand)]
        action: Option<RunsCommand>,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Only runs of this workflow file, such as `cd.yml`.
        #[arg(long)]
        workflow: Option<String>,
        /// Only runs of this commit.
        #[arg(long)]
        commit: Option<String>,
        /// Only runs with this status, such as `failure`.
        #[arg(long)]
        status: Option<String>,
        /// Print the list as JSON.
        #[arg(long)]
        json: bool,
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

#[derive(Subcommand)]
pub enum RunsCommand {
    /// Print each job and step of one run with its outcome.
    Show {
        /// The run number Forgejo shows (`/actions/runs/<n>`).
        number: u64,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Print the log too. It goes to the terminal only.
        #[arg(long)]
        log: bool,
        /// Print only the failed steps' log.
        #[arg(long, requires = "log")]
        failed: bool,
        /// Print the log of this earlier attempt, whole.
        #[arg(long, requires = "log")]
        attempt: Option<u64>,
    },
    /// Run a finished run again.
    Rerun {
        /// The run number Forgejo shows (`/actions/runs/<n>`).
        number: u64,
        #[arg(long, default_value = ".")]
        dir: PathBuf,
        /// Wait for the new attempt and exit with its outcome.
        #[arg(long)]
        watch: bool,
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
            full_document_check,
        } => push::dispatch_jj(&dir, &revision, &documents, full_document_check).await,
        JjCommand::Runs {
            action: None,
            dir,
            workflow,
            commit,
            status,
            json,
        } => {
            let filter = runs::Filter {
                workflow,
                commit,
                status,
            };
            runs::list(&dir, &filter, json).await
        }
        JjCommand::Runs {
            action:
                Some(RunsCommand::Show {
                    number,
                    dir,
                    log,
                    failed,
                    attempt,
                }),
            ..
        } => {
            let choice = runs::LogChoice {
                log,
                failed,
                attempt,
            };
            runs::show(&dir, number, choice).await
        }
        JjCommand::Runs {
            action: Some(RunsCommand::Rerun { number, dir, watch }),
            ..
        } => runs::rerun(&dir, number, watch).await,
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
        return ForgejoForge::from_checkout(dir)?
            .require_review_team(team, dry_run)
            .await;
    }
    workspace::verify_checkout_binding(dir, &origin).await?;
    ForgejoForge::from_remote(&origin)?
        .reconcile_policy(dry_run)
        .await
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
            JjCommand::Reviews { dir: dir() },
            JjCommand::Push {
                revision: revision(),
                dir: dir(),
                documents: Vec::new(),
                full_document_check: false,
            },
            JjCommand::Policy {
                dir: dir(),
                dry_run: true,
                review_team: None,
            },
            JjCommand::Runs {
                action: None,
                dir: dir(),
                workflow: None,
                commit: None,
                status: None,
                json: false,
            },
            JjCommand::Runs {
                action: Some(RunsCommand::Show {
                    number: 1,
                    dir: dir(),
                    log: false,
                    failed: false,
                    attempt: None,
                }),
                dir: dir(),
                workflow: None,
                commit: None,
                status: None,
                json: false,
            },
            JjCommand::Runs {
                action: Some(RunsCommand::Rerun {
                    number: 1,
                    dir: dir(),
                    watch: false,
                }),
                dir: dir(),
                workflow: None,
                commit: None,
                status: None,
                json: false,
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
        let error = policy(dir.path(), true, Some("Not A Slug"))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("review team's slug"),
            "{error:#}"
        );
        assert!(policy(dir.path(), true, Some("counsel")).await.is_err());
        let reviews = JjCommand::Reviews {
            dir: dir.path().to_path_buf(),
        };
        assert_eq!(run(reviews).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn reviews_and_policy_use_the_git_login_for_the_recorded_forge() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::reviews_and_policy_use_the_git_login_for_the_recorded_forge"
        )) {
            return;
        }
        let id = uuid::Uuid::from_u128(1);
        let (server, _login) = site(json!([{"id": id, "code": "sample-matter"}])).await;
        let root = server.uri();
        let origin = format!("{root}/sample-firm/sample-matter.git");
        let manifest = format!("project:\n  name: sample-matter\n  host: {root}\n");
        let dir = checkout(&manifest, Some(&origin));
        let config = dir.path().join("gitconfig");
        let helper = "[credential]\n\thelper = \"!f() { echo username=oauth; echo password=synthetic; }; f\"\n";
        std::fs::write(&config, helper).unwrap();
        std::env::set_var("GIT_CONFIG_GLOBAL", &config);
        std::env::set_var("GIT_CONFIG_NOSYSTEM", "1");
        let project = json!({
            "code": "sample-matter", "status": "open", "firm_id": null, "brand": "sample",
            "repository_remotes": {"origin": origin, "forgejo": null, "forgejo_status": "missing"},
        });
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            project,
        )
        .await;
        let repository = "/api/v1/repos/sample-firm/sample-matter";
        answer(
            &server,
            "GET",
            &format!("{repository}/pulls"),
            200,
            json!([]),
        )
        .await;
        let reviews = || JjCommand::Reviews {
            dir: dir.path().to_path_buf(),
        };
        assert_eq!(run(reviews()).await, ExitCode::SUCCESS);
        let error = policy(dir.path(), true, None).await.unwrap_err();
        assert!(format!("{error:#}").contains("404"), "{error:#}");
        let team = policy(dir.path(), true, Some("counsel")).await;
        assert!(team.is_err());
        answer(&server, "GET", repository, 200, json!({"private": true})).await;
        let rules = format!("{repository}/branch_protections");
        answer(&server, "GET", &rules, 200, json!([])).await;
        policy(dir.path(), true, None).await.unwrap();
    }
}
