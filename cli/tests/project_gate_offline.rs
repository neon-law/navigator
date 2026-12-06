//! `navigator project gate --offline` from a local build: trademark files are
//! checked in the gate, no live check runs, and the build runs the gate
//! itself rather than handing it to the pinned release.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::prelude::PredicateBooleanExt;
use predicates::str;
use tempfile::TempDir;

fn write(dir: &Path, rel: &str, contents: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

const APPLICATION: &str = "mark:
  text: EXAMPLEMARK
  type: standard_characters
owner:
  name: Example Holdings LLC
  entity_type: limited liability company
  jurisdiction: Nevada
classes:
  - number: 9
    basis: intent_to_use
    identification: Downloadable game software
";

fn project() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    assert!(std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(root)
        .status()
        .unwrap()
        .success());
    write(
        root,
        "navigator.yaml",
        "version: 26.10.24\nproject:\n  host: gates.example.test\n  name: synthetic\n  \
         lawyer_dri: pat@example.invalid\n  client_dri: sam@example.invalid\n  \
         private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n",
    );
    write(root, "README.md", "# synthetic\n\nProject source.\n");
    // The layout pass holds the canonical CODEOWNERS and workflow bytes.
    write(root, ".github/CODEOWNERS", "# CODEOWNERS\n\n* @shicholas\n");
    write(
        root,
        ".github/workflows/ci.yml",
        "name: ci\n\non:\n  pull_request:\n\npermissions:\n  contents: read\n  id-token: write\n\n\
         jobs:\n  ci:\n    uses: neon-law/navigator/.github/workflows/project-gate.yml@26.10.24\n",
    );
    write(
        root,
        ".github/workflows/cd.yml",
        "name: cd\n\non:\n  push:\n    branches: [main]\n  workflow_dispatch:\n\npermissions:\n  \
         contents: read\n  id-token: write\n\njobs:\n  gate:\n    \
         uses: neon-law/navigator/.github/workflows/project-gate.yml@26.10.24\n  publish:\n    \
         needs: gate\n    uses: neon-law/navigator/.github/workflows/project-publish.yml@26.10.24\n",
    );
    write(
        root,
        "AGENTS.md",
        include_str!("../src/projects/agent_contract.md"),
    );
    write(
        root,
        ".claude/settings.json",
        include_str!("../src/projects/claude_settings.json"),
    );
    write(root, "trademarks/examplemark.yaml", APPLICATION);
    dir
}

fn gate(root: &Path) -> Command {
    let mut command = Command::cargo_bin("navigator").unwrap();
    command
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", root.join(".home"))
        .env("XDG_CACHE_HOME", root.join(".cache"))
        .env("NO_COLOR", "1")
        .args(["project", "gate", "--offline"]);
    // A coverage build writes its counters where this names, never into the
    // synthetic Project, whose layout pass would refuse the file.
    if let Some(profile) = std::env::var_os("LLVM_PROFILE_FILE") {
        command.env("LLVM_PROFILE_FILE", profile);
    }
    command
}

#[test]
fn an_invalid_trademark_file_fails_the_offline_gate_and_passes_once_fixed() {
    let dir = project();
    let root = dir.path();
    write(
        root,
        "trademarks/examplemark.yaml",
        &APPLICATION.replace("number: 9", "number: 46"),
    );
    gate(root)
        .assert()
        .code(1)
        .stdout(str::contains("trademarks/examplemark.yaml").and(str::contains("TM002")))
        .stderr(str::contains("in place of pinned release 26.10.24"));

    write(root, "trademarks/examplemark.yaml", APPLICATION);
    gate(root)
        .assert()
        .success()
        .stdout(str::contains(
            "Validated 1 trademark application(s), found 0 error(s)",
        ))
        .stderr(str::contains("live project status").not());
    assert!(
        !root.join(".cache/navigator/releases").exists(),
        "a local build never downloads the pinned release"
    );
}

#[test]
fn a_trademark_file_that_is_not_an_application_is_a_finding() {
    let dir = project();
    write(dir.path(), "trademarks/examplemark.yaml", "records: []\n");
    gate(dir.path())
        .assert()
        .code(1)
        .stdout(str::contains("TM000"));
}
