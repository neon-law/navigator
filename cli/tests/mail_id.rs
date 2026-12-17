//! `navigator mail id` turns a Gmail link pasted from the browser into the API id, offline.
use std::process::Command;

fn mail_id(reference: &str) -> std::process::Output {
    let dir = tempfile::tempdir().unwrap();
    Command::new(assert_cmd::cargo::cargo_bin!("navigator"))
        .current_dir(dir.path())
        .args(["mail", "id", reference])
        .env("NAVIGATOR_CREDENTIALS_FILE", dir.path().join("absent.json"))
        .env_remove("NAVIGATOR_MAIL_HOST")
        .output()
        .unwrap()
}

#[test]
fn a_browser_link_prints_its_api_id_without_a_session() {
    // Synthetic web id; the open-draft `?compose=` suffix Gmail appends is ignored.
    let output = mail_id(
        "https://mail.google.com/mail/u/0/#inbox/FMfcgzQcqbThLrGqQsnjtQPDxLcKcpDw?compose=new",
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "19a24cff5a335f79\n"
    );
}

#[test]
fn a_link_without_an_api_id_points_at_mail_search() {
    let output = mail_id(
        "https://mail.google.com/mail/u/0/#sent/hxTnWLsSgZFtzTnCPbnHcvHmljQSrDDfZXkDZLjbFLLzr",
    );
    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("navigator mail search"), "{stderr}");
}
