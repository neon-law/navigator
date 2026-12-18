//! `hudson --version` names the published release it was built as, so the
//! release job can prove `build.rs` saw `NAVIGATOR_RELEASE_TAG`. A build that
//! names no published release says so with `-dev`.

use assert_cmd::Command;
use predicates::str;

#[test]
fn version_reports_the_release_tag_when_set() {
    Command::cargo_bin("hudson")
        .unwrap()
        .env("NAVIGATOR_RELEASE_TAG", "26.6.5")
        .arg("--version")
        .assert()
        .success()
        .stdout("hudson 26.6.5\n");
}

#[test]
fn an_unreleased_build_reports_a_dev_version() {
    Command::cargo_bin("hudson")
        .unwrap()
        .env_remove("NAVIGATOR_RELEASE_TAG")
        .arg("--version")
        .assert()
        .success()
        .stdout(str::ends_with("-dev\n"));
}
