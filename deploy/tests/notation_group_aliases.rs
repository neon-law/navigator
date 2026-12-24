//! `hudson drafts …` and `hudson templates …` are visible clap aliases
//! of `hudson notation …` (ENG-699): the same command variants, dispatched
//! through the same match arms, just reachable under two more names an
//! operator reaching for "draft" or "template" vocabulary would type first.
//!
//! There is no surviving `--template` flag anywhere in the CLI to alias with
//! `--draft` — the group's `render`, `scaffold`, and `transcribe` verbs, and
//! `transcribe`'s `--template <PATH>`, were retired before this change; the
//! live group is exactly `preview`, `pdf`, and `word`, none of which takes a
//! `--template` option. So this file covers only the group aliases the
//! current tree actually supports.

use std::fs;
use std::process::Command;

use assert_cmd::cargo::cargo_bin;
use tempfile::TempDir;

/// A minimal notation template that passes the full validation gate, shared
/// by the pdf/word render-path checks below.
const VALID: &str = "\
---
kind: letter
title: Test Demand
respondent_type: entity
confidential: true
output: letter
questionnaire:
  BEGIN:
    _: END
  END: {}
workflow:
  BEGIN:
    intake_submitted: lawyer_review
  lawyer_review:
    approved: END
    rejected: END
  END: {}
---

# Demand

Pay the sum of `{{amount}}` to **NEON LAW** without delay.
";

/// The three spellings that must dispatch identically.
const GROUP_SPELLINGS: [&str; 3] = ["notation", "drafts", "templates"];

fn navigator(args: &[&str]) -> std::process::Output {
    Command::new(cargo_bin("hudson"))
        .args(args)
        .output()
        .expect("run navigator")
}

fn write(dir: &TempDir, name: &str, body: &str) -> std::path::PathBuf {
    let path = dir.path().join(name);
    fs::write(&path, body).expect("write fixture");
    path
}

#[test]
fn application_aliases_stay_out_of_operator_help() {
    let output = navigator(&["--help"]);
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(!help
        .lines()
        .any(|line| line.trim_start().starts_with("notation ")));
}

#[test]
fn preview_help_is_identical_across_all_three_spellings() {
    let outputs: Vec<String> = GROUP_SPELLINGS
        .iter()
        .map(|group| {
            let output = navigator(&[group, "preview", "--help"]);
            assert!(output.status.success(), "`{group} preview --help` failed");
            String::from_utf8_lossy(&output.stdout).to_string()
        })
        .collect();

    assert_eq!(
        outputs[0], outputs[1],
        "`notation preview --help` and `drafts preview --help` must describe \
         the same arguments and behavior"
    );
    assert_eq!(
        outputs[0], outputs[2],
        "`notation preview --help` and `templates preview --help` must describe \
         the same arguments and behavior"
    );
}

#[test]
fn pdf_renders_the_same_document_through_every_group_spelling() {
    let mut renders = Vec::new();
    for group in GROUP_SPELLINGS {
        let work = TempDir::new().unwrap();
        let src = write(&work, "demand.md", VALID);
        let out = work.path().join("demand.pdf");
        let output = navigator(&[
            group,
            "pdf",
            src.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--preview",
        ]);
        assert!(
            output.status.success(),
            "`{group} pdf` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = fs::read(&out).expect("pdf written");
        assert_eq!(&bytes[..4], b"%PDF", "`{group} pdf` did not write a PDF");
        renders.push(bytes);
    }

    assert_eq!(
        renders[0], renders[1],
        "`notation pdf` and `drafts pdf` must render byte-identical output"
    );
    assert_eq!(
        renders[0], renders[2],
        "`notation pdf` and `templates pdf` must render byte-identical output"
    );
}

#[test]
fn word_renders_the_same_document_through_every_group_spelling() {
    let mut renders = Vec::new();
    for group in GROUP_SPELLINGS {
        let work = TempDir::new().unwrap();
        let src = write(&work, "demand.md", VALID);
        let out = work.path().join("demand.docx");
        let output = navigator(&[
            group,
            "word",
            src.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--preview",
        ]);
        assert!(
            output.status.success(),
            "`{group} word` failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = fs::read(&out).expect("docx written");
        assert_eq!(
            &bytes[..4],
            b"PK\x03\x04",
            "`{group} word` did not write an Open XML package"
        );
        renders.push(bytes);
    }

    assert_eq!(
        renders[0], renders[1],
        "`notation word` and `drafts word` must render byte-identical output"
    );
    assert_eq!(
        renders[0], renders[2],
        "`notation word` and `templates word` must render byte-identical output"
    );
}

#[test]
fn an_alias_still_refuses_a_verb_the_group_does_not_have() {
    // `render`, `scaffold`, and `transcribe` were retired from this group
    // before this change; an alias must not resurrect them.
    for group in GROUP_SPELLINGS {
        let output = navigator(&[group, "scaffold"]);
        assert!(
            !output.status.success(),
            "`{group} scaffold` must not resolve to anything"
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("unrecognized subcommand"),
            "`{group} scaffold` must fail as an unknown subcommand: {stderr}"
        );
    }
}

/// A PATH whose `open` and `xdg-open` record the URL they were handed and
/// exit with `status`, so no test opens a real browser.
fn recording_opener(dir: &TempDir, status: u8) -> std::ffi::OsString {
    use std::os::unix::fs::PermissionsExt as _;
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    for opener in ["open", "xdg-open"] {
        let path = bin.join(opener);
        fs::write(
            &path,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$1\" >> '{}'\nexit {status}\n",
                dir.path().join("opened").display()
            ),
        )
        .unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    std::env::join_paths([bin.as_path(), "/usr/bin".as_ref(), "/bin".as_ref()]).unwrap()
}

#[tokio::test]
async fn preview_pushes_the_draft_to_the_manifest_project_and_opens_its_page() {
    use wiremock::matchers::{body_partial_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let server = MockServer::start().await;
    let host = server.uri();
    let draft = "00000000-0000-0000-0000-0000000000e5";
    let opened_run = serde_json::json!("00000000-0000-0000-0000-0000000000f6");
    for (file, run, opener_status, said) in [
        ("demand.md", opened_run.clone(), 0, "opened in your browser"),
        (
            "demand.md",
            serde_json::Value::Null,
            1,
            "open that URL in a browser to see the draft",
        ),
        (
            "divorce_filing_checklist__new_york",
            opened_run,
            0,
            "(bundled in this binary)",
        ),
    ] {
        let code = file.trim_end_matches(".md");
        let slug = code.replace('_', "-");
        server.reset().await;
        Mock::given(method("POST"))
            .and(path("/app/projects/acme/notations/draft"))
            .and(header("authorization", "Bearer test-token"))
            .and(body_partial_json(
                serde_json::json!({"slug": slug, "code": code}),
            ))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                "id": draft,
                "path": format!("/app/projects/acme/notations/drafts/{slug}"),
                "notation_id": run,
            })))
            .expect(1)
            .mount(&server)
            .await;
        let work = TempDir::new().unwrap();
        write(
            &work,
            "navigator.yaml",
            "version: 26.9.17\nproject:\n  host: www.example.com\n  name: acme\n",
        );
        let credentials = write(
            &work,
            "credentials.json",
            &serde_json::json!({"hosts": {&host: {
                "token": "test-token", "person_email": "lawyer@example.com",
                "role": "lawyer", "expires_at": i64::MAX
            }}})
            .to_string(),
        );
        write(&work, "demand.md", VALID);
        let output = Command::new(cargo_bin("hudson"))
            .current_dir(work.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", credentials)
            .env("PATH", recording_opener(&work, opener_status))
            .args(["notation", "preview", file, "--host", &host])
            .output()
            .expect("run hudson");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{stderr}");
        let page = format!("{host}/app/projects/acme/notations/drafts/{slug}");
        assert!(stderr.contains(&format!("==> {page}")), "{stderr}");
        assert!(stderr.contains(said), "{stderr}");
        assert_eq!(
            fs::read_to_string(work.path().join("opened")).unwrap(),
            format!("{page}\n")
        );
        server.verify().await;
    }
}

#[test]
fn an_offline_lint_prints_each_blocking_violation_and_serves_nothing() {
    let work = TempDir::new().unwrap();
    let src = write(&work, "demand.md", &VALID.replace("kind: letter\n", ""));
    let output = navigator(&["notation", "preview", "--offline", src.to_str().unwrap()]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("blocking rule violation(s)"), "{stderr}");
    assert!(!output.stdout.is_empty(), "{stderr}");
}

#[tokio::test(flavor = "multi_thread")]
async fn preview_keeps_a_draft_only_scaffold_local() {
    let server = wiremock::MockServer::start().await;
    let host = server.uri();
    let work = TempDir::new().unwrap();
    write(
        &work,
        "navigator.yaml",
        &format!("project:\n  host: {host}\n  name: acme\n"),
    );
    let credentials = write(
        &work,
        "credentials.json",
        &serde_json::json!({"hosts": {&host: {
            "token": "test-token", "person_email": "lawyer@example.test",
            "role": "lawyer", "expires_at": i64::MAX
        }}})
        .to_string(),
    );
    fs::create_dir(work.path().join("draft-only")).unwrap();
    let relative = std::path::Path::new("draft-only/onboarding__letter.md");
    let scaffold = write(&work, relative.to_str().unwrap(), VALID);
    let alias = work.path().join("alias.md");
    std::os::unix::fs::symlink(&scaffold, &alias).unwrap();

    for source in [relative, scaffold.as_path(), alias.as_path()] {
        let output = Command::new(cargo_bin("hudson"))
            .current_dir(work.path())
            .env("NAVIGATOR_CREDENTIALS_FILE", &credentials)
            .args(["notation", "preview"])
            .arg(source)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "{stderr}");
        assert!(stderr.contains("draft-only/"), "{stderr}");
        assert!(stderr.contains("--offline"), "{stderr}");
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn draft_only_offline_lint_serves_the_template_page_until_interrupted() {
    use std::io::BufRead as _;

    let work = TempDir::new().unwrap();
    write(
        &work,
        "navigator.yaml",
        "project:\n  host: preview.example.test\n  name: acme\n",
    );
    fs::create_dir(work.path().join("draft-only")).unwrap();
    let src = write(&work, "draft-only/demand.md", VALID);
    let bundle = TempDir::new().unwrap();
    write(
        &bundle,
        "index.html",
        "<!DOCTYPE html><html><head></head><body><div id=\"main\"></div></body></html>",
    );
    for part in ["wasm", "assets"] {
        fs::create_dir(bundle.path().join(part)).unwrap();
    }
    let mut child = Command::new(cargo_bin("hudson"))
        .current_dir(work.path())
        .env("DIOXUS_PUBLIC_PATH", bundle.path())
        .args(["drafts", "preview", "--offline", src.to_str().unwrap()])
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("run hudson");
    let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    let mut printed = String::new();
    let url = loop {
        let mut line = String::new();
        assert_ne!(stderr.read_line(&mut line).unwrap(), 0, "{printed}");
        printed.push_str(&line);
        if let Some(url) = line.trim().strip_prefix("==> http://") {
            break format!("http://{url}");
        }
    };
    assert!(printed.contains("no blocking rule violations"), "{printed}");
    let served = format!("client bundle: {}", bundle.path().display());
    assert!(printed.contains(&served), "{printed}");
    assert!(url.ends_with("/notations/demand"), "{url}");
    let page = reqwest::get(&url).await.unwrap();
    assert!(page.status().is_success());
    assert!(page.text().await.unwrap().contains("Test Demand"));

    let interrupted = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(interrupted.success());
    assert!(
        child.wait().unwrap().success(),
        "Ctrl-C stops the lint cleanly"
    );
}
