use assert_cmd::Command;
use predicates::{prelude::PredicateBooleanExt, str::contains};

#[test]
fn audiobook_help_names_the_local_inputs_and_output() {
    Command::new(assert_cmd::cargo::cargo_bin!("navigator"))
        .args(["audiobook", "--help"])
        .assert()
        .success()
        .stdout(
            contains("Create a chaptered audiobook on macOS")
                .and(contains("--file"))
                .and(contains("--voice"))
                .and(contains("--out")),
        );
}

#[cfg(target_os = "macos")]
#[test]
fn audiobook_command_leaves_an_existing_file_alone() {
    let temp = tempfile::tempdir().unwrap();
    let source = temp.path().join("missing.md");
    let output = temp.path().join("existing.m4b");
    std::fs::write(&output, b"existing audiobook").unwrap();

    Command::new(assert_cmd::cargo::cargo_bin!("navigator"))
        .args(["audiobook", "--file"])
        .arg(source)
        .args(["--voice", "Synthetic Voice", "--out"])
        .arg(&output)
        .assert()
        .code(2)
        .stderr(contains("choose a new audiobook output path"));
    assert_eq!(std::fs::read(output).unwrap(), b"existing audiobook");
}
