//! `navigator notation pdf` fills a schedule loop from `--answers-file` and
//! refuses a final render whose loop has no rows.

use std::path::Path;
use std::process::Command;

const DRAFT: &str = "\
---
kind: will
title: Draft Will
respondent_type: person
confidential: true
questionnaire:
  BEGIN:
    _: schedule__items
  schedule__items:
    _: END
    prompt: Each item.
    columns:
      - name: label
        label: Label
        type: text
  END: {}
workflow:
  BEGIN:
    intake_submitted: lawyer_review
  lawyer_review:
    approved: END
    rejected: END
  END: {}
---

# Draft Will

## I. Items

The party designates the following items:

{{#for row in schedule__items}}

- {{row.label}}.

{{/for}}

End of list.
";

const ANSWERS: &str = "\
schedule__items:
  - {label: \"Alpha\"}
  - {label: \"Beta\"}
";

fn navigator() -> Command {
    Command::new(assert_cmd::cargo::cargo_bin!("navigator"))
}

fn write_draft(dir: &Path) {
    std::fs::write(dir.join("draft.md"), DRAFT).unwrap();
}

fn pdf_text(path: &Path) -> String {
    pdf_extract::extract_text_from_mem(&std::fs::read(path).unwrap()).unwrap()
}

#[test]
fn a_final_render_refuses_an_empty_schedule_loop_and_writes_no_pdf() {
    let dir = tempfile::tempdir().unwrap();
    write_draft(dir.path());
    let out = dir.path().join("empty.pdf");
    let output = navigator()
        .current_dir(dir.path())
        .args(["notation", "pdf", "draft.md", "--out"])
        .arg(&out)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "final render succeeded: {stderr}");
    assert!(
        stderr.contains("schedule__items"),
        "refusal did not name the schedule state: {stderr}"
    );
    assert!(!out.exists(), "final render wrote {}", out.display());
}

#[test]
fn preview_renders_and_keeps_the_empty_schedule_loop() {
    let dir = tempfile::tempdir().unwrap();
    write_draft(dir.path());
    let out = dir.path().join("preview.pdf");
    let output = navigator()
        .current_dir(dir.path())
        .args(["notation", "pdf", "draft.md", "--preview", "--out"])
        .arg(&out)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "preview failed: {stderr}");
    assert!(out.exists(), "preview wrote no PDF");
    let text = pdf_text(&out);
    assert!(
        text.contains("schedule__items") || text.contains("#for"),
        "preview did not keep the empty loop: {text}"
    );
}

#[test]
fn answers_file_fills_schedule_rows_into_the_pdf() {
    let dir = tempfile::tempdir().unwrap();
    write_draft(dir.path());
    std::fs::write(dir.path().join("answers.yaml"), ANSWERS).unwrap();
    let out = dir.path().join("filled.pdf");
    let output = navigator()
        .current_dir(dir.path())
        .args([
            "notation",
            "pdf",
            "draft.md",
            "--answers-file",
            "answers.yaml",
            "--out",
        ])
        .arg(&out)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "answered render failed: {stderr}");
    let text = pdf_text(&out);
    assert!(text.contains("Alpha"), "PDF missed Alpha: {text}");
    assert!(text.contains("Beta"), "PDF missed Beta: {text}");
}

/// A pleading frame no court uses and an output that is a folder each refuse
/// the render by name.
#[test]
fn an_unknown_pleading_frame_and_an_occupied_output_refuse_the_render() {
    let dir = tempfile::tempdir().unwrap();
    write_draft(dir.path());
    let framed = DRAFT.replace(
        "kind: will\n",
        "kind: filing\noutput: pleading\npleading_frame: absent\n",
    );
    std::fs::write(dir.path().join("framed.md"), framed).unwrap();
    std::fs::create_dir(dir.path().join("occupied.pdf")).unwrap();
    for (file, out, reason) in [
        ("framed.md", "framed.pdf", "pleading_frame"),
        ("draft.md", "occupied.pdf", "occupied.pdf"),
    ] {
        let output = navigator()
            .current_dir(dir.path())
            .args(["notation", "pdf", file, "--preview", "--out", out])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{file}: {stderr}");
        assert!(stderr.contains(reason), "{file}: {stderr}");
    }
}
