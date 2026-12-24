//! `navigator project packet check <folder>`: the e-filing preflight over
//! every paper the packet files, under its court profile.
//!
//! A finding is either **open** (the paper is not ready, and the check
//! fails) or **expected** (a blank the next step fills: the case number
//! before the Clerk assigns it, or a hearing date, while the paper waits in
//! `Pre-Filing/` for `packet promote`). The same check gates `promote`, so
//! nothing reaches `File-Ready/` with an open finding.

use std::io::Read as _;
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use regex::Regex;
use serde::Serialize;

use super::inspect::{inspect, Inspection};
use super::profile::{Profile, Signature};
use super::{filed_papers, scan, Manifest, Paper, Stage};

/// The most bytes read from one paper.
const MAX_READ_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Open,
    Expected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub message: String,
}

impl Finding {
    fn open(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Open,
            message: message.into(),
        }
    }

    fn expected(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Expected,
            message: message.into(),
        }
    }
}

/// One paper's preflight.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub file: String,
    pub stage: &'static str,
    pub title: String,
    pub pages: usize,
    /// Whether the paper carries its signature; `None` for an order, which
    /// a judicial officer signs, and for a paper that could not be read.
    pub signed: Option<bool>,
    pub findings: Vec<Finding>,
}

impl Report {
    #[must_use]
    pub fn open(&self) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.severity == Severity::Open)
            .count()
    }
}

/// Preflight every paper `folder` files.
pub fn check_folder(folder: &Path) -> Result<(Profile, Vec<Report>)> {
    let manifest = Manifest::read(folder)?;
    let profile = Profile::named(manifest.court.as_deref())?;
    let papers = scan(folder)?;
    let reports = filed_papers(&papers)
        .into_iter()
        .map(|paper| check_paper(paper, &manifest, &profile))
        .collect();
    Ok((profile, reports))
}

/// Preflight one PDF paper.
#[must_use]
pub fn check_paper(paper: &Paper, manifest: &Manifest, profile: &Profile) -> Report {
    let mut report = Report {
        file: paper.file_name(),
        stage: paper.stage.folder(),
        title: paper.title.clone(),
        pages: 0,
        signed: None,
        findings: Vec::new(),
    };
    let inspection = match read(&paper.path).and_then(|bytes| inspect(&bytes)) {
        Ok(inspection) => inspection,
        Err(error) => {
            report.findings.push(Finding::open(format!("{error:#}")));
            return report;
        }
    };
    report.pages = inspection.pages.len();
    report.findings = findings(paper, &inspection, manifest, profile, &mut report.signed);
    report
}

fn read(path: &Path) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(MAX_READ_BYTES)
        .read_to_end(&mut bytes)?;
    pdf::validate_pdf(&bytes)?;
    Ok(bytes)
}

#[allow(clippy::too_many_lines)] // one checklist, in the order a Clerk reads it
fn findings(
    paper: &Paper,
    inspection: &Inspection,
    manifest: &Manifest,
    profile: &Profile,
    signed: &mut Option<bool>,
) -> Vec<Finding> {
    let mut found = Vec::new();
    let text = inspection.text();
    if text.trim().is_empty() {
        found.push(Finding::open(
            "the PDF has no text layer, so nothing on it can be checked; render it from its Word source",
        ));
        return found;
    }
    let is_order = paper.is_order();
    // A blank the next step fills is expected while the paper waits in
    // Pre-Filing/; in File-Ready/ it is open.
    let blank = |what: String| {
        if paper.stage == Stage::PreFiling {
            Finding::expected(format!(
                "{what}: expected until `navigator project packet promote` fills it"
            ))
        } else {
            Finding::open(format!("{what}: a File-Ready paper carries no blank"))
        }
    };

    let first = inspection.pages.first();
    let caption: Vec<&str> = first
        .map(|page| page.top(0.6).map(|line| line.text.as_str()).collect())
        .unwrap_or_default();
    let case = Regex::new(r"(?i)(?:\bcase\s+(?:no\.?|number)|^\s*no\.)\s*:?\s*(?P<value>.*)$")
        .expect("valid pattern");
    for line in &caption {
        let Some(value) = case
            .captures(line)
            .and_then(|captures| captures.name("value"))
        else {
            continue;
        };
        let value = value.as_str().trim();
        if is_blank(value) {
            found.push(blank(if manifest.case_number().is_some() {
                "the case number is blank in the caption".to_string()
            } else {
                "the case number is blank, and none is assigned yet".to_string()
            }));
        } else if let Some(assigned) = manifest.case_number() {
            if !value.contains(assigned) {
                found.push(Finding::open(format!(
                    "the caption names case `{value}`; the packet's case number is `{assigned}`"
                )));
            }
        }
        break;
    }
    let mut keys: Vec<&str> = manifest.dates.keys().map(String::as_str).collect();
    for key in ["hearing", "presentation"] {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    let dates: Vec<(&str, Regex)> = keys
        .into_iter()
        .map(|key| {
            let pattern = Regex::new(&format!(
                r"(?i)(?:\bdate\s+of\s+{0}|\b{0}\s+date)\s*:?\s*(?P<value>.*)$",
                regex::escape(key)
            ))
            .expect("valid pattern");
            (key, pattern)
        })
        .collect();
    // A case-number or date line is the packet's own blank, read below; the
    // generic placeholder rule reads every other line.
    let lines: Vec<&str> = text.lines().collect();
    for placeholder in rules::court_paper::placeholders(&text, is_order) {
        let line = lines.get(placeholder.line - 1).copied().unwrap_or_default();
        if placeholder.what.contains("/s/ DRAFT")
            || case.is_match(line)
            || dates.iter().any(|(_, pattern)| pattern.is_match(line))
        {
            continue;
        }
        found.push(Finding::open(format!(
            "text line {}: {}",
            placeholder.line, placeholder.what
        )));
    }
    for (key, pattern) in &dates {
        let blank_line = inspection
            .pages
            .iter()
            .flat_map(|page| &page.lines)
            .any(|line| {
                pattern
                    .captures(&line.text)
                    .and_then(|captures| captures.name("value"))
                    .is_some_and(|value| is_blank(value.as_str().trim()))
            });
        if blank_line {
            found.push(blank(format!("the {key} date is blank")));
        }
    }

    if !is_order {
        let signature = Regex::new(r"(?im)^\s*/?s/\s*(?P<name>\S.*)$").expect("valid pattern");
        let has_signature = signature
            .captures_iter(&text)
            .any(|captures| !captures["name"].trim().eq_ignore_ascii_case("draft"));
        *signed = Some(has_signature);
        if !has_signature {
            found.push(Finding::open(
                "unsigned: no `s/ Name` signature (an `/s/ DRAFT` line is not one)",
            ));
        } else if profile.signature == Signature::Gr30
            && !text.to_ascii_uppercase().contains("WSBA")
        {
            found.push(Finding::open("the GR 30 signature block names no WSBA No."));
        }
        if has_signature {
            found.extend(declaration_signature_findings(&text));
        }
    }

    if profile.page_count_corner {
        if let Some(page) = first {
            let total = inspection.pages.len().to_string();
            let token = Regex::new(&format!(r"\b{total}\b")).expect("valid pattern");
            let in_corner = page
                .top(0.15)
                .filter(|line| line.x < page.width / 3.0)
                .any(|line| token.is_match(&line.text));
            if !in_corner {
                found.push(Finding::open(format!(
                    "the total page count ({total}) is not in the upper-left corner of page 1"
                )));
            }
        }
    }
    if profile.black_and_white && !inspection.colour_pages.is_empty() {
        found.push(Finding::open(format!(
            "colour on page(s) {}; the Clerk rejects a colour filing",
            list(inspection.colour_pages.iter())
        )));
    }
    if let Some(minimum) = profile.min_dpi {
        for image in inspection.images.iter().filter(|image| image.dpi < minimum) {
            found.push(Finding::open(format!(
                "an image on page {} is {} DPI; the court wants at least {minimum}",
                image.page, image.dpi
            )));
        }
    }
    if profile.one_document_per_file {
        let second_caption = inspection
            .pages
            .iter()
            .enumerate()
            .skip(1)
            .find(|(_, page)| {
                let top: Vec<String> = page
                    .top(0.35)
                    .map(|line| line.text.to_ascii_uppercase())
                    .collect();
                top.iter().any(|line| line.contains("COURT"))
                    && top.iter().any(|line| case.is_match(line))
            });
        if let Some((index, _)) = second_caption {
            found.push(Finding::open(format!(
                "page {} opens another caption; file one paper per file",
                index + 1
            )));
        }
    }
    if profile.proposed_order_labels && is_order {
        if !caption
            .iter()
            .any(|line| line.to_ascii_uppercase().contains("PROPOSED"))
        {
            found.push(Finding::open(
                "a filed order says PROPOSED in its caption; this caption does not",
            ));
        }
        let unlabelled: Vec<usize> = inspection
            .pages
            .iter()
            .enumerate()
            .filter(|(_, page)| {
                !page
                    .bottom(0.12)
                    .any(|line| line.text.to_ascii_uppercase().contains("PROPOSED"))
            })
            .map(|(index, _)| index + 1)
            .collect();
        if !unlabelled.is_empty() {
            found.push(Finding::open(format!(
                "a filed order says PROPOSED in its footer; page(s) {} do not",
                list(unlabelled.iter())
            )));
        }
    }
    found
}

/// A Washington declaration's signature block, checked against GR 30(d)(2)(A)
/// and GR 13(a): contact information with the signature, and the penalty-of-
/// perjury statement's date and place of signing. A declaration PDF that
/// declares under penalty of perjury but carries a bare signature reports
/// what its block lacks before an envelope is prepared. The `s/ Name` line
/// that made the paper signed is its printed name.
fn declaration_signature_findings(text: &str) -> Vec<Finding> {
    if !text.to_ascii_lowercase().contains("penalty of perjury") {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let contact = Regex::new(
        r"(?i)(\S+@\S+\.\S+|\(?\d{3}\)?[ .-]\d{3}[ .-]\d{4}|\b\d+\s+\S+\s+(street|st|avenue|ave|road|rd|lane|ln|drive|dr|boulevard|blvd|way|box)\b)",
    )
    .expect("valid pattern");
    if !contact.is_match(text) {
        findings.push(Finding::open(
            "the declaration's signature block carries no contact line (GR 30(d)(2)(A))",
        ));
    }
    let date = Regex::new(r"(?im)^(\s*(date|dated)\s*:\s*\S|\s*(executed|signed)\s+on\s+\S)")
        .expect("valid pattern");
    if !date.is_match(text) {
        findings.push(Finding::open(
            "the declaration's signature block carries no date of signing (GR 13)",
        ));
    }
    let place = Regex::new(
        r"(?im)^(\s*(place|city|location)\s+of\s+(signing|execution)\s*:?\s*\S|\s*place\s*:\s*\S)|(?i)\b(executed|signed)\s+on\s+[^\n]*\bat\s+\S",
    )
    .expect("valid pattern");
    if !place.is_match(text) {
        findings.push(Finding::open(
            "the declaration's signature block carries no place of signing (GR 13)",
        ));
    }
    findings
}

/// Whether a caption value is still a blank: empty, underscores, or a
/// bracketed placeholder.
fn is_blank(value: &str) -> bool {
    value.is_empty()
        || value.chars().all(|c| c == '_' || c.is_whitespace())
        || (value.starts_with('[') && value.ends_with(']'))
}

fn list<T: std::fmt::Display>(items: impl Iterator<Item = T>) -> String {
    items
        .map(|item| item.to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// `navigator project packet check <folder> [--json]`.
#[must_use]
pub fn run(folder: &Path, json: bool) -> ExitCode {
    super::finish(
        "check",
        (|| {
            let folder = super::resolve_folder(folder)?;
            let (profile, reports) = check_folder(&folder)?;
            let open: usize = reports.iter().map(Report::open).sum();
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "court": profile.key,
                        "papers": reports,
                        "open": open,
                    }))?
                );
            } else {
                println!("court profile: {} ({})", profile.name, profile.key);
                if reports.is_empty() {
                    println!("no papers in Pre-Filing/ or File-Ready/");
                }
                for report in &reports {
                    let verdict = if report.open() == 0 { "pass" } else { "open" };
                    println!(
                        "{verdict}  {}/{} · {} page(s)",
                        report.stage, report.file, report.pages
                    );
                    for finding in &report.findings {
                        let mark = match finding.severity {
                            Severity::Open => "open",
                            Severity::Expected => "expected",
                        };
                        println!("      {mark}: {}", finding.message);
                    }
                }
                println!("{} paper(s), {open} open finding(s)", reports.len());
            }
            Ok(if open == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        })(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::{packet, paper_lines, paper_pdf, Pdf};
    use super::*;

    /// Every page of a proposed order carries the label in its footer.
    #[test]
    fn a_proposed_order_is_labelled_on_every_page() {
        let manifest = Manifest {
            court: Some("wa-clark-superior".into()),
            ..Manifest::default()
        };
        let profile = Profile::named(manifest.court.as_deref()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026.12.09_order-on-motion.pdf");
        Pdf::new()
            .page(&[(72.0, 200.0, "ORDER"), (72.0, 760.0, "PROPOSED ORDER")])
            .page(&[(72.0, 300.0, "IT IS ORDERED."), (72.0, 760.0, "ORDER")])
            .write(&path);
        let paper = Paper {
            path,
            stage: Stage::PreFiling,
            title: "order-on-motion".into(),
        };
        let report = check_paper(&paper, &manifest, &profile);
        assert!(
            report.findings.iter().any(|finding| finding
                .message
                .contains("PROPOSED in its footer; page(s) 2 do not")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn the_acceptance_packet_passes_file_ready_and_reports_pre_filing() {
        let dir = packet();
        let (_, reports) = check_folder(dir.path()).unwrap();
        assert_eq!(reports.len(), 5);
        let by_file = |file: &str| reports.iter().find(|report| report.file == file).unwrap();
        for file in [
            "2026.12.01_notice-of-appearance.pdf",
            "2026.12.01_declaration-of-counsel.pdf",
        ] {
            assert_eq!(by_file(file).open(), 0, "{:?}", by_file(file).findings);
        }
        let unsigned = by_file("2026.12.09_declaration-of-petitioner.pdf");
        assert_eq!(unsigned.signed, Some(false));
        assert!(unsigned
            .findings
            .iter()
            .any(|finding| finding.severity == Severity::Open
                && finding.message.contains("unsigned")));
        let motion = by_file("2026.12.09_motion-to-modify.pdf");
        assert_eq!(motion.open(), 0, "{:?}", motion.findings);
        assert!(motion.findings.iter().any(|finding| {
            finding.severity == Severity::Expected && finding.message.contains("case number")
        }));
    }

    #[test]
    fn the_clark_profile_reads_the_corner_colour_resolution_and_proposed_labels() {
        let manifest = Manifest {
            court: Some("wa-clark-superior".into()),
            ..Manifest::default()
        };
        let profile = Profile::named(manifest.court.as_deref()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026.12.09_order-on-motion.pdf");
        Pdf::new()
            .page(&[
                (400.0, 60.0, "SUPERIOR COURT OF WASHINGTON"),
                (72.0, 200.0, "ORDER ON MOTION"),
            ])
            .page(&[(72.0, 300.0, "IT IS ORDERED.")])
            .colour()
            .image(150)
            .write(&path);
        let report = check_paper(
            &Paper {
                path,
                stage: Stage::FileReady,
                title: "order-on-motion".into(),
            },
            &manifest,
            &profile,
        );
        let messages: Vec<&str> = report
            .findings
            .iter()
            .map(|finding| finding.message.as_str())
            .collect();
        for expected in [
            "upper-left corner",
            "colour on page(s) 1",
            "150 DPI",
            "PROPOSED in its caption",
            "PROPOSED in its footer",
        ] {
            assert!(
                messages.iter().any(|message| message.contains(expected)),
                "{expected}: {messages:?}"
            );
        }
        assert_eq!(report.signed, None, "an order is signed by the court");
    }

    #[test]
    fn a_second_caption_is_a_second_paper() {
        let profile = Profile::named(Some("wa-clark-superior")).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("2026.12.09_motion.pdf");
        let caption: &[(f64, f64, &str)] = &[
            (72.0, 40.0, "2"),
            (72.0, 80.0, "SUPERIOR COURT OF WASHINGTON"),
            (72.0, 120.0, "Case No. 00-0-00000-00"),
            (72.0, 600.0, "s/ Pat Sample, WSBA No. 00000"),
        ];
        Pdf::new().page(caption).page(caption).write(&path);
        let report = check_paper(
            &Paper {
                path,
                stage: Stage::FileReady,
                title: "motion".into(),
            },
            &Manifest::default(),
            &profile,
        );
        assert!(
            report
                .findings
                .iter()
                .any(|finding| finding.message.contains("page 2 opens another caption")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn a_declaration_with_a_bare_signature_reports_what_its_block_lacks() {
        let dir = tempfile::tempdir().unwrap();
        let mut lines = paper_lines("Declaration of Client", "00-0-00000-00", true);
        lines.insert(
            3,
            "I declare under penalty of perjury under the laws of the State of Washington that the foregoing is true"
                .into(),
        );
        let path = dir.path().join("2026.12.09_declaration-of-client.pdf");
        paper_pdf(&lines).write(&path);
        let report = check_paper(
            &Paper {
                path,
                stage: Stage::FileReady,
                title: "declaration-of-client".into(),
            },
            &Manifest::default(),
            &Profile::named(None).unwrap(),
        );
        let messages: Vec<String> = report.findings.iter().map(|f| f.message.clone()).collect();
        for expected in ["no contact line", "no date", "no place"] {
            assert!(
                messages.iter().any(|message| message.contains(expected)),
                "{expected}: {messages:?}"
            );
        }
    }

    #[test]
    fn a_declaration_with_a_complete_signature_block_passes_the_preflight() {
        let dir = tempfile::tempdir().unwrap();
        let lines: Vec<String> = [
            "SUPERIOR COURT OF THE STATE",
            "Case No. 00-0-00000-00",
            "DECLARATION OF CLIENT",
            "I declare under penalty of perjury under the laws of the State of Washington that the foregoing is true",
            "s/ Pat Sample",
            "Pat Sample",
            "300 Sample Road, Sampleton",
            "pat@example.test",
            "(360) 555-0100",
            "Date: December 9, 2026",
            "Place of signing: Vancouver, Washington",
        ]
        .iter()
        .map(std::string::ToString::to_string)
        .collect();
        let path = dir.path().join("2026.12.09_declaration-of-client.pdf");
        paper_pdf(&lines).write(&path);
        let report = check_paper(
            &Paper {
                path,
                stage: Stage::FileReady,
                title: "declaration-of-client".into(),
            },
            &Manifest::default(),
            &Profile::named(None).unwrap(),
        );
        assert_eq!(report.open(), 0, "{:?}", report.findings);
    }

    #[test]
    fn the_command_reports_each_paper_and_an_unreadable_one_in_either_format() {
        let dir = packet();
        // The unsigned Pre-Filing declaration keeps the packet open.
        assert_eq!(run(dir.path(), false), ExitCode::FAILURE);
        assert_eq!(run(dir.path(), true), ExitCode::FAILURE);
        std::fs::write(
            dir.path().join("File-Ready/2026.12.02_broken.pdf"),
            b"not a pdf",
        )
        .unwrap();
        let (_, reports) = check_folder(dir.path()).unwrap();
        let broken = reports
            .iter()
            .find(|report| report.file == "2026.12.02_broken.pdf")
            .unwrap();
        assert_eq!(
            (broken.pages, broken.open()),
            (0, 1),
            "{:?}",
            broken.findings
        );

        let empty = tempfile::tempdir().unwrap();
        std::fs::copy(
            dir.path().join(super::super::MANIFEST),
            empty.path().join(super::super::MANIFEST),
        )
        .unwrap();
        assert_eq!(run(empty.path(), false), ExitCode::SUCCESS);
        assert_ne!(run(&empty.path().join("absent"), false), ExitCode::SUCCESS);
    }

    fn file_ready(dir: &Path, name: &str, lines: &[String], manifest: &Manifest) -> Vec<String> {
        let path = dir.join(name);
        paper_pdf(lines).write(&path);
        let profile = Profile::named(None).unwrap();
        let paper = Paper {
            path,
            stage: Stage::FileReady,
            title: name.into(),
        };
        check_paper(&paper, manifest, &profile)
            .findings
            .into_iter()
            .filter(|finding| finding.severity == Severity::Open)
            .map(|finding| finding.message)
            .collect()
    }

    #[test]
    fn a_file_ready_paper_carries_no_blank_and_names_the_assigned_case() {
        let dir = tempfile::tempdir().unwrap();
        let assigned = Manifest {
            case_number: Some("00-0-00000-01".into()),
            ..Manifest::default()
        };
        let mut lines = paper_lines("Motion", "00-0-00000-02", true);
        lines.push("Hearing date: ______".into());
        lines.push("The [INSERT FACTS] go here.".into());
        let open = file_ready(dir.path(), "2026.12.09_motion.pdf", &lines, &assigned);
        for expected in [
            "the caption names case `00-0-00000-02`",
            "the hearing date is blank: a File-Ready paper carries no blank",
            "the bracketed drafting note `[INSERT FACTS]`",
        ] {
            assert!(
                open.iter().any(|message| message.contains(expected)),
                "{expected}: {open:?}"
            );
        }

        let blank_case = paper_lines("Motion", "______", true);
        let open = file_ready(dir.path(), "2026.12.09_blank.pdf", &blank_case, &assigned);
        assert!(
            open.iter()
                .any(|message| message.contains("the case number is blank in the caption")),
            "{open:?}"
        );
    }

    #[test]
    fn a_pdf_without_text_or_without_a_valid_body_is_one_open_finding() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Profile::named(None).unwrap();
        let empty = dir.path().join("2026.12.09_scan.pdf");
        Pdf::new().page(&[]).write(&empty);
        let broken = dir.path().join("2026.12.09_broken.pdf");
        std::fs::write(&broken, b"not a pdf").unwrap();
        for (path, expected) in [(empty, "no text layer"), (broken, "")] {
            let report = check_paper(
                &Paper {
                    path,
                    stage: Stage::FileReady,
                    title: "scan".into(),
                },
                &Manifest::default(),
                &profile,
            );
            assert_eq!(report.findings.len(), 1, "{:?}", report.findings);
            assert_eq!(report.findings[0].severity, Severity::Open);
            assert!(report.findings[0].message.contains(expected));
        }
    }
}
