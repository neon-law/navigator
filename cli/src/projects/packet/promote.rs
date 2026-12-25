//! `navigator project packet promote <folder> --case-number … --date hearing=…`:
//! move each `Pre-Filing/` paper to `File-Ready/` from its Word source.
//!
//! For each paper: stamp the case number and dates into the caption of its
//! Word source (`Drafts/<date>_<title>-draft-v.N.docx`, or a `.docx` of the
//! same name beside it), render the stamped copy to PDF with `LibreOffice`,
//! strip the PDF's metadata and active content, and run the packet check on
//! the result as a File-Ready paper. Only a clean result is written to
//! `File-Ready/<today>_<title>.pdf`; the `Pre-Filing/` PDF it replaces moves
//! to the hidden `.replaced/<stamp>/`. A paper with an open finding stays
//! where it is, and the verb exits non-zero.
//!
//! Rendering requires `LibreOffice` itself (`soffice`), not a fork:
//! `brew install --cask libreoffice`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{anyhow, bail, Context, Result};
use chrono::NaiveDate;

use super::check::{check_paper, Severity};
use super::profile::Profile;
use super::{scan, Manifest, Paper, Stage};

/// Renders a Word document to a PDF in a directory, returning the PDF.
pub trait Renderer {
    fn render(&self, docx: &Path, out_dir: &Path) -> Result<PathBuf>;
}

/// Where `soffice --convert-to pdf` writes `docx`: its stem with `.pdf`.
/// A dated name (`2026.12.10_motion.docx`) already holds dots, so the
/// extension is appended to the stem rather than swapped in.
fn rendered_path(docx: &Path, out_dir: &Path) -> Result<PathBuf> {
    let stem = docx
        .file_stem()
        .ok_or_else(|| anyhow!("{} has no name", docx.display()))?;
    let mut name = stem.to_os_string();
    name.push(".pdf");
    Ok(out_dir.join(name))
}

/// `LibreOffice`'s `soffice --headless --convert-to pdf`.
pub struct LibreOffice {
    program: PathBuf,
}

/// Where `LibreOffice` installs `soffice` on macOS when it is not on `PATH`.
const MACOS_SOFFICE: &str = "/Applications/LibreOffice.app/Contents/MacOS/soffice";

impl LibreOffice {
    /// The installed `LibreOffice`: `soffice` on `PATH`, else the macOS
    /// application. Refuses a missing program and anything that does not
    /// report itself as `LibreOffice`.
    pub fn find() -> Result<Self> {
        let candidates = std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .map(|dir| dir.join("soffice"))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default()
            .into_iter()
            .chain(std::iter::once(PathBuf::from(MACOS_SOFFICE)));
        Self::first_of(candidates)
    }

    /// The first candidate that is a file and reports itself as `LibreOffice`.
    fn first_of(candidates: impl IntoIterator<Item = PathBuf>) -> Result<Self> {
        let program = candidates
            .into_iter()
            .find(|candidate| candidate.is_file())
            .ok_or_else(|| {
                anyhow!(
                    "packet promote renders with LibreOffice, which is not installed; install it with `brew install --cask libreoffice`"
                )
            })?;
        let output = Command::new(&program)
            .arg("--version")
            .output()
            .with_context(|| format!("run {} --version", program.display()))?;
        let version = String::from_utf8_lossy(&output.stdout);
        if !is_libreoffice(&version) {
            bail!(
                "{} reports `{}`, not LibreOffice; packet promote renders with LibreOffice itself (`brew install --cask libreoffice`)",
                program.display(),
                version.trim()
            );
        }
        Ok(Self { program })
    }
}

/// Whether `soffice --version` names `LibreOffice` itself.
fn is_libreoffice(version: &str) -> bool {
    let version = version.trim();
    version.starts_with("LibreOffice ") && !version.to_ascii_lowercase().contains("collabora")
}

impl Renderer for LibreOffice {
    fn render(&self, docx: &Path, out_dir: &Path) -> Result<PathBuf> {
        // Its own profile, so a LibreOffice window the lawyer has open
        // neither blocks the conversion nor receives it.
        let profile = out_dir.join("libreoffice-profile");
        let output = Command::new(&self.program)
            .arg(format!(
                "-env:UserInstallation=file://{}",
                profile.display()
            ))
            .args([
                "--headless",
                "--norestore",
                "--convert-to",
                "pdf",
                "--outdir",
            ])
            .arg(out_dir)
            .arg(docx)
            .output()
            .with_context(|| format!("run {}", self.program.display()))?;
        let pdf = rendered_path(docx, out_dir)?;
        if !output.status.success() || !pdf.is_file() {
            bail!(
                "LibreOffice did not render {}: {}",
                docx.display(),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(pdf)
    }
}

/// What `promote` was asked to stamp.
#[derive(Debug, Clone, Default)]
pub struct Values {
    pub case_number: Option<String>,
    pub dates: Vec<(String, NaiveDate)>,
}

/// Parse a `--date name=YYYY-MM-DD` value.
pub fn parse_date(value: &str) -> Result<(String, NaiveDate), String> {
    let (name, date) = value
        .split_once('=')
        .ok_or_else(|| format!("`{value}` is not name=YYYY-MM-DD"))?;
    let date = NaiveDate::parse_from_str(date.trim(), "%Y-%m-%d")
        .map_err(|_| format!("`{date}` is not YYYY-MM-DD"))?;
    let name = name.trim().to_ascii_lowercase();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Err(format!("`{name}` is not a date name such as `hearing`"));
    }
    Ok((name, date))
}

/// One paper's outcome.
#[derive(Debug)]
pub enum Outcome {
    Promoted { to: PathBuf, filled: usize },
    Held { reasons: Vec<String> },
}

/// Promote every `Pre-Filing/` PDF in `folder`.
pub fn promote(
    folder: &Path,
    values: &Values,
    renderer: &dyn Renderer,
    today: NaiveDate,
) -> Result<Vec<(Paper, Outcome)>> {
    let mut manifest = Manifest::read(folder)?;
    if let Some(case) = &values.case_number {
        if let Some(recorded) = manifest.case_number() {
            if recorded != case {
                bail!("the packet's case number is `{recorded}`; --case-number says `{case}`");
            }
        }
        manifest.case_number = Some(case.clone());
    }
    for (name, date) in &values.dates {
        manifest.dates.insert(name.clone(), *date);
    }
    if let Some(case) = &manifest.new_case {
        case.require_number(&manifest)?;
    }
    let profile = Profile::named(manifest.court.as_deref())?;
    let papers = scan(folder)?;
    let stamps = stamps(&manifest);
    let stamp = crate::document_pull::stamp_now();
    let mut outcomes = Vec::new();
    for paper in papers
        .iter()
        .filter(|paper| paper.stage == Stage::PreFiling && paper.is_pdf())
    {
        let outcome = promote_one(
            folder, paper, &papers, &manifest, &profile, &stamps, renderer, today, &stamp,
        )
        .unwrap_or_else(|error| Outcome::Held {
            reasons: vec![format!("{error:#}")],
        });
        outcomes.push((paper.clone(), outcome));
    }
    if values.case_number.is_some() || !values.dates.is_empty() {
        record_values(folder, values)?;
    }
    Ok(outcomes)
}

fn stamps(manifest: &Manifest) -> Vec<word::stamp::Stamp> {
    let mut stamps = Vec::new();
    if let Some(case) = manifest.case_number() {
        stamps.push(word::stamp::Stamp::CaseNumber(case.to_string()));
    }
    for (key, date) in &manifest.dates {
        stamps.push(word::stamp::Stamp::Date {
            key: key.clone(),
            value: date.format("%B %-d, %Y").to_string(),
        });
    }
    stamps
}

#[allow(clippy::too_many_arguments)]
fn promote_one(
    folder: &Path,
    paper: &Paper,
    papers: &[Paper],
    manifest: &Manifest,
    profile: &Profile,
    stamps: &[word::stamp::Stamp],
    renderer: &dyn Renderer,
    today: NaiveDate,
    aside: &str,
) -> Result<Outcome> {
    let source = source_for(paper, papers).ok_or_else(|| {
        anyhow!(
            "no Word source: put `Drafts/<date>_{}-draft-v.N.docx` or `Pre-Filing/{}.docx` beside it",
            paper.title,
            paper.path.file_stem().unwrap_or_default().to_string_lossy()
        )
    })?;
    let work = tempfile::tempdir().context("create a promote work area")?;
    let bytes = std::fs::read(&source).with_context(|| format!("read {}", source.display()))?;
    let name = format!("{}_{}.docx", today.format("%Y.%m.%d"), paper.title);
    let (stamped, filled) = word::stamp::stamp_package(&name, &bytes, stamps)
        .map_err(|error| anyhow!("stamp {}: {error}", source.display()))?;
    let docx = work.path().join(&name);
    std::fs::write(&docx, stamped)?;
    let output = renderer.render(&docx, work.path())?;
    let pdf = sanitize(&std::fs::read(&output)?)?;
    let candidate = work.path().join(name.replace(".docx", ".pdf"));
    std::fs::write(&candidate, &pdf)?;
    let report = check_paper(
        &Paper {
            path: candidate.clone(),
            stage: Stage::FileReady,
            title: paper.title.clone(),
        },
        manifest,
        profile,
    );
    let reasons: Vec<String> = report
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Open)
        .map(|finding| finding.message.clone())
        .collect();
    if !reasons.is_empty() {
        return Ok(Outcome::Held { reasons });
    }
    let ready = folder.join(Stage::FileReady.folder());
    std::fs::create_dir_all(&ready)?;
    let to = ready.join(candidate.file_name().unwrap_or_default());
    if to.exists() {
        bail!("{} already exists; move it aside first", to.display());
    }
    std::fs::write(&to, &pdf).with_context(|| format!("write {}", to.display()))?;
    let aside = folder
        .join(crate::document_pull::REPLACED_DIRECTORY)
        .join(aside)
        .join(Stage::PreFiling.folder());
    std::fs::create_dir_all(&aside)?;
    std::fs::rename(&paper.path, aside.join(paper.file_name()))
        .with_context(|| format!("move {} aside", paper.path.display()))?;
    Ok(Outcome::Promoted { to, filled })
}

/// The Word source of a `Pre-Filing/` paper: a `.docx` of its name beside
/// it, else the newest `Drafts/` version of its title.
fn source_for(paper: &Paper, papers: &[Paper]) -> Option<PathBuf> {
    let beside = paper.path.with_extension("docx");
    if beside.is_file() {
        return Some(beside);
    }
    papers
        .iter()
        .filter(|candidate| {
            candidate.stage == Stage::Drafts
                && candidate.title == paper.title
                && super::has_extension(&candidate.path, "docx")
        })
        .max_by_key(|candidate| {
            rules::court_paper::draft_name(&candidate.file_name()).map_or(0, |draft| draft.version)
        })
        .map(|candidate| candidate.path.clone())
}

/// A filed copy carries no document metadata, scripts, embedded files, or
/// open actions: only its pages.
pub fn sanitize(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut document = lopdf::Document::load_mem(bytes)
        .map_err(|error| anyhow!("read the rendered PDF: {error}"))?;
    document.trailer.remove(b"Info");
    if let Ok(catalog) = document.catalog_mut() {
        for key in [
            &b"Metadata"[..],
            b"OpenAction",
            b"AA",
            b"Names",
            b"AcroForm",
        ] {
            catalog.remove(key);
        }
    }
    let mut out = Vec::new();
    document
        .save_to(&mut out)
        .expect("invariant: a PDF is written to memory, which refuses nothing");
    Ok(out)
}

/// Record the case number and dates in `packet.yaml`, editing only their
/// lines so the lawyer's comments and order stay.
fn record_values(folder: &Path, values: &Values) -> Result<()> {
    let path = folder.join(super::MANIFEST);
    let mut text = std::fs::read_to_string(&path).unwrap_or_default();
    if let Some(case) = &values.case_number {
        let line = format!("case_number: \"{case}\"");
        text = match text
            .lines()
            .position(|line| line.starts_with("case_number:"))
        {
            Some(index) => replace_line(&text, index, &line),
            None => format!("{line}\n{text}"),
        };
    }
    for (name, date) in &values.dates {
        let entry = format!("  {name}: {}", date.format("%Y-%m-%d"));
        let lines: Vec<&str> = text.lines().collect();
        text = match lines.iter().position(|line| line.starts_with("dates:")) {
            Some(header) => {
                let existing = lines[header + 1..]
                    .iter()
                    .take_while(|line| line.starts_with("  "))
                    .position(|line| line.trim_start().starts_with(&format!("{name}:")));
                match existing {
                    Some(offset) => replace_line(&text, header + 1 + offset, &entry),
                    None => insert_line(&text, header + 1, &entry),
                }
            }
            None => format!("dates:\n{entry}\n{text}"),
        };
    }
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))?;
    Manifest::read(folder).map(|_| ())
}

fn replace_line(text: &str, index: usize, line: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines[index] = line;
    lines.join("\n") + "\n"
}

fn insert_line(text: &str, index: usize, line: &str) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.insert(index, line);
    lines.join("\n") + "\n"
}

/// `navigator project packet promote <folder> …`.
#[must_use]
pub fn run(folder: &Path, values: &Values) -> ExitCode {
    super::finish(
        "promote",
        (|| {
            let folder = super::resolve_folder(folder)?;
            let renderer = LibreOffice::find()?;
            let outcomes = promote(
                &folder,
                values,
                &renderer,
                chrono::Local::now().date_naive(),
            )?;
            if outcomes.is_empty() {
                println!("no papers in Pre-Filing/");
            }
            let mut held = 0;
            for (paper, outcome) in &outcomes {
                match outcome {
                    Outcome::Promoted { to, filled } => println!(
                        "promoted {} -> File-Ready/{} ({filled} blank(s) filled)",
                        paper.file_name(),
                        to.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    Outcome::Held { reasons } => {
                        held += 1;
                        println!("held {}:", paper.file_name());
                        for reason in reasons {
                            println!("    {reason}");
                        }
                    }
                }
            }
            Ok(crate::commands::passed(held == 0))
        })(),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_dated_word_file_renders_to_its_own_pdf_name() {
        let path = super::rendered_path(
            Path::new("/w/2026.12.10_motion-to-modify.docx"),
            Path::new("/w"),
        )
        .expect("path");
        assert_eq!(path, Path::new("/w/2026.12.10_motion-to-modify.pdf"));
    }

    use super::super::fixtures::{packet, paper_pdf};
    use super::*;

    /// Stands in for `LibreOffice`: lays the Word document's paragraphs out as
    /// PDF text, one line each, with document metadata to strip.
    struct Lines;

    impl Renderer for Lines {
        fn render(&self, docx: &Path, out_dir: &Path) -> Result<PathBuf> {
            let name = docx.file_name().unwrap().to_string_lossy().into_owned();
            let text = word::package_text(&name, &std::fs::read(docx)?)?;
            let lines: Vec<String> = text.lines().map(str::to_string).collect();
            let mut document = lopdf::Document::load_mem(&paper_pdf(&lines).bytes())?;
            let info = document.add_object(
                lopdf::dictionary! { "Author" => lopdf::Object::string_literal("someone") },
            );
            document.trailer.set("Info", info);
            let pdf = out_dir
                .join(docx.file_stem().unwrap())
                .with_extension("pdf");
            document.save(&pdf)?;
            Ok(pdf)
        }
    }

    #[test]
    fn promotion_leaves_no_blank_caption_in_file_ready() {
        let dir = packet();
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let values = Values {
            case_number: Some("00-0-00000-00".into()),
            dates: Vec::new(),
        };
        let outcomes = promote(dir.path(), &values, &Lines, today).unwrap();
        assert_eq!(outcomes.len(), 3);
        let held: Vec<&str> = outcomes
            .iter()
            .filter(|(_, outcome)| matches!(outcome, Outcome::Held { .. }))
            .map(|(paper, _)| paper.title.as_str())
            .collect();
        assert_eq!(
            held,
            vec!["declaration-of-petitioner"],
            "the unsigned paper stays"
        );
        let (_, reports) = super::super::check::check_folder(dir.path()).unwrap();
        for report in reports.iter().filter(|report| report.stage == "File-Ready") {
            assert_eq!(report.open(), 0, "{}: {:?}", report.file, report.findings);
            let findings = format!("{:?}", report.findings);
            assert!(!findings.contains("blank"), "{findings}");
        }
        let promoted = dir
            .path()
            .join("File-Ready/2026.12.10_motion-to-modify.pdf");
        let bytes = std::fs::read(&promoted).unwrap();
        assert!(lopdf::Document::load_mem(&bytes)
            .unwrap()
            .trailer
            .get(b"Info")
            .is_err());
        assert!(!dir
            .path()
            .join("Pre-Filing/2026.12.09_motion-to-modify.pdf")
            .exists());
        assert!(dir
            .path()
            .join("Pre-Filing/2026.12.09_declaration-of-petitioner.pdf")
            .exists());
        let manifest = Manifest::read(dir.path()).unwrap();
        assert_eq!(manifest.case_number(), Some("00-0-00000-00"));
        assert_eq!(
            manifest.recipients.len(),
            3,
            "the rest of the manifest stays"
        );
    }

    #[test]
    fn the_first_installed_libreoffice_is_found_and_a_fork_is_refused() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let missing = root.join("absent/soffice");
        assert!(LibreOffice::first_of(vec![missing.clone()])
            .err()
            .unwrap()
            .to_string()
            .contains("brew install --cask libreoffice"));
        let fork = crate::media_transcribe::tests::fake_tool(
            root,
            "fork-soffice",
            "echo 'Collabora Office 24.04'",
        );
        assert!(LibreOffice::first_of(vec![fork])
            .err()
            .unwrap()
            .to_string()
            .contains("not LibreOffice"));
        let real = crate::media_transcribe::tests::fake_tool(
            root,
            "soffice",
            "echo 'LibreOffice 25.8.3.2 a1b2c3'",
        );
        let found = LibreOffice::first_of(vec![missing, real.clone()]).unwrap();
        assert_eq!(found.program, real);
        let inert = root.join("notes.txt");
        std::fs::write(&inert, "not a program").unwrap();
        let error = LibreOffice::first_of(vec![inert.clone()]).err().unwrap();
        assert!(error.to_string().ends_with("notes.txt --version"));
        let error = LibreOffice { program: inert }
            .render(Path::new("/w/2026.12.10_motion.docx"), root)
            .unwrap_err();
        assert!(error.to_string().ends_with("notes.txt"), "{error:#}");
        assert!(rendered_path(Path::new("/"), root).is_err());
    }

    #[test]
    fn promotion_stamps_named_dates_and_records_them_in_the_packet() {
        let dir = packet();
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let hearing = NaiveDate::from_ymd_opt(2027, 1, 15).unwrap();
        let values = Values {
            case_number: Some("00-0-00000-00".into()),
            dates: vec![("hearing".into(), hearing)],
        };
        let outcomes = promote(dir.path(), &values, &Lines, today).unwrap();
        assert!(outcomes
            .iter()
            .any(|(_, outcome)| matches!(outcome, Outcome::Promoted { .. })));
        assert_eq!(
            Manifest::read(dir.path()).unwrap().dates["hearing"],
            hearing
        );
        // A second run finds its File-Ready copy already there and holds.
        std::fs::write(
            dir.path()
                .join("Pre-Filing/2026.12.09_motion-to-modify.pdf"),
            b"%PDF-1.4",
        )
        .unwrap();
        let again = promote(dir.path(), &values, &Lines, today).unwrap();
        assert!(again
            .iter()
            .any(|(paper, outcome)| paper.title == "motion-to-modify"
                && matches!(outcome, Outcome::Held { .. })));
    }

    #[test]
    fn the_verb_refuses_a_folder_that_is_not_a_packet() {
        let dir = tempfile::tempdir().unwrap();
        // A packet verb that cannot run exits 2, apart from a held paper.
        assert_eq!(run(dir.path(), &Values::default()), ExitCode::from(2));
    }

    /// The verb finds `soffice` on `PATH`, holds a paper whose rendering is
    /// unreadable, and reports an empty `Pre-Filing/` as nothing to promote.
    #[test]
    fn the_verb_renders_with_soffice_on_path_and_holds_an_unreadable_rendering() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_verb_renders_with_soffice_on_path_and_holds_an_unreadable_rendering"
        )) {
            return;
        }
        let bin = tempfile::tempdir().unwrap();
        crate::media_transcribe::tests::fake_tool(
            bin.path(),
            "soffice",
            r#"[ "$1" = "--version" ] && { echo 'LibreOffice 25.8.3.2'; exit 0; }
printf 'unreadable' > "$7/$(basename "$8" .docx).pdf""#,
        );
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.path().display()));
        let dir = packet();
        let values = Values {
            case_number: Some("00-0-00000-00".into()),
            dates: Vec::new(),
        };
        assert_eq!(run(dir.path(), &values), ExitCode::FAILURE);
        assert!(dir
            .path()
            .join("Pre-Filing/2026.12.09_motion-to-modify.pdf")
            .exists());
        assert_eq!(
            Manifest::read(dir.path()).unwrap().case_number(),
            Some("00-0-00000-00")
        );
        std::fs::remove_dir_all(dir.path().join("Pre-Filing")).unwrap();
        assert_eq!(run(dir.path(), &Values::default()), ExitCode::SUCCESS);
        // A new case is promoted only once the Clerk has assigned its number.
        let manifest = dir.path().join(super::super::MANIFEST);
        let recorded = String::from(
            "court: wa-clark-superior\ncase_number: 00-0-00000-00\nnew_case:\n  cover_sheet: cover.pdf\n  initiating_paper: petition.pdf\n  initial_papers: [petition]\n  service_papers: [petition]\n",
        );
        std::fs::write(&manifest, recorded).unwrap();
        assert!(Manifest::read(dir.path()).unwrap().new_case.is_some());
        assert_ne!(run(dir.path(), &Values::default()), ExitCode::SUCCESS);
    }

    #[test]
    fn a_word_file_beside_the_paper_is_its_source_before_any_draft() {
        let dir = packet();
        let papers = scan(dir.path()).unwrap();
        let paper = papers
            .iter()
            .find(|paper| paper.stage == Stage::PreFiling && paper.title == "motion-to-modify")
            .unwrap();
        assert_eq!(
            source_for(paper, &papers).unwrap(),
            dir.path()
                .join("Drafts/2026.12.09_motion-to-modify-draft-v.1.docx")
        );
        let beside = paper.path.with_extension("docx");
        std::fs::write(&beside, b"docx").unwrap();
        assert_eq!(source_for(paper, &papers).unwrap(), beside);
        assert!(sanitize(b"not a pdf").is_err());
        // A PDF without a catalog has nothing to remove from one.
        let mut bare = Vec::new();
        lopdf::Document::with_version("1.5")
            .save_to(&mut bare)
            .unwrap();
        assert!(sanitize(&bare).unwrap().starts_with(b"%PDF-1.5"));

        // Without any Word source, every paper is held and names where one goes.
        std::fs::remove_file(beside).unwrap();
        std::fs::remove_dir_all(dir.path().join("Drafts")).unwrap();
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let outcomes = promote(dir.path(), &Values::default(), &Lines, today).unwrap();
        assert!(!outcomes.is_empty());
        for (_, outcome) in outcomes {
            assert!(
                matches!(&outcome, Outcome::Held { reasons } if reasons[0].contains("no Word source")),
                "{outcome:?}"
            );
        }
        assert!(parse_date("hearing-day=2027-01-15").is_err());
    }

    #[test]
    fn only_libreoffice_itself_renders() {
        assert!(is_libreoffice("LibreOffice 25.8.3.2 a1b2c3\n"));
        assert!(!is_libreoffice("Collabora Office LibreOffice 24.04"));
        assert!(!is_libreoffice("NeoOffice 2022"));
        assert!(!is_libreoffice(""));
    }

    #[test]
    fn a_date_flag_is_a_name_and_a_day() {
        assert_eq!(
            parse_date("hearing=2027-01-15").unwrap(),
            (
                "hearing".to_string(),
                NaiveDate::from_ymd_opt(2027, 1, 15).unwrap()
            )
        );
        assert!(parse_date("hearing").is_err());
        assert!(parse_date("hearing=Jan 15").is_err());
    }

    #[test]
    fn recorded_dates_preserve_other_packet_values_and_refuse_a_different_case_number() {
        let dir = packet();
        let manifest_path = dir.path().join(super::super::MANIFEST);
        let content = std::fs::read_to_string(&manifest_path).unwrap();
        std::fs::write(
            &manifest_path,
            format!("# Synthetic filing packet\n{content}"),
        )
        .unwrap();
        let manifest = Manifest::read(dir.path()).unwrap();
        let date = |value: &str| value.parse::<NaiveDate>().unwrap();
        record_values(
            dir.path(),
            &Values {
                case_number: Some("00-0-00000-00".into()),
                dates: vec![("hearing".into(), date("2027-02-10"))],
            },
        )
        .unwrap();
        record_values(
            dir.path(),
            &Values {
                case_number: Some("00-0-00000-00".into()),
                dates: vec![
                    ("hearing".into(), date("2027-02-17")),
                    ("presentation".into(), date("2027-02-15")),
                ],
            },
        )
        .unwrap();
        let recorded = Manifest::read(dir.path()).unwrap();
        assert_eq!(recorded.case_number(), Some("00-0-00000-00"));
        assert_eq!(recorded.dates["hearing"], date("2027-02-17"));
        assert_eq!(recorded.dates["presentation"], date("2027-02-15"));
        assert_eq!(recorded.recipients, manifest.recipients);
        assert_eq!(recorded.declarant, manifest.declarant);
        let before_refusal = std::fs::read_to_string(&manifest_path).unwrap();
        assert!(before_refusal.contains("# Synthetic filing packet"));

        let refused = promote(
            dir.path(),
            &Values {
                case_number: Some("11-1-11111-11".into()),
                dates: vec![],
            },
            &Lines,
            date("2027-02-17"),
        )
        .unwrap_err();
        assert!(refused
            .to_string()
            .contains("case number is `00-0-00000-00`"));
        assert_eq!(
            std::fs::read_to_string(manifest_path).unwrap(),
            before_refusal
        );
    }

    #[test]
    fn libreoffice_conversion_requires_the_expected_output_and_a_successful_process() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let docx = root.join("synthetic-notice.docx");
        std::fs::write(&docx, super::super::fixtures::docx(&["Synthetic notice"])).unwrap();
        let program = crate::media_transcribe::tests::fake_tool(
            root,
            "soffice",
            r#"
case "$1" in -env:UserInstallation=file://*/libreoffice-profile) ;; *) exit 64 ;; esac
[ "$2 $3 $4 $5 $6" = "--headless --norestore --convert-to pdf --outdir" ] || exit 64
printf 'composed' > "$7/synthetic-notice.pdf"
"#,
        );
        let renderer = LibreOffice { program };
        let pdf = renderer.render(&docx, root).unwrap();
        assert_eq!(pdf, root.join("synthetic-notice.pdf"));
        assert_eq!(std::fs::read_to_string(&pdf).unwrap(), "composed");
        std::fs::remove_file(pdf).unwrap();
        let program = crate::media_transcribe::tests::fake_tool(root, "empty-soffice", "exit 0");
        assert!(LibreOffice { program }
            .render(&docx, root)
            .unwrap_err()
            .to_string()
            .contains("did not render"));
    }

    #[test]
    fn a_paper_whose_word_source_or_destination_is_unusable_is_held_by_path() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let held = |dir: &Path| {
            let values = Values {
                case_number: Some("00-0-00000-00".into()),
                dates: Vec::new(),
            };
            let outcomes = promote(dir, &values, &Lines, today).unwrap();
            let (_, outcome) = outcomes
                .into_iter()
                .find(|(paper, _)| paper.title == "motion-to-modify")
                .unwrap();
            format!("{outcome:?}")
        };
        let dir = packet();
        let beside = dir
            .path()
            .join("Pre-Filing/2026.12.09_motion-to-modify.docx");
        std::fs::write(&beside, b"not a Word package").unwrap();
        let reason = held(dir.path());
        assert!(reason.contains("stamp "), "{reason}");
        std::fs::remove_file(&beside).unwrap();
        let ready = dir.path().join("File-Ready");
        std::fs::create_dir_all(&ready).unwrap();
        let to = ready.join("2026.12.10_motion-to-modify.pdf");
        std::os::unix::fs::symlink(dir.path().join("gone/paper.pdf"), &to).unwrap();
        let reason = held(dir.path());
        assert!(reason.contains("write "), "{reason}");
        assert!(reason.contains("motion-to-modify.pdf"), "{reason}");
    }

    #[test]
    fn a_rendering_that_passes_its_checks_is_promoted_by_the_verb() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_rendering_that_passes_its_checks_is_promoted_by_the_verb"
        )) {
            return;
        }
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let values = Values {
            case_number: Some("00-0-00000-00".into()),
            dates: Vec::new(),
        };
        // The stand-in prints the page an earlier promotion rendered.
        let rendered = packet();
        promote(rendered.path(), &values, &Lines, today).unwrap();
        let bin = tempfile::tempdir().unwrap();
        std::fs::copy(
            rendered
                .path()
                .join("File-Ready/2026.12.10_motion-to-modify.pdf"),
            bin.path().join("page.pdf"),
        )
        .unwrap();
        crate::media_transcribe::tests::fake_tool(
            bin.path(),
            "soffice",
            r#"[ "$1" = "--version" ] && { echo 'LibreOffice 25.8.3.2'; exit 0; }
    cp "$(dirname "$0")/page.pdf" "$7/$(basename "$8" .docx).pdf""#,
        );
        std::env::set_var("PATH", format!("{}:/usr/bin:/bin", bin.path().display()));
        let dir = packet();
        for paper in std::fs::read_dir(dir.path().join("Pre-Filing")).unwrap() {
            let path = paper.unwrap().path();
            if !path.to_string_lossy().contains("motion-to-modify") {
                std::fs::remove_file(path).unwrap();
            }
        }
        assert_eq!(run(dir.path(), &values), ExitCode::SUCCESS);
        let ready = dir.path().join("File-Ready");
        let file_name = |one: std::io::Result<std::fs::DirEntry>| one.unwrap().file_name();
        let mut names = std::fs::read_dir(ready).unwrap().map(file_name);
        assert!(names.any(|name| name.to_string_lossy().ends_with("_motion-to-modify.pdf")));
    }

    /// A paper whose source, or whose own folder, cannot be used is held in
    /// place, and the packet's own dates are recorded without a case number.
    #[test]
    fn a_paper_that_cannot_be_read_or_moved_is_held() {
        use std::os::unix::fs::PermissionsExt as _;
        let today = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        let mode = |path: &Path, bits| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(bits)).unwrap();
        };
        let held = |outcomes: Vec<(Paper, Outcome)>| -> String {
            let (_, outcome) = outcomes
                .into_iter()
                .find(|(paper, _)| paper.title == "motion-to-modify")
                .unwrap();
            format!("{outcome:?}")
        };
        let dir = packet();
        let values = Values {
            case_number: Some("00-0-00000-00".into()),
            dates: Vec::new(),
        };
        let papers = scan(dir.path()).unwrap();
        let motion = papers
            .iter()
            .find(|paper| paper.title == "motion-to-modify" && paper.stage == Stage::PreFiling)
            .unwrap();
        let source = source_for(motion, &papers).unwrap();
        mode(&source, 0o000);
        let reasons = held(promote(dir.path(), &values, &Lines, today).unwrap());
        mode(&source, 0o644);
        assert!(reasons.starts_with("Held { reasons: [\"read "), "{reasons}");

        let folder = dir.path().join("Pre-Filing");
        mode(&folder, 0o555);
        let reasons = held(promote(dir.path(), &values, &Lines, today).unwrap());
        mode(&folder, 0o755);
        assert!(reasons.starts_with("Held") && reasons.contains("aside"));
        assert!(motion.path.exists());

        let hearing = NaiveDate::from_ymd_opt(2027, 1, 15).unwrap();
        let dated = Values {
            case_number: None,
            dates: vec![("hearing".into(), hearing)],
        };
        record_values(dir.path(), &dated).unwrap();
        let manifest = dir.path().join(super::super::MANIFEST);
        assert_eq!(
            Manifest::read(dir.path()).unwrap().dates["hearing"],
            hearing
        );
        mode(&manifest, 0o444);
        let error = record_values(dir.path(), &dated).unwrap_err();
        assert!(error.to_string().starts_with("write "), "{error}");
    }
}
