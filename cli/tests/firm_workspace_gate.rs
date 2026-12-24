use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};

fn workspace(root: &Path) {
    for directory in [".git", "drafts", "skills/start-matter", "clauses"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    for (path, body) in [
        ("README.md", "# Firm workspace\n"),
        ("AGENTS.md", "# Firm instructions\n"),
        (
            "workspace.yaml",
            "kind: firm_workspace\nretainer: onboarding__letter\n",
        ),
        (
            "clauses/library.yaml",
            "example@1:\n  kind: onboarding\n  body: Synthetic specimen.\n",
        ),
        (
            "drafts/onboarding__letter.md",
            "---\nkind: onboarding\n---\n\nExample.\n",
        ),
        ("skills/start-matter/SKILL.md", "# Start a matter\n"),
    ] {
        fs::write(root.join(path), body).unwrap();
    }
}

fn gate(root: &Path, options: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_navigator"));
    command
        .args(["project", "gate"])
        .args(options)
        .current_dir(root)
        .env_remove("CI");
    if options.contains(&"--ci") {
        command.env("CI", "true");
    }
    command.output().unwrap()
}

fn diagnostic(result: &Output) -> String {
    String::from_utf8_lossy(&result.stderr).into_owned()
}

#[test]
fn firm_workspace_uses_its_own_offline_gate() {
    let dir = tempfile::tempdir().unwrap();
    workspace(dir.path());
    for options in [&[][..], &["--ci"], &["--check"], &["--tracked-files"]] {
        let result = gate(dir.path(), options);
        assert!(result.status.success(), "{}", diagnostic(&result));
        assert!(String::from_utf8_lossy(&result.stdout).contains("Firm workspace"));
    }
    // A Firm with no authored retainer names none.
    fs::write(dir.path().join("workspace.yaml"), "kind: firm_workspace\n").unwrap();
    let result = gate(dir.path(), &[]);
    assert!(result.status.success(), "{}", diagnostic(&result));
}

#[test]
fn gate_refuses_incomplete_or_mixed_firm_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    workspace(&root);

    for (path, body) in [
        ("navigator.yaml", "project: sample-estate\n"),
        ("drafts/signed.pdf", "synthetic specimen\n"),
        ("skills/orphan.txt", "outside a skill directory\n"),
    ] {
        fs::write(root.join(path), body).unwrap();
        let result = gate(&root, &[]);
        assert_eq!(result.status.code(), Some(1), "{}", diagnostic(&result));
        assert!(
            diagnostic(&result).contains(path),
            "{}",
            diagnostic(&result)
        );
        fs::remove_file(root.join(path)).unwrap();
    }

    let outside = dir.path().join("outside.md");
    fs::write(&outside, "Outside the workspace.\n").unwrap();
    let link = "skills/start-matter/link.md";
    symlink(outside, root.join(link)).unwrap();
    let result = gate(&root, &[]);
    assert_eq!(result.status.code(), Some(1));
    assert!(diagnostic(&result).contains(link));
    fs::remove_file(root.join(link)).unwrap();

    fs::write(root.join("clauses/library.yaml"), "unknown: {}\n").unwrap();
    assert!(diagnostic(&gate(&root, &[])).contains("clauses/library.yaml"));
    fs::remove_file(root.join("workspace.yaml")).unwrap();
    assert!(diagnostic(&gate(&root, &[])).contains("workspace.yaml"));
}
