//! The lean `navigator` carries Projects, their Jujutsu repositories, the
//! offline `validate` gate, notation envelope verbs, the glossary, Calendar reads,
//! Relationship Log observations, a site session, and the `seeds/` import a Project's CI runs.
//! Matter-work `site` verbs handle documents, Authority filing, mail filing, and notations. Deployment
//! and Firm configuration live in `hudson`; Ephemeris in `scorpio`.

use assert_cmd::Command;

fn command_names(help: &str) -> Vec<String> {
    help.lines()
        .skip_while(|line| line.trim() != "Commands:")
        .skip(1)
        .take_while(|line| line.trim() != "Options:")
        .filter_map(|line| line.strip_prefix("  "))
        .filter(|row| !row.starts_with(char::is_whitespace))
        .filter_map(|row| row.split_whitespace().next())
        .map(str::to_string)
        .collect()
}

fn help(args: &[&str]) -> String {
    let output = Command::cargo_bin("navigator")
        .unwrap()
        .args(args)
        .output()
        .expect("run navigator help");
    assert!(output.status.success());
    String::from_utf8(output.stdout).expect("help output is utf-8")
}

#[test]
fn the_repository_archive_has_a_read_only_preview_and_close_has_an_opt_out() {
    assert_eq!(
        command_names(&help(&["project", "repository", "--help"])),
        [
            "archive",
            "migrate-documents",
            "migrate-folders",
            "push",
            "reconcile",
            "reconcile-local",
            "repair-mirror",
            "sync-skills",
            "help"
        ]
        .map(String::from)
    );
    let close = help(&["project", "close", "--help"]);
    assert!(close.contains("--dry-run") && close.contains("--no-archive"));
    assert!(help(&["project", "repository", "archive", "--help"]).contains("--dry-run"));
    assert!(help(&["project", "repository", "reconcile-local", "--help"]).contains("--apply"));
}

#[test]
fn the_lean_navigator_names_only_its_own_verbs() {
    assert_eq!(
        command_names(&help(&["--help"])),
        [
            "billing",
            "calendar",
            "conflict",
            "counsel",
            "downloads",
            "firm",
            "forgejo",
            "form",
            "format",
            "glossary",
            "inbox",
            "jj",
            "journal",
            "mail",
            "notation",
            "project",
            "relationship",
            "release",
            "site",
            "skill",
            "sync",
            "validate",
            "help"
        ]
        .map(String::from)
    );
    assert_eq!(
        command_names(&help(&["site", "--help"])),
        [
            "asset",
            "authorities",
            "blog",
            "brand",
            "document",
            "docusign",
            "firm",
            "import",
            "login",
            "logout",
            "mail",
            "notation",
            "person",
            "whoami",
            "help"
        ]
        .map(String::from)
    );
    assert_eq!(
        command_names(&help(&["relationship", "--help"])),
        ["add", "help"].map(String::from)
    );
    assert!(help(&["notation", "--help"]).contains("navigator site notation create"));
    assert_eq!(
        command_names(&help(&["notation", "envelope", "--help"])),
        ["placements", "prepare", "send", "status", "void", "help"].map(String::from)
    );
}

#[test]
fn notation_catalog_lists_and_inspects_a_bundled_draft() {
    use predicates::prelude::*;

    let help = help(&["site", "notation", "create", "--help"]);
    assert!(help.contains("navigator site notation catalog"));
    Command::cargo_bin("navigator")
        .unwrap()
        .args(["site", "notation", "catalog"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "mutual_nda  Mutual Non-Disclosure Agreement  agreement",
        ));
    Command::cargo_bin("navigator")
        .unwrap()
        .args(["site", "notation", "inspect", "mutual_nda"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "people__signatories  people (list of rows with name, email",
        ))
        .stdout(predicate::str::contains("Signer roles:"));
    Command::cargo_bin("navigator")
        .unwrap()
        .args(["site", "notation", "inspect", "does_not_exist"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unknown bundled Draft"));
}

#[test]
fn sync_help_documents_the_checkout_directory_override() {
    assert!(help(&["sync", "--help"]).contains("--dir"));
}

#[test]
fn an_operator_verb_is_not_in_the_lean_navigator() {
    Command::cargo_bin("navigator")
        .unwrap()
        .args(["ops", "--help"])
        .assert()
        .failure();
}

#[test]
fn mail_parse_help_states_the_document_lane_limits() {
    // LAW-470: the long help says where the bytes go and where the caps sit,
    // so an oversized refusal is legible before it happens.
    let long = help(&["mail", "parse", "--help"]);
    assert!(long.contains("25 MiB per document kind"), "{long}");
    assert!(long.contains("1 GiB"), "{long}");
    assert!(long.contains("object storage"), "{long}");
}

#[test]
fn notation_frame_shows_the_washington_calibration_and_warns_about_overrides() {
    let work = tempfile::tempdir().unwrap();
    let source = work.path().join("notice.md");
    let frontmatter = "---\nkind: pleading\njurisdiction: WA\n";
    std::fs::write(&source, format!("{frontmatter}---\n")).unwrap();
    let frame = || {
        Command::cargo_bin("navigator")
            .unwrap()
            .args(["notation", "frame"])
            .arg(&source)
            .output()
            .unwrap()
    };
    let inferred = frame();
    assert!(inferred.status.success());
    assert_eq!(
        String::from_utf8_lossy(&inferred.stdout).trim(),
        "washington_limited"
    );
    assert!(inferred.stderr.is_empty());
    std::fs::write(
        &source,
        format!("{frontmatter}pleading_frame: numbered_rail_trial\n---\n"),
    )
    .unwrap();
    let declared = frame();
    assert!(declared.status.success());
    assert_eq!(
        String::from_utf8_lossy(&declared.stdout).trim(),
        "numbered_rail_trial"
    );
    assert!(String::from_utf8_lossy(&declared.stderr).contains("lacks the Washington GR 14"));
}

#[test]
fn calendar_workflow_help_lists_review_and_provisioning_controls() {
    let disposition = help(&["project", "deadline", "task-disposition", "apply", "--help"]);
    assert!(disposition.contains("--reviewed-updated-at"));
    assert!(disposition.contains("--existing-task"));
    assert!(help(&["project", "calendar", "ensure", "--help"]).contains("--dry-run"));
    assert!(help(&["project", "calendar", "reconcile-invitation", "--help"]).contains(".ics"));
    assert!(help(&["site", "firm", "hearing-policy", "--help"]).contains("--daily-cap"));
}
