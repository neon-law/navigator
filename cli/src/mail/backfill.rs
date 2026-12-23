//! `navigator mail backfill` — file the attachments of messages already saved
//! under `mail/`, and the count `project gate --check` reports.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};

use super::{parse_eml_file, parse_eml_for_filing, ParseOptions, ProjectFlags};

/// One saved message carrying attachments the Project does not hold.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Unfiled {
    pub path: PathBuf,
    pub attachments: Vec<String>,
}

/// Every saved `.eml` below `dir` with an attachment whose bytes are not in
/// `held`, sorted by path. A draft or a file that is not a message has
/// nothing to file. A Project that saved no mail has no directory.
pub(crate) fn unfiled(dir: &Path, held: &HashSet<String>) -> Result<Vec<Unfiled>> {
    let mut found = Vec::new();
    if !dir.is_dir() {
        return Ok(found);
    }
    for entry in walkdir::WalkDir::new(dir).sort_by_file_name() {
        let entry = entry.context("read the saved mail folder")?;
        let path = entry.path();
        if !entry.file_type().is_file()
            || path
                .extension()
                .is_none_or(|extension| !extension.eq_ignore_ascii_case("eml"))
        {
            continue;
        }
        let bytes = std::fs::read(path).with_context(|| format!("read {}", path.display()))?;
        let attachments: Vec<String> = parse_eml_for_filing(&bytes)
            .into_iter()
            .flat_map(|message| message.attachments)
            .filter(|part| !held.contains(&model::documents::sha256_hex(&part.bytes)))
            .map(|part| part.filename)
            .collect();
        if !attachments.is_empty() {
            found.push(Unfiled {
                path: path.to_path_buf(),
                attachments,
            });
        }
    }
    Ok(found)
}

pub(super) async fn run(
    dir: &Path,
    (project, host): ProjectFlags<'_>,
    kind: Option<&str>,
    dry_run: bool,
) -> Result<()> {
    let local = crate::projects::manifest::read(Path::new("."));
    let project = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?;
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let client = crate::remote::DocumentClient::connect(host, project).await?;
    let documents = client.list_documents().await?;
    let held = documents.iter().map(|row| row.sha256_hex.clone()).collect();
    let messages = unfiled(dir, &held)?;
    if messages.is_empty() {
        println!("Every attachment of the saved messages is filed");
        return Ok(());
    }
    let mut failed = 0;
    for message in &messages {
        println!("{}", message.path.display());
        for name in &message.attachments {
            println!("  {name}");
        }
        if dry_run {
            continue;
        }
        // A message filed client-visible keeps that visibility; its
        // attachments file as internal either way.
        let digest = model::documents::sha256_hex(&std::fs::read(&message.path)?);
        let visibility = documents
            .iter()
            .find(|row| row.sha256_hex == digest)
            .map(|row| row.visibility.as_str());
        let options = ParseOptions {
            kind,
            visibility,
            ..ParseOptions::default()
        };
        if let Err(error) = parse_eml_file(&message.path, project, host, options).await {
            eprintln!("{}: {error:#}", message.path.display());
            failed += 1;
        }
    }
    let count: usize = messages
        .iter()
        .map(|message| message.attachments.len())
        .sum();
    if dry_run {
        println!(
            "Would file {count} attachment(s) from {} message(s)",
            messages.len()
        );
    }
    anyhow::ensure!(
        failed == 0,
        "{failed} message(s) were not filed; run the command again after fixing them"
    );
    Ok(())
}
