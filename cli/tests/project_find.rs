use assert_cmd::Command;
use std::fs;

#[test]
fn a_misspelled_code_finds_a_local_checkout_without_a_site_login() {
    let home = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir().unwrap();
    for code in ["sample-litigation", "sample-estate"] {
        fs::create_dir_all(root.path().join(code)).unwrap();
        fs::write(root.path().join(code).join("navigator.yaml"), "code: x\n").unwrap();
    }
    let navigator = || {
        let mut command = Command::cargo_bin("navigator").unwrap();
        command
            .env("HOME", home.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", home.path().join("none.json"))
            .args(["project", "find"]);
        command
    };

    let found = navigator()
        .args(["litigaton", "--json", "--dir"])
        .arg(root.path())
        .assert()
        .success();
    let output = found.get_output();
    let matches: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(matches[0]["code"], "sample-litigation");
    assert_eq!(matches.as_array().unwrap().len(), 1);
    assert!(String::from_utf8_lossy(&output.stderr).contains("local checkouts only"));

    navigator()
        .args(["estate", "--dir"])
        .arg(root.path())
        .assert()
        .success()
        .stdout(predicates::str::starts_with("sample-estate  "));

    navigator()
        .args(["probate", "--dir"])
        .arg(root.path())
        .assert()
        .code(1)
        .stderr(predicates::str::contains("no Project matches"));
}
