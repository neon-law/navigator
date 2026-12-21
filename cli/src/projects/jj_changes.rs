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

#[cfg(test)]
mod tests {
    use super::*;

    const ROW: &str = r#"{"commit_id":"c1","change_id":"k1","description":"File answer","signed":true,"conflict":false,"divergent":false}"#;

    #[test]
    fn changes_decode_each_logged_line_and_change_needs_exactly_one() {
        let _jj = crate::projects::test_login::jj_stand_in();
        let dir = tempfile::tempdir().unwrap();
        let outside = change(dir.path(), "@").err().unwrap();
        assert_eq!(outside.to_string(), "run from a Jujutsu checkout root");
        std::fs::create_dir(dir.path().join(".jj")).unwrap();
        std::fs::write(dir.path().join(".jj/log"), format!("{ROW}\n")).unwrap();
        let one = change(dir.path(), "@").unwrap();
        assert_eq!(
            (one.commit_id.as_str(), one.change_id.as_str()),
            ("c1", "k1")
        );
        assert_eq!(one.description, "File answer");
        assert!(one.signed && !one.conflict && !one.divergent);
        std::fs::write(dir.path().join(".jj/log"), format!("{ROW}\n{ROW}\n")).unwrap();
        assert_eq!(changes(dir.path(), "all()").unwrap().len(), 2);
        let many = change(dir.path(), "all()").err().unwrap();
        assert_eq!(many.to_string(), "select exactly one Jujutsu change");
        std::fs::write(dir.path().join(".jj/log"), "not json\n").unwrap();
        let garbled = changes(dir.path(), "@").err().unwrap();
        assert_eq!(garbled.to_string(), "decode Jujutsu change");
    }
}
