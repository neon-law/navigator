//! `navigator project packet view <folder> [--open]`: one static page that
//! shows the whole packet. The left third lists every paper by stage with
//! its pages, signature, and open blanks; the right two thirds show the
//! selected PDF; a Serve tab shows the recipient-by-paper matrix.
//!
//! The page is written beside the papers as `packet.html`, under the
//! Git-ignored `documents/`, and loads each PDF by its relative path, so it
//! works from the file system with no server.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};

use super::check::{check_paper, Report, Severity};
use super::profile::Profile;
use super::{filed_papers, scan, serve, Manifest, Paper, Stage};

/// The page's file name inside a Court Paper Folder.
pub const PAGE: &str = "packet.html";

/// One listed paper.
struct Entry<'a> {
    paper: &'a Paper,
    report: Option<Report>,
}

/// The packet page for `folder`.
#[allow(clippy::too_many_lines)] // One self-contained page: markup, style, and script.
pub fn render(folder: &Path) -> Result<String> {
    let manifest = Manifest::read(folder)?;
    let profile = Profile::named(manifest.court.as_deref())?;
    let papers = scan(folder)?;
    let entries: Vec<Entry<'_>> = papers
        .iter()
        .map(|paper| Entry {
            paper,
            report: paper
                .is_pdf()
                .then(|| check_paper(paper, &manifest, &profile)),
        })
        .collect();
    let filed = filed_papers(&papers);
    let approved = manifest
        .new_case
        .as_ref()
        .map(|case| super::clark::service_papers(folder, case));
    let matrix = match approved {
        Some(approved) => approved.and_then(|papers| {
            let approved = papers.iter().map(|(paper, _)| paper).collect::<Vec<_>>();
            serve::matrix(&manifest, &approved)
        }),
        None => serve::matrix(&manifest, &filed),
    };
    let title = folder.file_name().map_or_else(
        || "Filing packet".to_string(),
        |name| name.to_string_lossy().into_owned(),
    );

    let mut html = String::new();
    let _ = write!(
        html,
        r#"<!DOCTYPE html>
<html lang="en"><head><meta charset="utf-8"><title>{title}</title>
<style>
:root {{ color-scheme: light dark; --rule: #8884; --muted: #888; --open: #c0392b; --ok: #1e8449; }}
* {{ box-sizing: border-box; }}
body {{ margin: 0; font: 14px/1.4 system-ui, sans-serif; height: 100vh; display: flex; flex-direction: column; }}
header {{ padding: 10px 16px; border-bottom: 1px solid var(--rule); display: flex; gap: 16px; align-items: baseline; }}
header h1 {{ font-size: 16px; margin: 0; }}
header .meta {{ color: var(--muted); }}
nav button {{ font: inherit; background: none; border: 0; padding: 4px 8px; cursor: pointer; border-bottom: 2px solid transparent; }}
nav button[aria-selected="true"] {{ border-bottom-color: currentColor; font-weight: 600; }}
main {{ flex: 1; display: flex; min-height: 0; }}
#list {{ width: 33.3%; overflow: auto; border-right: 1px solid var(--rule); }}
#viewer {{ flex: 1; display: flex; }}
#viewer iframe {{ flex: 1; border: 0; }}
#viewer .empty {{ margin: auto; color: var(--muted); }}
h2 {{ font-size: 12px; text-transform: uppercase; letter-spacing: .05em; color: var(--muted); margin: 14px 16px 4px; }}
ul {{ list-style: none; margin: 0; padding: 0; }}
li button {{ all: unset; display: block; width: 100%; padding: 6px 16px; cursor: pointer; }}
li button:hover, li button[aria-current="true"] {{ background: #8882; }}
.name {{ display: block; word-break: break-all; }}
.facts {{ color: var(--muted); font-size: 12px; }}
.open {{ color: var(--open); }} .ok {{ color: var(--ok); }}
.findings {{ font-size: 12px; margin: 2px 0 0; padding-left: 14px; list-style: disc; }}
#serve {{ padding: 16px; overflow: auto; flex: 1; }}
table {{ border-collapse: collapse; }}
th, td {{ border: 1px solid var(--rule); padding: 4px 8px; vertical-align: top; text-align: left; white-space: pre-line; }}
[hidden] {{ display: none !important; }}
</style></head><body>
<header><h1>{title}</h1><span class="meta">{court}{case}</span>
<nav><button id="tab-papers" aria-selected="true">Papers</button><button id="tab-serve" aria-selected="false">Serve</button></nav></header>
<main id="papers"><section id="list">"#,
        title = escape(&title),
        court = escape(&profile.name),
        case = manifest
            .case_number()
            .map(|case| format!(" · Case No. {}", escape(case)))
            .unwrap_or_default(),
    );
    let mut first_pdf: Option<String> = None;
    for stage in Stage::ALL {
        let listed: Vec<&Entry<'_>> = entries
            .iter()
            .filter(|entry| entry.paper.stage == stage)
            .collect();
        if listed.is_empty() {
            continue;
        }
        let _ = write!(html, "<h2>{}</h2><ul>", stage.folder());
        for entry in listed {
            let href = format!("{}/{}", stage.folder(), entry.paper.file_name());
            if entry.paper.is_pdf() && stage.is_filed() && first_pdf.is_none() {
                first_pdf = Some(href.clone());
            }
            let _ = write!(
                html,
                r#"<li><button data-src="{}" data-pdf="{}"><span class="name">{}</span>"#,
                escape(&href),
                entry.paper.is_pdf(),
                escape(&entry.paper.file_name())
            );
            if let Some(report) = &entry.report {
                let signature = match report.signed {
                    Some(true) => r#" · <span class="ok">signed</span>"#,
                    Some(false) => r#" · <span class="open">unsigned</span>"#,
                    None => "",
                };
                let open = report.open();
                let verdict = if !stage.is_filed() {
                    String::new()
                } else if open == 0 {
                    r#" · <span class="ok">ready</span>"#.to_string()
                } else {
                    format!(r#" · <span class="open">{open} open</span>"#)
                };
                let _ = write!(
                    html,
                    r#"<span class="facts">{} page(s){signature}{verdict}</span>"#,
                    report.pages
                );
                if stage.is_filed() && !report.findings.is_empty() {
                    html.push_str(r#"<ul class="findings">"#);
                    for finding in &report.findings {
                        let class = if finding.severity == Severity::Open {
                            "open"
                        } else {
                            "facts"
                        };
                        let _ = write!(
                            html,
                            r#"<li class="{class}">{}</li>"#,
                            escape(&finding.message)
                        );
                    }
                    html.push_str("</ul>");
                }
            } else {
                html.push_str(r#"<span class="facts">Word document</span>"#);
            }
            html.push_str("</button></li>");
        }
        html.push_str("</ul>");
    }
    let _ = write!(
        html,
        r#"</section><section id="viewer">{}</section></main><section id="serve" hidden>"#,
        first_pdf.as_ref().map_or_else(
            || r#"<p class="empty">No PDF to show</p>"#.to_string(),
            |src| format!(
                r#"<iframe src="{}" title="Selected paper"></iframe>"#,
                escape(src)
            )
        )
    );
    match &matrix {
        Ok(matrix) if !matrix.rows.is_empty() => {
            html.push_str("<table><thead><tr><th>Recipient</th>");
            for paper in &matrix.papers {
                let _ = write!(html, "<th>{}</th>", escape(paper));
            }
            html.push_str("</tr></thead><tbody>");
            for row in &matrix.rows {
                let _ = write!(html, "<tr><th>{}</th>", escape(&row.recipient));
                for cell in &row.cells {
                    let text = cell
                        .iter()
                        .map(|delivery| {
                            format!("{}: {}", delivery.method.as_str(), delivery.address)
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let _ = write!(html, "<td>{}</td>", escape(&text));
                }
                html.push_str("</tr>");
            }
            html.push_str("</tbody></table>");
            for conflict in &matrix.conflicts {
                let _ = write!(html, r#"<p class="open">{}</p>"#, escape(conflict));
            }
        }
        Ok(_) => {
            let _ = write!(
                html,
                "<p>No recipients in <code>{}</code>.</p>",
                super::MANIFEST
            );
        }
        Err(error) => {
            let _ = write!(
                html,
                r#"<p class="open" role="alert">{}</p>"#,
                escape(&error.to_string())
            );
        }
    }
    html.push_str(
        r##"</section>
<script>
const viewer = document.getElementById("viewer");
for (const button of document.querySelectorAll("#list button[data-src]")) {
  button.addEventListener("click", () => {
    for (const other of document.querySelectorAll("#list button")) other.removeAttribute("aria-current");
    button.setAttribute("aria-current", "true");
    if (button.dataset.pdf === "true") {
      const frame = document.createElement("iframe");
      frame.src = encodeURI(button.dataset.src);
      frame.title = "Selected paper";
      viewer.replaceChildren(frame);
    } else {
      const message = document.createElement("p");
      message.className = "empty";
      message.textContent = `Open ${button.dataset.src} in Word`;
      viewer.replaceChildren(message);
    }
  });
}
const tabs = { papers: document.getElementById("tab-papers"), serve: document.getElementById("tab-serve") };
for (const [name, tab] of Object.entries(tabs)) {
  tab.addEventListener("click", () => {
    document.getElementById("papers").hidden = name !== "papers";
    document.getElementById("serve").hidden = name !== "serve";
    for (const [other, button] of Object.entries(tabs)) button.setAttribute("aria-selected", other === name);
  });
}
</script></body></html>
"##,
    );
    Ok(html)
}

pub(super) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// `navigator project packet view <folder> [--open]`.
#[must_use]
pub fn run(folder: &Path, open: bool) -> ExitCode {
    super::finish(
        "view",
        (|| {
            let folder = super::resolve_folder(folder)?;
            let page: PathBuf = folder.join(PAGE);
            std::fs::write(&page, render(&folder)?)
                .with_context(|| format!("write {}", page.display()))?;
            println!("wrote {}", page.display());
            if open {
                std::process::Command::new("open")
                    .arg(&page)
                    .status()
                    .context("open the packet page")?;
            }
            Ok(ExitCode::SUCCESS)
        })(),
    )
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::packet;
    use super::*;

    #[test]
    fn the_page_lists_the_five_papers_and_shows_the_first() {
        let dir = packet();
        let html = render(dir.path()).unwrap();
        let filed = html.matches(r#"data-pdf="true""#).count();
        assert_eq!(filed, 5, "five PDFs listed");
        assert!(
            html.contains(r#"<iframe src="Pre-Filing/2026.12.09_declaration-of-petitioner.pdf""#)
        );
        assert!(html.contains(r#"<span class="open">unsigned</span>"#));
        assert!(html.contains("Opposing Counsel is listed at 2 addresses"));
        assert!(!html.contains("~$"), "a lock file is never listed");
    }

    #[test]
    fn the_viewer_reports_why_the_service_matrix_is_unavailable() {
        let dir = packet();
        let mut manifest = Manifest::read(dir.path()).unwrap();
        manifest.recipients[0].papers.push("missing-paper".into());
        std::fs::write(
            dir.path().join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let html = render(dir.path()).unwrap();
        assert!(html.contains("role=\"alert\""));
        assert!(html.contains("missing-paper"));
        assert!(!html.contains("No recipients"));
    }

    #[test]
    fn a_packet_without_recipients_says_so_and_the_command_writes_the_page() {
        let dir = packet();
        let mut manifest = Manifest::read(dir.path()).unwrap();
        manifest.recipients.clear();
        std::fs::write(
            dir.path().join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let html = render(dir.path()).unwrap();
        assert!(html.contains("No recipients in"), "{html}");
        assert_eq!(run(dir.path(), false), ExitCode::SUCCESS);
        let page = std::fs::read_to_string(dir.path().join(PAGE)).unwrap();
        assert!(page.contains("No recipients in"));
        assert_ne!(run(&dir.path().join("absent"), false), ExitCode::SUCCESS);
    }

    #[test]
    fn a_new_case_reads_its_service_papers_from_the_reviewed_returns() {
        let dir = packet();
        let mut manifest = Manifest::read(dir.path()).unwrap();
        manifest.court = Some("wa-clark-superior".into());
        manifest.new_case = Some(
            serde_yaml::from_str(
                "cover_sheet: cover.pdf
initiating_paper: petition.pdf
intake_email: intake-message
fee_receipt: 00000000-0000-4000-8000-000000000001
cause_number_notice: clerk-assignment
initial_papers: [petition]
service_papers: [petition]",
            )
            .unwrap(),
        );
        std::fs::write(
            dir.path().join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        let html = render(dir.path()).unwrap();
        assert!(html.contains("role=\"alert\""), "{html}");
    }

    #[test]
    fn the_page_names_the_case_lists_drafts_and_survives_a_packet_without_papers() {
        let dir = packet();
        let mut manifest = Manifest::read(dir.path()).unwrap();
        manifest.case_number = Some("00-0-00000-00".into());
        std::fs::write(
            dir.path().join(super::super::MANIFEST),
            serde_yaml::to_string(&manifest).unwrap(),
        )
        .unwrap();
        std::fs::copy(
            dir.path()
                .join("Pre-Filing/2026.12.09_motion-to-modify.pdf"),
            dir.path()
                .join("Drafts/2026.12.09_motion-to-modify-draft-v.2.pdf"),
        )
        .unwrap();
        let html = render(dir.path()).unwrap();
        assert!(html.contains("Case No. 00-0-00000-00"), "{html}");
        assert!(html.contains("motion-to-modify-draft-v.2.pdf"), "{html}");

        for folder in ["Drafts", "Pre-Filing", "File-Ready"] {
            let _ = std::fs::remove_dir_all(dir.path().join(folder));
        }
        let html = render(dir.path()).unwrap();
        assert!(html.contains("No PDF to show"), "{html}");
        let _ = std::fs::remove_file(dir.path().join(PAGE));
        std::fs::create_dir(dir.path().join(PAGE)).unwrap();
        assert_eq!(run(dir.path(), false), ExitCode::from(2));
    }

    /// A packet opened through a path with no folder name still gets a title.
    #[test]
    fn a_packet_folder_named_only_by_dots_still_gets_a_title() {
        let dir = packet();
        let inner = dir.path().join("Drafts").join("..");
        let html = render(&inner).unwrap();
        assert!(html.contains("<title>Filing packet</title>"));
    }

    /// `--open` hands the written page to the platform opener.
    #[test]
    fn the_written_page_is_opened_on_request() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_written_page_is_opened_on_request"
        )) {
            return;
        }
        let bin = tempfile::tempdir().unwrap();
        let opened = bin.path().join("opened");
        crate::media_transcribe::tests::fake_tool(
            bin.path(),
            "open",
            &format!("printf '%s' \"$1\" > '{}'", opened.display()),
        );
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.path().display()));
        let dir = packet();
        assert_eq!(run(dir.path(), true), ExitCode::SUCCESS);
        let page = std::fs::read_to_string(&opened).unwrap();
        assert!(page.ends_with(PAGE), "{page}");
        std::env::set_var("PATH", "");
        assert_ne!(run(dir.path(), true), ExitCode::SUCCESS);
    }
}
