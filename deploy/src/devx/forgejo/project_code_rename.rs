//! Apply the DevOps follow-up recorded by a Project code rename.
//!
//! `--apply` renames the Forgejo repository and writes the recorded repository
//! URL. Project Folder names and object prefixes stay on the job until an
//! operator marks each one `--complete` after moving it.

use std::time::Duration;

use anyhow::{ensure, Context, Result};
use cli::forgejo_release::Credential;
use reqwest::{redirect::Policy, Client, StatusCode};
use store::postgres::PostgresDb;
use store::project_code_rename::{self, ProjectCodeRename};
use uuid::Uuid;

pub(in crate::devx) fn run(job: Uuid, apply: bool, complete: Option<&str>) -> Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let pg = PostgresDb::from_env().await?;
            if let Some(target) = complete {
                let updated = project_code_rename::complete_follow_up(&pg, job, target).await?;
                print_job(&updated);
                return Ok(());
            }
            let recorded = project_code_rename::load(&pg, job).await?;
            if !apply {
                print_job(&recorded);
                return Ok(());
            }
            apply_forgejo(&recorded).await?;
            let mut recorded =
                match project_code_rename::complete_follow_up(&pg, job, "forgejo_repository").await
                {
                    Ok(updated) => updated,
                    Err(project_code_rename::RenameCodeError::UnknownFollowUp) => {
                        project_code_rename::load(&pg, job).await?
                    }
                    Err(error) => return Err(error.into()),
                };
            if recorded
                .follow_ups
                .iter()
                .any(|step| step.target == "repository_url")
            {
                recorded = project_code_rename::apply_repository_url(&pg, job).await?;
            }
            print_job(&recorded);
            Ok(())
        })
}

fn print_job(job: &ProjectCodeRename) {
    println!("Project code rename {}", job.id);
    for step in &job.follow_ups {
        let state = if job
            .completed_targets
            .iter()
            .any(|done| done == &step.target)
        {
            "done"
        } else {
            "pending"
        };
        println!("  {state} {}: {} -> {}", step.target, step.from, step.to);
    }
}

async fn apply_forgejo(job: &ProjectCodeRename) -> Result<()> {
    let Some(step) = job
        .follow_ups
        .iter()
        .find(|step| step.target == "forgejo_repository")
    else {
        return Ok(());
    };
    if job
        .completed_targets
        .iter()
        .any(|done| done == "forgejo_repository")
    {
        return Ok(());
    }
    let root = url::Url::parse(&std::env::var("NAVIGATOR_FORGEJO_ROOT_URL")?)?;
    ensure!(
        root.scheme() == "https" && root.path() == "/" && root.username().is_empty(),
        "expected the installation HTTPS origin"
    );
    let origin = root.origin().ascii_serialization();
    let (owner, old_name) = step
        .from
        .split_once('/')
        .context("Forgejo follow-up is missing its owner")?;
    let new_name = step
        .to
        .rsplit_once('/')
        .map(|(_, name)| name)
        .context("Forgejo follow-up is missing its new name")?;
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let token = Credential::operator(&origin);
    let new_status = client
        .get(format!("{origin}/api/v1/repos/{owner}/{new_name}"))
        .bearer_auth(token.read()?)
        .send()
        .await?
        .status();
    let old_status = client
        .get(format!("{origin}/api/v1/repos/{owner}/{old_name}"))
        .bearer_auth(token.read()?)
        .send()
        .await?
        .status();
    if new_status == StatusCode::OK && old_status == StatusCode::NOT_FOUND {
        return Ok(());
    }
    ensure!(
        old_status == StatusCode::OK && new_status == StatusCode::NOT_FOUND,
        "Forgejo repository is not ready to rename ({old_status} -> {new_status})"
    );
    let renamed = client
        .patch(format!("{origin}/api/v1/repos/{owner}/{old_name}"))
        .bearer_auth(token.read()?)
        .json(&serde_json::json!({ "name": new_name }))
        .send()
        .await?;
    ensure!(
        renamed.status() == StatusCode::OK,
        "Forgejo rename returned {}",
        renamed.status()
    );
    Ok(())
}
