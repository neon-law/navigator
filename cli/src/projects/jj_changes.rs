//! Read metadata for the selected Jujutsu changes.
use std::{path::Path, process::Command};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;

/// Snapshot change metadata without passing description text through a shell.
#[derive(Deserialize)]
pub(super) struct JujutsuChange {
    pub commit_id: String,
    pub change_id: String,
    pub description: String,
    pub signed: bool,
    pub conflict: bool,
    pub divergent: bool,
}

pub(super) fn changes(dir: &Path, revision: &str) -> Result<Vec<JujutsuChange>> {
    ensure!(dir.join(".jj").is_dir(), "run from a Jujutsu checkout root");
    let template = r#"json({"commit_id" => commit_id, "change_id" => change_id, "description" => description, "signed" => if(signature, true, false), "conflict" => conflict, "divergent" => divergent}) ++ "\n""#;
    let output = Command::new(super::jj::program())
        .current_dir(dir)
        .args([
            "log",
            "--no-graph",
            "--no-pager",
            "-r",
            revision,
            "-T",
            template,
        ])
        .output()
        .context("read Jujutsu changes")?;
    ensure!(output.status.success(), "could not read Jujutsu revisions");
    String::from_utf8(output.stdout)?
        .lines()
        .map(|line| serde_json::from_str(line).context("decode Jujutsu change"))
        .collect()
}

pub(super) fn change(dir: &Path, revision: &str) -> Result<JujutsuChange> {
    let mut selected = changes(dir, revision)?;
    ensure!(selected.len() == 1, "select exactly one Jujutsu change");
    Ok(selected.remove(0))
}
