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
                    Err(project_code_rename::RenameCodeError::UnknownFollowUp) => {
                        project_code_rename::load(&pg, job).await?
                    }
                    completed => completed?,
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
    rename_repository(
        &origin,
        &Credential::operator(&origin),
        &step.from,
        &step.to,
    )
    .await
}

/// Rename `from` (`owner/name`) to `to`'s name on the Forgejo at `origin`. A
/// repository already under its new name is done; anything else must be the
/// old name present and the new one free.
async fn rename_repository(origin: &str, token: &Credential, from: &str, to: &str) -> Result<()> {
    let (owner, old_name) = from
        .split_once('/')
        .context("Forgejo follow-up is missing its owner")?;
    let new_name = to
        .rsplit_once('/')
        .map(|(_, name)| name)
        .context("Forgejo follow-up is missing its new name")?;
    let client = Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn job(follow_ups: &[(&str, &str, &str)], completed: &[&str]) -> ProjectCodeRename {
        ProjectCodeRename {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            firm_id: None,
            old_code: "old-code".into(),
            new_code: "new-code".into(),
            follow_ups: follow_ups
                .iter()
                .map(
                    |(target, from, to)| project_code_rename::CodeRenameFollowUp {
                        target: (*target).into(),
                        from: (*from).into(),
                        to: (*to).into(),
                    },
                )
                .collect(),
            completed_targets: completed.iter().map(|done| (*done).to_string()).collect(),
            completed_at: None,
        }
    }

    async fn forge(old: u16, new: u16) -> MockServer {
        let server = MockServer::start().await;
        for (name, status) in [("old-code", old), ("new-code", new)] {
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/repos/firm/{name}")))
                .respond_with(ResponseTemplate::new(status))
                .mount(&server)
                .await;
        }
        server
    }

    #[tokio::test]
    async fn a_job_without_a_pending_forgejo_step_touches_no_forge() {
        let unrelated = job(&[("repository_url", "a", "b")], &[]);
        apply_forgejo(&unrelated).await.unwrap();
        let done = job(
            &[("forgejo_repository", "firm/old-code", "firm/new-code")],
            &["forgejo_repository"],
        );
        apply_forgejo(&done).await.unwrap();
    }

    #[tokio::test]
    async fn only_the_installation_https_origin_is_accepted() {
        let pending = job(
            &[("forgejo_repository", "firm/old-code", "firm/new-code")],
            &[],
        );
        for root in [
            "http://forge.example.test/",
            "https://forge.example.test/sub/",
        ] {
            std::env::set_var("NAVIGATOR_FORGEJO_ROOT_URL", root);
            let error = apply_forgejo(&pending).await.unwrap_err();
            assert_eq!(error.to_string(), "expected the installation HTTPS origin");
        }
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        assert!(apply_forgejo(&pending).await.is_err(), "no root configured");
    }

    #[tokio::test]
    async fn a_ready_repository_is_renamed_and_a_finished_one_is_left_alone() {
        let token = Credential::from("synthetic-token");
        let server = forge(200, 404).await;
        Mock::given(method("PATCH"))
            .and(path("/api/v1/repos/firm/old-code"))
            .and(body_json(serde_json::json!({ "name": "new-code" })))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        rename_repository(&server.uri(), &token, "firm/old-code", "firm/new-code")
            .await
            .unwrap();

        let finished = forge(404, 200).await;
        rename_repository(&finished.uri(), &token, "firm/old-code", "firm/new-code")
            .await
            .unwrap();
        assert!(finished
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[tokio::test]
    async fn an_unready_or_refused_rename_is_an_error() {
        let token = Credential::from("synthetic-token");
        let both = forge(200, 200).await;
        let error = rename_repository(&both.uri(), &token, "firm/old-code", "firm/new-code")
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("Forgejo repository is not ready to rename"),
            "{error}"
        );

        let refused = forge(200, 404).await;
        Mock::given(method("PATCH"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&refused)
            .await;
        let error = rename_repository(&refused.uri(), &token, "firm/old-code", "firm/new-code")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Forgejo rename returned 403 Forbidden");

        let error = rename_repository(&refused.uri(), &token, "old-code", "firm/new-code")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Forgejo follow-up is missing its owner");
        let error = rename_repository(&refused.uri(), &token, "firm/old-code", "new-code")
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "Forgejo follow-up is missing its new name"
        );
    }

    #[test]
    fn a_job_prints_each_follow_up_with_its_state() {
        print_job(&job(
            &[
                ("forgejo_repository", "firm/old-code", "firm/new-code"),
                ("repository_url", "a", "b"),
            ],
            &["forgejo_repository"],
        ));
    }

    /// An installation that does not answer leaves the rename pending, and only that installation is asked.
    #[tokio::test]
    async fn an_unreachable_installation_fails_the_rename() {
        let refused = crate::test_https::refuse_https();
        std::env::set_var("NAVIGATOR_FORGEJO_ROOT_URL", "https://forge.example.test/");
        let pending = job(
            &[("forgejo_repository", "firm/old-code", "firm/new-code")],
            &[],
        );
        let bin = tempfile::tempdir().unwrap();
        let git = bin.path().join("git");
        std::fs::write(&git, "#!/bin/sh\ncat\necho password=example-value\n").unwrap();
        std::fs::set_permissions(&git, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let previous = crate::test_env::RestoreEnv::of(["PATH"]);
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let result = apply_forgejo(&pending).await;
        drop(previous);
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        assert!(result.is_err());
        let refused = refused.lock().unwrap();
        assert!(!refused.is_empty(), "the installation was asked");
        assert!(refused.iter().all(|host| host == "forge.example.test:443"));
    }
}
