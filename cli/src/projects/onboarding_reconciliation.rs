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
