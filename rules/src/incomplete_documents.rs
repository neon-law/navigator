//! A rule reads only what a document declares. When a part it needs is
//! missing or mistyped, it leaves that mistake to the rule that owns it.

use crate::{Rule, SourceFile};
use std::path::PathBuf;

fn file(path: &str, contents: &str) -> SourceFile {
    SourceFile {
        path: PathBuf::from(path),
        contents: contents.to_string(),
    }
}

fn messages(rule: &dyn Rule, file: &SourceFile) -> Vec<String> {
    rule.lint(file)
        .into_iter()
        .map(|violation| violation.message)
        .collect()
}

const CLIENT: &str =
    "questionnaire:\n  BEGIN:\n    _: person__client\n  person__client:\n    _: END\n  END: {}\n";

#[test]
fn a_part_another_rule_owns_is_not_reported_twice() {
    let choice = "questionnaire:\n  BEGIN:\n    _: custom_single_choice\n  custom_single_choice:\n    _: END\n  END: {}\n";
    let cases: [(&dyn Rule, String); 8] = [
        // The Clause reference is undeclared; the document is read as written.
        (
            &crate::F115PathResolution,
            format!("---\n{CLIENT}---\n{{{{> missing}}}} {{{{person__client.name}}}}\n"),
        ),
        (
            &crate::F122QuestionnaireStateIsRead,
            format!("---\n{CLIENT}---\n{{{{> missing}}}} {{{{person__client.name}}}}\n"),
        ),
        // A choice state with no role names no option list.
        (
            &crate::F115PathResolution,
            format!("---\n{choice}---\n{{{{#if custom_single_choice}}}}a{{{{/if}}}}\n"),
        ),
        // The Firm signs from its own configuration, not from an answer.
        (
            &crate::F115PathResolution,
            format!("---\nsigners: [firm]\n{CLIENT}---\n{{{{person__client.name}}}}\n"),
        ),
        // A mistyped signer list belongs to the signature rule.
        (
            &crate::F115PathResolution,
            format!("---\nsigners: 3\n{CLIENT}---\n{{{{person__client.name}}}}\n"),
        ),
        (
            &crate::F122QuestionnaireStateIsRead,
            format!("---\nsigners: 3\n{CLIENT}---\n{{{{person__client.name}}}}\n"),
        ),
        (
            &crate::F118QuestionnaireRoutes,
            format!("---\nchoices: 3\n{CLIENT}---\nBody.\n"),
        ),
        (
            &crate::F120BodyStateGrounding,
            format!("---\nchoices: 3\n{CLIENT}---\n{{{{person__client.name}}}}\n"),
        ),
    ];
    for (rule, contents) in cases {
        let found = messages(
            rule,
            &file("templates/notations/sample__letter.md", &contents),
        );
        assert_eq!(found, Vec::<String>::new(), "{}: {contents}", rule.code());
    }
}

#[test]
fn a_state_with_no_way_out_is_a_dead_end() {
    let contents =
        "---\nquestionnaire:\n  BEGIN:\n    _: person__client\n  person__client: {}\n  END: {}\n---\nBody.\n";
    let found = messages(
        &crate::F118QuestionnaireRoutes,
        &file("sample__letter.md", contents),
    );
    assert!(
        found
            .iter()
            .any(|message| message.contains("person__client")),
        "{found:?}"
    );
}

#[test]
fn a_github_notation_reports_its_unreadable_and_inline_parts() {
    let path = "templates/github/create_issue.md";
    let unreadable = "---\nkind: github\nquestionnaire: 3\n---\nBody.\n";
    assert_eq!(
        messages(&crate::F119GithubNotation, &file(path, unreadable)),
        Vec::<String>::new()
    );
    // Options written on one line have no `change_surface:` line of their own.
    let inline = "---\nkind: github\nquestionnaire:\n  BEGIN:\n    _: custom_single_choice__change_surface\n  custom_single_choice__change_surface:\n    _: END\n  END: {}\nchoices: {change_surface: {boat: Boat}}\n---\nBody.\n";
    let found = crate::F119GithubNotation.lint(&file(path, inline));
    let choices = found
        .iter()
        .find(|violation| violation.message.contains("boat"))
        .expect("the invented option is reported");
    assert_eq!(choices.line, 1);
}

#[test]
fn an_agreement_outline_checks_section_numbers_and_ignores_deeper_headings() {
    for (first, third, second) in [("1.", "3.", "2."), ("I.", "III.", "II.")] {
        let contents = format!(
            "---\nkind: agreement\n---\n\n## {first} Terms\n\nText.\n\n#### Aside\n\nText.\n\n## {third} Notices\n\nText.\n"
        );
        let found = messages(
            &crate::F123HarvardOutlineRequired,
            &file("templates/notations/sample__agreement.md", &contents),
        );
        assert!(
            found
                .iter()
                .any(|message| message.contains(&format!("expected `## {second} Notices`"))),
            "{found:?}"
        );
        assert!(!found.iter().any(|message| message.contains("Aside")));
    }
}

#[test]
fn a_page_entry_that_is_not_a_map_declares_no_page() {
    assert!(crate::pages::declared_pages("pages: [3, sample]\n").is_empty());
}

#[test]
fn a_transcript_kind_is_read_as_a_template() {
    let document = file("sample.md", "---\nkind: transcript\n---\nBody.\n");
    assert_eq!(
        crate::engine::classify_source(&document),
        crate::engine::DocumentKind::NotationTemplate
    );
}

#[test]
fn a_document_with_no_directory_resolves_links_from_the_current_one() {
    let document = file(
        "",
        "See [the crate](Cargo.toml) and [nothing](absent.md).\n",
    );
    let found = messages(&crate::M057RelativeLinkResolves, &document);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].contains("absent.md"));
}

#[test]
fn a_document_with_no_frontmatter_declares_nothing() {
    let prose = file("sample.md", "# Prose only\n");
    for rule in [
        &crate::F120BodyStateGrounding as &dyn Rule,
        &crate::F134AgreementLetterOutput,
    ] {
        assert!(rule.lint(&prose).is_empty(), "{}", rule.code());
    }
    assert!(!crate::declares_signing_state(&prose.contents));
    assert_eq!(crate::describe_question_type("unregistered"), None);
}

#[test]
fn a_question_whose_wording_is_mistyped_is_named() {
    let state = "questionnaire:\n  BEGIN:\n    _: person__client\n  person__client:\n    prompt: WORDING\n    _: END\n  END: {}\n";
    for (contents, expected) in [
        (
            format!("---\n{}---\nBody.\n", state.replace("WORDING", "3")),
            "`person__client` prompt must be a string",
        ),
        (
            format!(
                "---\nprompts: 3\n{}---\nBody.\n",
                state.replace("WORDING", "Who?")
            ),
            "`prompts:` must be a map",
        ),
    ] {
        let found = messages(
            &crate::F118QuestionnaireRoutes,
            &file("sample.md", &contents),
        );
        assert!(
            found.iter().any(|message| message.contains(expected)),
            "{expected}: {found:?}"
        );
    }
}

#[test]
fn a_page_with_a_document_kind_has_no_sections_to_check() {
    let manifest = file(
        "navigator.yaml",
        "pages:\n  - slug: sample\n    kind: letter\n    lenses:\n      lawyer: [invented]\n",
    );
    for rule in [
        &crate::d003::D003RequiredSection as &dyn Rule,
        &crate::d005::D005LensSection,
    ] {
        assert!(rule.lint(&manifest).is_empty(), "{}", rule.code());
    }
}
