use std::fs;
use std::path::Path;

use assert_cmd::Command;
use predicates::str;

const SKILL: &str = "---\nname: demo\ndescription: Run the sample procedure.\n---\n\n# Demo\n\nRun the procedure.\n";

fn fixture(root: &Path, text: &str) {
    fs::create_dir_all(root.join(".agents/skills/demo")).unwrap();
    fs::write(root.join(".agents/skills/demo/SKILL.md"), text).unwrap();
    fs::create_dir_all(root.join(".firm/sample")).unwrap();
}

#[test]
fn dry_run_plans_a_signed_firm_review_without_mutating_the_workspace() {
    let root = tempfile::tempdir().unwrap();
    let contents = format!("{SKILL}\nFirst short line.\nSecond short line.\n");
    fixture(root.path(), &contents);
    Command::cargo_bin("navigator")
        .unwrap()
        .args([
            "skill",
            "move",
            "demo",
            "--to",
            "firm",
            "--dry-run",
            "--dir",
        ])
        .arg(root.path())
        .env("HOME", root.path())
        .assert()
        .success()
        .stdout(str::contains("Fixed 1 file(s); 0 remaining violation(s)"))
        .stdout(str::contains("Would open a signed review from main"));
    assert_eq!(
        fs::read_to_string(root.path().join(".agents/skills/demo/SKILL.md")).unwrap(),
        contents
    );
    assert_eq!(
        fs::read_dir(root.path().join(".agents/skills"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(
        fs::read_dir(root.path().join(".firm/sample"))
            .unwrap()
            .count(),
        0
    );
}

#[test]
fn release_move_reports_a_case_number_on_its_original_line() {
    let root = tempfile::tempdir().unwrap();
    let case = ["2:24", "-cv-", "01234"].concat();
    fixture(
        root.path(),
        &format!("{SKILL}\nSee Case No. {case} for the example.\n"),
    );
    Command::cargo_bin("navigator")
        .unwrap()
        .args(["skill", "move", "demo", "--to", "release", "--dir"])
        .arg(root.path())
        .env("HOME", root.path())
        .assert()
        .failure()
        .stderr(str::contains("SKILL.md:10: claim, case, or docket number"));
    assert_eq!(
        fs::read_dir(root.path().join(".agents/skills"))
            .unwrap()
            .count(),
        1
    );
}

#[test]
fn release_move_names_supporting_files_it_cannot_install() {
    let root = tempfile::tempdir().unwrap();
    fixture(root.path(), SKILL);
    fs::create_dir(root.path().join(".agents/skills/demo/scripts")).unwrap();
    fs::write(
        root.path().join(".agents/skills/demo/scripts/demo.sh"),
        "#!/bin/sh\n",
    )
    .unwrap();
    Command::cargo_bin("navigator")
        .unwrap()
        .args([
            "skill",
            "move",
            "demo",
            "--to",
            "release",
            "--dry-run",
            "--dir",
        ])
        .arg(root.path())
        .assert()
        .failure()
        .stderr(str::contains(
            "WORKSPACE_SKILLS embeds only SKILL.md; release cannot install scripts/demo.sh",
        ));
}
