//! `navigator project rename` — change a Project code and record the follow-up.
//!
//! The site renames the row and stores the DevOps job. This command also
//! updates `project.name` in the checkout's `navigator.yaml` when that file
//! names the code that just changed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use serde::Deserialize;
use uuid::Uuid;

use crate::{projects::manifest, projects::set::replace_project_key, projects::surfaces, remote};

#[derive(Debug, Deserialize)]
struct RenameResponse {
    job: RenameJob,
}

#[derive(Debug, Deserialize)]
struct RenameJob {
    id: Uuid,
    old_code: String,
    new_code: String,
    follow_ups: Vec<FollowUp>,
}

#[derive(Debug, Deserialize)]
struct FollowUp {
    target: String,
}

pub async fn run(host: Option<&str>, project_code: Option<&str>, new_code: &str) -> ExitCode {
    match rename(Path::new("."), host, project_code, new_code).await {
        Ok(job) => {
            println!("recorded Project code rename {}", job.id);
            let targets: Vec<_> = job
                .follow_ups
                .iter()
                .map(|step| step.target.as_str())
                .collect();
            println!("follow-up: {}", targets.join(", "));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project rename: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn rename(
    dir: &Path,
    host: Option<&str>,
    project_code: Option<&str>,
    new_code: &str,
) -> Result<RenameJob> {
    let parsed = manifest::read(dir).unwrap_or_default();
    let host = host
        .or(parsed.host.as_deref())
        .context("navigator.yaml must declare project.host or pass --host")?;
    let project_code = project_code
        .or(parsed.project.as_deref())
        .context("navigator.yaml must declare project.name or pass a Project code")?;
    let (base, token) = remote::resolve(Some(host))?;
    let id = surfaces::resolve_project_id(&base, &token, project_code).await?;
    let response = remote::authenticated_client_builder(&base)?
        .build()?
        .post(format!("{base}/app/api/projects/{id}/code"))
        .bearer_auth(token)
        .json(&serde_json::json!({ "code": new_code }))
        .send()
        .await
        .context("rename the Project code")?;
    let status = response.status();
    let body = response.text().await.context("read the rename response")?;
    if !status.is_success() {
        anyhow::bail!("rename refused: {status}");
    }
    let RenameResponse { job } = serde_json::from_str(&body).context("read the rename job")?;
    if parsed.project.as_deref() == Some(job.old_code.as_str()) {
        write_renamed_manifest(&dir.join("navigator.yaml"), &job.new_code)?;
    }
    Ok(job)
}

fn write_renamed_manifest(path: &PathBuf, new_code: &str) -> Result<()> {
    let original = std::fs::read_to_string(path).context("read navigator.yaml")?;
    let updated = replace_project_key(&original, "name", new_code)?;
    let recorded = manifest::parse(&updated)
        .map_err(anyhow::Error::msg)?
        .project;
    if recorded.as_deref() != Some(new_code) {
        anyhow::bail!("navigator.yaml did not record the renamed code");
    }
    let findings = manifest::lint_contents(path, &updated);
    if let Some(finding) = findings.into_iter().find(|finding| !finding.warning) {
        anyhow::bail!("{} ({}): {}", finding.code, finding.line, finding.message);
    }
    let dir = path.parent().context("find the manifest directory")?;
    let mut staged = tempfile::NamedTempFile::new_in(dir)?;
    staged
        .as_file()
        .set_permissions(std::fs::metadata(path)?.permissions())?;
    staged.write_all(updated.as_bytes())?;
    staged.persist(path).context("write navigator.yaml")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_the_manifest_cannot_record_leaves_the_file_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("navigator.yaml");
        assert!(write_renamed_manifest(&path, "renamed").is_err());
        let original = "project:\n  name: sample\n  host: site.example.test\n";
        std::fs::write(&path, original).unwrap();
        for code in ["~", "[", "Not A Slug"] {
            assert!(write_renamed_manifest(&path, code).is_err(), "{code}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
        }
        let error = write_renamed_manifest(&path, "renamed").unwrap_err();
        assert!(error.to_string().starts_with("Y016 (1): "), "{error}");

        // Text that only looks like the project map is not the recorded code.
        let quoted = format!("note: |\n  project:\n{original}");
        std::fs::write(&path, &quoted).unwrap();
        let error = write_renamed_manifest(&path, "renamed").unwrap_err();
        assert!(error.to_string().contains("did not record"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), quoted);

        std::fs::remove_file(&path).unwrap();
        crate::projects::repository::emit_scaffold(
            dir.path(),
            "sample",
            "site.example.test",
            "lawyer@example.test",
            "client@example.com",
        )
        .unwrap();
        write_renamed_manifest(&path, "renamed").unwrap();
        assert_eq!(
            manifest::read(dir.path()).unwrap().project.as_deref(),
            Some("renamed")
        );
    }
}
