//! Audit a Project manifest's reference to a previously filed `DocuSign` retainer.
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{anyhow, ensure, Context, Result};
use serde_json::{json, Value};

pub async fn run(host: Option<&str>, roots: &[PathBuf], apply: bool) -> ExitCode {
    let mut successful = true;
    let current = PathBuf::from(".");
    let roots = if roots.is_empty() {
        std::slice::from_ref(&current)
    } else {
        roots
    };
    for root in roots {
        match reconcile(host, root, apply).await {
            Ok(project) => println!("{project}"),
            Err(error) => {
                eprintln!("{}: {error:#}", root.display());
                successful = false;
            }
        }
    }
    if successful {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn reconcile(host: Option<&str>, root: &Path, apply: bool) -> Result<Value> {
    let manifest =
        std::fs::read_to_string(root.join(super::manifest::FILE)).context("read navigator.yaml")?;
    let project = super::manifest::parse(&manifest).map_err(|error| anyhow!("{error}"))?;
    let declaration = project
        .esignature_retainer
        .ok_or_else(|| anyhow!("Declare project.esignature_retainer in navigator.yaml"))?;
    let code = project
        .project
        .ok_or_else(|| anyhow!("navigator.yaml has no Project code"))?;
    let pointer_path =
        crate::document_sync::pointer_path_for_slug(root, Path::new(&declaration.signed_document));
    let pointer = crate::document_sync::read_pointer(&pointer_path)?
        .ok_or_else(|| anyhow!("The declared signed document pointer is missing"))?;
    pointer.validate()?;
    ensure!(
        pointer.kind == "onboarding"
            && pointer.docusign_envelope_id == Some(declaration.envelope_id),
        "The pointer must name this DocuSign envelope on the signed Onboarding document"
    );
    let (base, token) = crate::remote::resolve(host.or(project.host.as_deref()))?;
    let id = super::surfaces::resolve_project_id(&base, &token, &code).await?;
    let reply = crate::remote::authenticated_client_builder(&base)?
        .build()?
        .post(format!(
            "{base}/app/api/projects/{id}/documents/{}/reconcile-retainer",
            pointer.current_version.asset_id
        ))
        .bearer_auth(token)
        .json(
            &json!({"slug":declaration.signed_document, "envelope_id":declaration.envelope_id,
            "sha256":pointer.current_version.sha256, "apply":apply}),
        )
        .send()
        .await
        .context("reconcile historical DocuSign retainer")?;
    let status = reply.status();
    let mut result: Value = reply
        .json()
        .await
        .context("read retainer reconciliation result")?;
    ensure!(
        status.is_success(),
        "{code} {status}: {}",
        result["message"]
            .as_str()
            .or_else(|| result["error"].as_str())
            .unwrap_or("Reconciliation refused")
    );
    result["project"] = json!(code);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_login::{answer, site};

    const ENVELOPE: &str = "0199b9e4-14b7-7ad0-87a5-71ef24a46d41";
    const ASSET: &str = "00000000-0000-0000-0000-000000000001";

    fn checkout(host: &str, retainer: bool, kind: &str, envelope: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let declaration = if retainer {
            format!("  esignature_retainer:\n    provider: docusign\n    envelope_id: {ENVELOPE}\n    signed_document: onboarding/engagement-letter_signed.pdf\n")
        } else {
            String::new()
        };
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  host: {host}\n  name: matter\n{declaration}"),
        )
        .unwrap();
        let pointer = dir
            .path()
            .join("blobs/onboarding/engagement-letter_signed.pdf.yaml");
        std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        std::fs::write(
            pointer,
            format!("kind: {kind}\nvisibility: internal\ndocusign_envelope_id: {envelope}\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: {ASSET}\n", "a".repeat(64)),
        )
        .unwrap();
        dir
    }

    fn route(id: &str) -> String {
        format!("/app/api/projects/{id}/documents/{ASSET}/reconcile-retainer")
    }

    #[tokio::test]
    async fn reconciliation_posts_the_declared_envelope_and_names_the_project() {
        let id = uuid::Uuid::new_v4().to_string();
        let (server, _login) = site(json!([{ "id": id, "code": "matter" }])).await;
        answer(
            &server,
            "POST",
            &route(&id),
            200,
            json!({"reconciled": true}),
        )
        .await;
        let dir = checkout(&server.uri(), true, "onboarding", ENVELOPE);
        let result = reconcile(None, dir.path(), true).await.unwrap();
        assert_eq!(result["project"], "matter");
        assert_eq!(result["reconciled"], true);
        let requests = server.received_requests().await.unwrap();
        let body: Value = requests.last().unwrap().body_json().unwrap();
        assert_eq!(body["envelope_id"], ENVELOPE);
        assert_eq!(body["apply"], true);
        assert_eq!(
            run(None, &[dir.path().to_path_buf()], false).await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn a_refused_reconciliation_reports_the_site_message() {
        let id = uuid::Uuid::new_v4().to_string();
        let (server, _login) = site(json!([{ "id": id, "code": "matter" }])).await;
        answer(
            &server,
            "POST",
            &route(&id),
            409,
            json!({"error": "hash differs"}),
        )
        .await;
        let dir = checkout(&server.uri(), true, "onboarding", ENVELOPE);
        let error = reconcile(None, dir.path(), false).await.unwrap_err();
        assert!(format!("{error:#}").contains("hash differs"), "{error:#}");
    }

    #[tokio::test]
    async fn reconciliation_refuses_an_undeclared_or_mismatched_retainer() {
        let undeclared = checkout("https://example.test", false, "onboarding", ENVELOPE);
        let error = reconcile(None, undeclared.path(), false).await.unwrap_err();
        assert!(error.to_string().contains("esignature_retainer"));
        let mismatched = checkout(
            "https://example.test",
            true,
            "onboarding",
            "0199b9e4-14b7-7ad0-87a5-71ef24a46d42",
        );
        let error = reconcile(None, mismatched.path(), false).await.unwrap_err();
        assert!(error.to_string().contains("DocuSign envelope"));
        let missing = tempfile::tempdir().unwrap();
        assert_eq!(
            run(
                None,
                &[
                    missing.path().to_path_buf(),
                    mismatched.path().to_path_buf()
                ],
                false
            )
            .await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_checkout_that_cannot_be_reconciled_says_what_is_missing() {
        let project = uuid::Uuid::from_u128(1).to_string();
        let (server, _login) = site(json!([{ "id": project, "code": "matter" }])).await;
        let dir = checkout(&server.uri(), true, "onboarding", ENVELOPE);
        answer(
            &server,
            "POST",
            &route(&project),
            409,
            json!({"error": "conflict"}),
        )
        .await;
        let refused = reconcile(None, dir.path(), true)
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains("conflict"), "{refused}");

        let blob = dir
            .path()
            .join("blobs/onboarding/engagement-letter_signed.pdf.yaml");
        std::fs::remove_file(blob).unwrap();
        let missing = reconcile(None, dir.path(), true)
            .await
            .unwrap_err()
            .to_string();
        assert!(missing.contains("pointer is missing"), "{missing}");
        let manifest = dir.path().join("navigator.yaml");
        for (contents, expected) in [
            ("- a list\n", "must be a mapping"),
            (
                "project:\n  host: site.example.test\n  name: matter\n",
                "Declare project.esignature_retainer",
            ),
        ] {
            std::fs::write(&manifest, contents).unwrap();
            let error = reconcile(None, dir.path(), true)
                .await
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[tokio::test]
    async fn no_named_root_reconciles_the_current_directory() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::no_named_root_reconciles_the_current_directory"
        )) {
            return;
        }
        let project = uuid::Uuid::from_u128(1).to_string();
        let (server, _login) = site(json!([{ "id": project, "code": "matter" }])).await;
        answer(
            &server,
            "POST",
            &route(&project),
            200,
            json!({"reconciled": true}),
        )
        .await;
        let dir = checkout(&server.uri(), true, "onboarding", ENVELOPE);
        std::env::set_current_dir(dir.path()).unwrap();
        assert_eq!(run(None, &[], false).await, ExitCode::SUCCESS);
        std::fs::remove_file("navigator.yaml").unwrap();
        assert_eq!(run(None, &[], false).await, ExitCode::FAILURE);
    }
}
