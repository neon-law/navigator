//! Offline layout gate for the Firm workspace repository.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{ensure, Context as _, Result};
use serde::Deserialize;
use walkdir::WalkDir;

const MANIFEST: &str = "workspace.yaml";
const CLAUSES: &str = "clauses/library.yaml";

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    FirmWorkspace,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(rename = "kind")]
    _kind: Kind,
    retainer: Option<String>,
}

pub(super) fn recognizes(root: &Path) -> bool {
    root.join(MANIFEST).symlink_metadata().is_ok()
        || root.file_name().is_some_and(|name| name == "workspace")
            && !root.join(super::manifest::FILE).exists()
}

pub(super) fn gate(root: &Path) -> ExitCode {
    match validate(root) {
        Ok(()) => {
            println!("Validated Firm workspace layout");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project gate: Firm workspace: {error:#}");
            ExitCode::from(1)
        }
    }
}

fn validate(root: &Path) -> Result<()> {
    for entry in WalkDir::new(root)
        .min_depth(1)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| entry.depth() != 1 || entry.file_name() != ".git")
    {
        let entry = entry?;
        let path = entry.path().strip_prefix(root)?;
        let relative = path.to_str().context("workspace paths must be UTF-8")?;
        let file = entry.file_type().is_file();
        let directory = entry.file_type().is_dir();
        let components: Vec<_> = relative.split('/').collect();
        let allowed = match components.as_slice() {
            ["README.md" | "AGENTS.md" | MANIFEST | ".gitignore"]
            | ["drafts" | "skills", ".gitkeep"]
            | ["clauses", "library.yaml"] => file,
            ["drafts" | "skills" | "clauses" | ".github"] => directory,
            ["drafts", name] => file && name.strip_suffix(".md").is_some_and(valid_template_code),
            ["skills", name] if directory => {
                ensure!(
                    model::workspace::is_valid_slug(name),
                    "invalid skill directory `{relative}`"
                );
                require_file(root, &format!("{relative}/SKILL.md"))?;
                true
            }
            ["skills", _, _, ..] | [".github", _, ..] => file || directory,
            _ => false,
        };
        ensure!(allowed, "unexpected workspace path `{relative}`");
    }

    for path in ["README.md", "AGENTS.md", MANIFEST, CLAUSES] {
        require_file(root, path)?;
    }
    for path in ["drafts", "skills"] {
        ensure!(root.join(path).is_dir(), "missing directory `{path}/`");
    }

    let manifest: Manifest =
        serde_yaml::from_str(&fs::read_to_string(root.join(MANIFEST))?).context(MANIFEST)?;
    if let Some(code) = manifest.retainer {
        ensure!(
            valid_template_code(&code),
            "{MANIFEST}: invalid retainer template code"
        );
    }
    let clauses = fs::read_to_string(root.join(CLAUSES)).context(CLAUSES)?;
    rules::clauses::parse_library(&clauses)
        .map_err(anyhow::Error::msg)
        .context(CLAUSES)?;
    Ok(())
}

fn require_file(root: &Path, path: &str) -> Result<()> {
    ensure!(
        root.join(path)
            .symlink_metadata()
            .is_ok_and(|meta| meta.is_file()),
        "expected a regular file at `{path}`"
    );
    Ok(())
}

fn valid_template_code(code: &str) -> bool {
    !code.is_empty()
        && code.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}
