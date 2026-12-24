//! The court-paper walk (`C005`–`C012`): apply [`rules::court_paper`] to each
//! Court Paper Folder the checkout holds under a court-paper Matter Folder.
//!
//! Only `Motions (Work Product)`, `Pleadings (Work Product)`, and
//! `Stipulations (Work Product)` hold Court Paper Folders, so a Project with no
//! court papers finds nothing. The walk reads the Git-ignored bytes under
//! `documents/`, so it runs when `navigator validate` explicitly checks a
//! Project checkout.

use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::{Path, PathBuf};

use model::document_pointers::MatterFolder;
use rules::court_paper as rule;

/// The Matter Folders whose subfolders are court filings.
pub const COURT_PAPER_FOLDERS: [MatterFolder; 3] = [
    MatterFolder::MotionsWorkProduct,
    MatterFolder::PleadingsWorkProduct,
    MatterFolder::StipulationsWorkProduct,
];

/// The most bytes the walk reads from one paper or exhibit set.
const MAX_READ_BYTES: u64 = 200 * 1024 * 1024;

/// One court-paper finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub path: PathBuf,
    pub line: usize,
    pub code: &'static str,
    pub message: String,
}

impl Finding {
    fn new(path: &Path, line: usize, code: &'static str, message: String) -> Self {
        Self {
            path: path.to_path_buf(),
            line,
            code,
            message,
        }
    }
}

/// Every finding across the Court Paper Folders under `documents`.
///
/// # Errors
/// A directory under a court-paper Matter Folder that cannot be listed.
pub fn check(documents: &Path) -> std::io::Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for folder in COURT_PAPER_FOLDERS {
        let parent = documents.join(folder.as_str());
        for filing in sorted_entries(&parent)?
            .into_iter()
            .filter(|path| path.is_dir())
        {
            findings.extend(check_filing(&filing)?);
        }
    }
    Ok(findings)
}

/// Whether `relative` (below `documents/`) sits inside a Court Paper Folder's
/// `Drafts/`, `Exhibits/`, or `File-Ready/`, whose names the court-paper
/// rules govern in place of `C004`.
#[must_use]
pub fn is_named_by_court_paper_rules(relative: &Path) -> bool {
    COURT_PAPER_FOLDERS.iter().any(|folder| {
        relative
            .strip_prefix(folder.as_str())
            .ok()
            .and_then(|rest| rest.components().nth(1))
            .is_some_and(|sub| {
                ["Drafts", "Pre-Filing", "Exhibits", "File-Ready"]
                    .contains(&sub.as_os_str().to_string_lossy().as_ref())
            })
    })
}

/// Whether `relative` (below `documents/`) is a Filing Packet's own file —
/// its `packet.yaml` or `packet.html` beside a Court Paper Folder's
/// subfolders. Working state, never a document to upload or point at.
#[must_use]
pub fn is_packet_file(relative: &Path) -> bool {
    let Some(name) = relative.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if ![super::packet::MANIFEST, super::packet::view::PAGE].contains(&name) {
        return false;
    }
    COURT_PAPER_FOLDERS.iter().any(|folder| {
        relative
            .strip_prefix(folder.as_str())
            .is_ok_and(|rest| rest.components().count() == 2)
    })
}

fn check_filing(filing: &Path) -> std::io::Result<Vec<Finding>> {
    let mut findings = Vec::new();
    for entry in sorted_entries(filing)? {
        let name = file_name(&entry);
        if entry.is_dir() && !rule::FILING_SUBFOLDERS.contains(&name.as_str()) {
            findings.push(Finding::new(
                &entry,
                1,
                rule::LAYOUT,
                format!(
                    "`{name}/` is not a Court Paper Folder subfolder; it holds only {} (and loose files such as a memo) ({})",
                    rule::FILING_SUBFOLDERS.map(|sub| format!("`{sub}/`")).join(", "),
                    rule::LAYOUT
                ),
            ));
        }
    }
    let drafts = documents_in(&filing.join("Drafts"))?;
    let exhibits = documents_in(&filing.join("Exhibits"))?;
    let ready = documents_in(&filing.join("File-Ready"))?;

    let mut titles: BTreeMap<String, Vec<&PathBuf>> = BTreeMap::new();
    for draft in &drafts {
        let name = file_name(draft);
        if rules::c004::is_markdown_work_product(&name) {
            continue;
        }
        match rule::draft_name(&name) {
            Some(parsed) => titles.entry(parsed.title).or_default().push(draft),
            None => findings.push(Finding::new(
                draft,
                1,
                rule::NAME,
                format!(
                    "draft `{name}` is not named `YYYY.MM.DD_<kebab-title>-draft-v.N.docx` ({})",
                    rule::NAME
                ),
            )),
        }
    }
    for (title, versions) in titles.iter().filter(|(_, versions)| versions.len() > 1) {
        let names: Vec<String> = versions.iter().map(|path| file_name(path)).collect();
        findings.push(Finding::new(
            versions[0],
            1,
            rule::ONE_DRAFT,
            format!(
                "`Drafts/` holds {} versions of `{title}` ({}); keep only the current one ({})",
                versions.len(),
                names.join(", "),
                rule::ONE_DRAFT
            ),
        ));
    }

    let (sets, mut set_findings) = exhibit_sets(&exhibits);
    findings.append(&mut set_findings);

    for paper in &ready {
        let name = file_name(paper);
        if !has_extension(&name, "pdf") {
            findings.push(Finding::new(
                paper,
                1,
                rule::FILE_READY_PDF,
                format!(
                    "`File-Ready/` holds `{name}`, which is not a PDF ({})",
                    rule::FILE_READY_PDF
                ),
            ));
            continue;
        }
        if !rule::is_file_ready_name(&name) {
            findings.push(Finding::new(
                paper,
                1,
                rule::NAME,
                format!(
                    "File-Ready paper `{name}` is not named `YYYY.MM.DD_<kebab-title>.pdf` with no draft or version ({})",
                    rule::NAME
                ),
            ));
        }
        if let Some(pages) = pdf_pages(paper) {
            let text = pages.join("\n");
            findings.extend(paper_findings(paper, &text, false, &sets, Stage::FileReady));
        }
    }
    for draft in drafts
        .iter()
        .filter(|path| has_extension(&file_name(path), "docx"))
    {
        if let Some((text, highlighted)) = docx_text(draft) {
            findings.extend(paper_findings(
                draft,
                &text,
                highlighted,
                &sets,
                Stage::Draft,
            ));
        }
    }
    Ok(findings)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Draft,
    FileReady,
}

/// One exhibit set: its labels and, when its slip sheets read, each
/// exhibit's page count.
struct ExhibitSet {
    name: String,
    pages: BTreeMap<String, Option<u32>>,
}

/// The exhibit sets in `Exhibits/`, each misnamed one reported, and every
/// label two sets declare reported.
fn exhibit_sets(exhibits: &[PathBuf]) -> (Vec<ExhibitSet>, Vec<Finding>) {
    let mut findings = Vec::new();
    let mut sets = Vec::new();
    for path in exhibits {
        let name = file_name(path);
        if rules::c004::is_markdown_work_product(&name) {
            continue;
        }
        let declared = rule::exhibit_set_labels(&name);
        if declared.is_none() {
            findings.push(Finding::new(
                path,
                1,
                rule::NAME,
                format!(
                    "exhibit set `{name}` is not named `YYYY.MM.DD_exhibits-<letters>-to-declaration-of-<declarant>.pdf` ({})",
                    rule::NAME
                ),
            ));
        }
        let read = if has_extension(&name, "pdf") {
            pdf_pages(path)
                .map(|pages| rule::slip_sheet_exhibits(&pages))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let pages: BTreeMap<String, Option<u32>> = if read.is_empty() {
            declared
                .unwrap_or_default()
                .into_iter()
                .map(|label| (label, None))
                .collect()
        } else {
            read.into_iter()
                .map(|(label, count)| (label, Some(count)))
                .collect()
        };
        if !pages.is_empty() {
            sets.push((path.clone(), ExhibitSet { name, pages }));
        }
    }
    let mut seen: BTreeMap<&str, &str> = BTreeMap::new();
    for (path, set) in &sets {
        for label in set.pages.keys() {
            if let Some(first) = seen.insert(label, &set.name) {
                findings.push(Finding::new(
                    path,
                    1,
                    rule::FILE_READY_EXHIBIT,
                    format!(
                        "Exhibit {label} is in both `{first}` and `{}`; each letter belongs to one exhibit set ({})",
                        set.name,
                        rule::FILE_READY_EXHIBIT
                    ),
                ));
            }
        }
    }
    (sets.into_iter().map(|(_, set)| set).collect(), findings)
}

/// The placeholder and exhibit-cite findings for one paper's text.
fn paper_findings(
    path: &Path,
    text: &str,
    highlighted: bool,
    sets: &[ExhibitSet],
    stage: Stage,
) -> Vec<Finding> {
    let (placeholder, exhibit) = match stage {
        Stage::Draft => (rule::DRAFT_PLACEHOLDER, rule::DRAFT_EXHIBIT),
        Stage::FileReady => (rule::FILE_READY_PLACEHOLDER, rule::FILE_READY_EXHIBIT),
    };
    let name = file_name(path);
    let is_order = name.split(['_', '-', '.']).any(|word| word == "order");
    let mut findings: Vec<Finding> = rule::placeholders(text, is_order)
        .into_iter()
        .map(|found| {
            Finding::new(
                path,
                found.line,
                placeholder,
                format!(
                    "text line {} carries {} ({placeholder})",
                    found.line, found.what
                ),
            )
        })
        .collect();
    if highlighted {
        findings.push(Finding::new(
            path,
            1,
            placeholder,
            format!("the Word document has highlighted text ({placeholder})"),
        ));
    }
    for cite in rule::exhibit_cites(text) {
        let held = sets
            .iter()
            .find_map(|set| set.pages.get(&cite.label).map(|count| (set, *count)));
        let problem = match (held, cite.pages) {
            (None, _) => Some(format!(
                "Exhibit {} is in no exhibit set in `Exhibits/`",
                cite.label
            )),
            (Some((set, Some(count))), Some((first, last)))
                if first == 0 || last < first || last > count =>
            {
                Some(format!(
                    "Exhibit {} pin page {} is outside its {count} page(s) in `{}`",
                    cite.label,
                    if first == last {
                        first.to_string()
                    } else {
                        format!("{first}-{last}")
                    },
                    set.name
                ))
            }
            _ => None,
        };
        if let Some(problem) = problem {
            findings.push(Finding::new(
                path,
                cite.line,
                exhibit,
                format!("text line {}: {problem} ({exhibit})", cite.line),
            ));
        }
    }
    findings
}

/// The files directly in `dir` that are documents, sorted; nothing when it
/// does not exist.
fn documents_in(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    Ok(sorted_entries(dir)?
        .into_iter()
        .filter(|path| path.is_file() && !model::editor_files::is_editor_artifact(&file_name(path)))
        .collect())
}

fn sorted_entries(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.retain(|path| !file_name(path).starts_with('.'));
    paths.sort();
    Ok(paths)
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn has_extension(name: &str, extension: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, found)| found.eq_ignore_ascii_case(extension))
}

fn read_capped(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_READ_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    Some(bytes)
}

/// Each page's text, or `None` when the PDF cannot be read: the parser can
/// panic on a malformed object, and a scanned page has no text.
fn pdf_pages(path: &Path) -> Option<Vec<String>> {
    let bytes = read_capped(path)?;
    std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem_by_pages(&bytes))
        .ok()?
        .ok()
}

/// A Word document's text and whether it marks any text highlighted.
fn docx_text(path: &Path) -> Option<(String, bool)> {
    let bytes = read_capped(path)?;
    let name = file_name(path);
    let text = word::package_text(&name, &bytes).ok()?;
    let body = word::package_body_xml(&name, &bytes).ok()?;
    Some((text, rule::has_highlight(&body)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOTIONS: &str = "Work Product/Motions (Work Product)";

    fn docx(paragraphs: &[&str], highlight: bool) -> Vec<u8> {
        use std::io::Write as _;
        let mark = if highlight {
            r#"<w:rPr><w:highlight w:val="yellow"/></w:rPr>"#
        } else {
            ""
        };
        let mut body = String::new();
        for text in paragraphs {
            body.push_str("<w:p><w:r>");
            body.push_str(mark);
            body.push_str("<w:t>");
            body.push_str(text);
            body.push_str("</w:t></w:r></w:p>");
        }
        let document = format!(
            r#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body>{body}</w:body></w:document>"#
        );
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(&mut bytes);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("[Content_Types].xml", options).unwrap();
        zip.write_all(b"<Types/>").unwrap();
        zip.start_file("word/document.xml", options).unwrap();
        zip.write_all(document.as_bytes()).unwrap();
        zip.finish().unwrap();
        bytes.into_inner()
    }

    fn pdf(pages: &[&str]) -> Vec<u8> {
        use lopdf::{dictionary, Document, Object, Stream};
        let mut document = Document::with_version("1.5");
        let tree = document.new_object_id();
        let font = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica"
        });
        let mut kids = Vec::new();
        for text in pages {
            let content = document.add_object(Stream::new(
                dictionary! {},
                format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET").into_bytes(),
            ));
            kids.push(document.add_object(dictionary! {
                "Type" => "Page", "Parent" => tree,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
                "Contents" => content
            }));
        }
        document.objects.insert(
            tree,
            Object::Dictionary(dictionary! {
                "Type" => "Pages",
                "Kids" => kids.iter().copied().map(Object::Reference).collect::<Vec<_>>(),
                "Count" => i64::try_from(kids.len()).unwrap()
            }),
        );
        let catalog = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => tree });
        document.trailer.set("Root", catalog);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    fn write(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn codes(findings: &[Finding]) -> Vec<(&'static str, String)> {
        findings
            .iter()
            .map(|finding| (finding.code, file_name(&finding.path)))
            .collect()
    }

    /// A Court Paper Folder in the shape the rules ask for finds nothing.
    #[test]
    fn a_packet_manifest_and_page_are_not_documents() {
        for name in ["packet.yaml", "packet.html"] {
            assert!(is_packet_file(Path::new(&format!(
                "{MOTIONS}/Motion/{name}"
            ))));
            assert!(!is_packet_file(Path::new(&format!(
                "{MOTIONS}/Motion/Drafts/{name}"
            ))));
        }
        assert!(!is_packet_file(Path::new(&format!(
            "{MOTIONS}/Motion/memo.md"
        ))));
    }

    #[test]
    fn a_well_formed_filing_folder_is_clean() {
        let root = tempfile::tempdir().unwrap();
        let filing = format!("{MOTIONS}/Sample Motion");
        write(
            root.path(),
            &format!("{filing}/2026.12.01_memo.docx"),
            b"memo",
        );
        write(
            root.path(),
            &format!("{filing}/Outlines/outline.md"),
            b"# Outline",
        );
        write(
            root.path(),
            &format!("{filing}/Drafts/2026.12.01_sample-motion-draft-v.2.docx"),
            &docx(
                &["See Ex. A at 2 and Ex. B-1.", "/s/ Sample Counsel"],
                false,
            ),
        );
        write(
            root.path(),
            &format!("{filing}/Exhibits/2026.12.01_exhibits-a-b-to-declaration-of-sample.pdf"),
            &pdf(&["EXHIBIT A", "a one", "a two", "EXHIBIT B", "b one"]),
        );
        write(
            root.path(),
            &format!("{filing}/File-Ready/2026.12.01_sample-motion.pdf"),
            &pdf(&[
                "Case No. __________",
                "See Ex. A at 1-2. /s/ Sample Counsel",
            ]),
        );
        write(
            root.path(),
            &format!("{filing}/Drafts/~$sample-motion.docx"),
            b"lock",
        );
        assert_eq!(check(root.path()).unwrap(), Vec::new());
    }

    /// Each mechanical break is reported once, under its own code.
    #[test]
    fn each_break_in_a_filing_folder_is_reported() {
        let root = tempfile::tempdir().unwrap();
        let filing = format!("{MOTIONS}/Sample Motion");
        write(root.path(), &format!("{filing}/Old/notes.docx"), b"x");
        write(
            root.path(),
            &format!("{filing}/Drafts/2026.12.01_sample-motion-draft-v.1.docx"),
            &docx(&["Ex. C at 1"], true),
        );
        write(
            root.path(),
            &format!("{filing}/Drafts/2026.12.02_sample-motion-draft-v.2.docx"),
            &docx(&["[TBD]"], false),
        );
        write(
            root.path(),
            &format!("{filing}/Drafts/sample motion.docx"),
            b"x",
        );
        write(
            root.path(),
            &format!("{filing}/Exhibits/2026.12.01_exhibits-a-b-to-declaration-of-sample.pdf"),
            &pdf(&["EXHIBIT A", "a one", "EXHIBIT B", "b one"]),
        );
        write(
            root.path(),
            &format!("{filing}/Exhibits/2026.12.01_exhibit-b-to-declaration-of-other.pdf"),
            &pdf(&["EXHIBIT B", "b one"]),
        );
        write(
            root.path(),
            &format!("{filing}/File-Ready/2026.12.01_sample-motion-draft.pdf"),
            &pdf(&["/s/ DRAFT See Ex. A at 3."]),
        );
        write(
            root.path(),
            &format!("{filing}/File-Ready/2026.12.01_sample-motion.docx"),
            b"x",
        );
        let findings = check(root.path()).unwrap();
        assert_eq!(
            codes(&findings),
            vec![
                ("C005", "Old".into()),
                ("C006", "sample motion.docx".into()),
                ("C007", "2026.12.01_sample-motion-draft-v.1.docx".into()),
                (
                    "C011",
                    "2026.12.01_exhibits-a-b-to-declaration-of-sample.pdf".into()
                ),
                ("C006", "2026.12.01_sample-motion-draft.pdf".into()),
                ("C009", "2026.12.01_sample-motion-draft.pdf".into()),
                ("C011", "2026.12.01_sample-motion-draft.pdf".into()),
                ("C008", "2026.12.01_sample-motion.docx".into()),
                ("C010", "2026.12.01_sample-motion-draft-v.1.docx".into()),
                ("C012", "2026.12.01_sample-motion-draft-v.1.docx".into()),
                ("C010", "2026.12.02_sample-motion-draft-v.2.docx".into()),
            ],
            "{findings:#?}"
        );
        let pin = &findings[6].message;
        assert!(pin.contains("pin page 3 is outside its 1 page(s)"), "{pin}");
    }

    /// Only the three court-paper Matter Folders hold Court Paper Folders.
    #[test]
    fn other_matter_folders_are_not_court_paper() {
        let root = tempfile::tempdir().unwrap();
        write(
            root.path(),
            "Work Product/Research (Work Product)/Topic/Notes/2026.12.01_x.docx",
            b"x",
        );
        write(
            root.path(),
            "Client Production/Batch/File-Ready/x.docx",
            b"x",
        );
        assert!(check(root.path()).unwrap().is_empty());
        assert!(is_named_by_court_paper_rules(Path::new(
            "Work Product/Pleadings (Work Product)/Answer/Drafts/x.docx"
        )));
        assert!(!is_named_by_court_paper_rules(Path::new(
            "Work Product/Pleadings (Work Product)/Answer/2026.12.01_memo.docx"
        )));
        assert!(!is_named_by_court_paper_rules(Path::new(
            "Work Product/Research (Work Product)/Topic/Drafts/x.docx"
        )));
    }

    /// A misnamed exhibit set is named; a Word exhibit set takes its labels
    /// from its name, so a citation to one of them is not a missing exhibit.
    #[test]
    fn exhibit_sets_take_labels_from_their_names_when_no_slip_sheet_reads() {
        let root = tempfile::tempdir().unwrap();
        let filing = format!("{MOTIONS}/Sample Motion");
        write(
            root.path(),
            &format!("{filing}/Exhibits/loose exhibits.pdf"),
            &pdf(&["EXHIBIT Z", "z one"]),
        );
        write(
            root.path(),
            &format!("{filing}/Exhibits/2026.12.01_exhibits-c-d-to-declaration-of-sample.docx"),
            b"word exhibits",
        );
        write(
            root.path(),
            &format!("{filing}/Exhibits/notes.md"),
            b"# notes",
        );
        write(
            root.path(),
            &format!("{filing}/File-Ready/2026.12.01_sample-motion.pdf"),
            &pdf(&["Case No. __________", "See Ex. C at 4. /s/ Sample Counsel"]),
        );
        let findings = check(root.path()).unwrap();
        let named = codes(&findings);
        assert!(
            named.contains(&(rule::NAME, "loose exhibits.pdf".into())),
            "{findings:#?}"
        );
        assert!(
            !findings
                .iter()
                .any(|finding| finding.message.contains("Exhibit C pin page")),
            "{findings:#?}"
        );
    }

    #[test]
    fn markdown_drafts_are_skipped_and_a_blocked_folder_is_an_error() {
        assert!(!is_packet_file(Path::new("..")));
        let dir = tempfile::tempdir().unwrap();
        let filing = dir.path().join("2026.12.01 Motion");
        write(&filing, "Drafts/notes.md", b"Notes");
        assert!(check_filing(&filing).unwrap().is_empty());
        let blocked = dir.path().join("blocked");
        write(&blocked, "Drafts", b"a file");
        assert!(check_filing(&blocked).is_err());
    }

    /// An exhibit set with no readable pages is known by the letters in its
    /// name, and a pinned range past a set's last page names the range.
    #[test]
    fn an_unread_exhibit_set_uses_its_name_and_a_pin_range_must_fit() {
        let unread = PathBuf::from("Exhibits/2026.12.01_exhibits-a-b-to-declaration-of-sample.pdf");
        let (sets, findings) = exhibit_sets(&[unread]);
        assert!(findings.is_empty(), "{findings:?}");
        assert_eq!(sets[0].pages.values().collect::<Vec<_>>(), [&None, &None]);
        let counted = ExhibitSet {
            name: "set.pdf".into(),
            pages: BTreeMap::from([("A".to_owned(), Some(2))]),
        };
        let paper = Path::new("File-Ready/2026.12.01_sample-motion.pdf");
        let text = "See Ex. A at 2-3.";
        let findings = paper_findings(paper, text, false, &[counted], Stage::FileReady);
        assert!(
            findings
                .iter()
                .any(|f| f.message.contains("pin page 2-3 is outside its 2 page(s)")),
            "{findings:?}"
        );
    }
}
