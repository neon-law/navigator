//! A [Filing Packet](../../../../docs/glossary/filing-packet.md): one Court
//! Paper Folder and the `packet.yaml` beside its subfolders, read by
//! `navigator project packet {check,promote,serve,view}`.
//!
//! The manifest names the court profile, the case number once assigned, the
//! hearing and presentation dates, and each recipient with the papers they
//! receive. It sits under the Git-ignored `documents/`, beside the papers,
//! because recipients' addresses are matter facts that never enter Git.

pub mod check;
pub mod clark;
mod inspect;
pub mod profile;
pub mod promote;
pub mod serve;
pub mod view;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

/// The manifest's file name inside a Court Paper Folder.
pub const MANIFEST: &str = "packet.yaml";

/// `packet.yaml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// The court profile key, such as `wa-clark-superior`; `generic` when
    /// absent. `navigator project packet check --help` lists them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub court: Option<String>,
    /// The case number, once the Clerk assigns one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_number: Option<String>,
    /// Named dates, such as `hearing` and `presentation`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dates: BTreeMap<String, NaiveDate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recipients: Vec<Recipient>,
    /// Who signs the declaration of service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declarant: Option<Declarant>,
    /// Evidence for opening and serving a new Clark County Superior Court case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_case: Option<clark::NewCase>,
}

/// One recipient of service. A recipient served at two addresses is listed
/// twice under the same name; `packet serve` flags the pair.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipient {
    pub name: String,
    /// `opposing_counsel`, `party`, `guardian_ad_litem`, …
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// The party the recipient appears for, when counsel of record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counsel_for: Option<String>,
    /// A `navigator project service add --method` value.
    pub method: model::project_service::ServiceMethod,
    pub address: String,
    /// The paper titles this recipient receives; every packet paper when
    /// empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub papers: Vec<String>,
}

/// The declarant block of the declaration of service.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Declarant {
    pub name: String,
    pub business_address: String,
    /// `Vancouver, Washington`.
    pub executed_at: String,
}

impl Manifest {
    /// The manifest beside `folder`'s subfolders, or an empty one when the
    /// folder has none yet.
    pub fn read(folder: &Path) -> Result<Self> {
        let path = folder.join(MANIFEST);
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self::default())
            }
            Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
        };
        let manifest: Self =
            serde_yaml::from_str(&raw).with_context(|| format!("parse {}", path.display()))?;
        manifest
            .validate()
            .with_context(|| format!("{}", path.display()))?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<()> {
        for recipient in &self.recipients {
            if recipient.name.trim().is_empty() || recipient.address.trim().is_empty() {
                return Err(anyhow!("every recipient needs a name and an address"));
            }
        }
        profile::Profile::named(self.court.as_deref())?;
        if let Some(case) = &self.new_case {
            case.validate(self)?;
        }
        Ok(())
    }

    pub(super) fn new_case(&self) -> Result<&clark::NewCase> {
        self.new_case
            .as_ref()
            .context("add new_case to packet.yaml")
    }

    /// The case number, when one is recorded.
    #[must_use]
    pub fn case_number(&self) -> Option<&str> {
        self.case_number
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
}

/// Where a paper sits in its Court Paper Folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Stage {
    Drafts,
    PreFiling,
    Exhibits,
    FileReady,
}

impl Stage {
    pub const ALL: [Self; 4] = [
        Self::Drafts,
        Self::PreFiling,
        Self::Exhibits,
        Self::FileReady,
    ];

    /// The subfolder the stage names.
    #[must_use]
    pub fn folder(self) -> &'static str {
        match self {
            Self::Drafts => "Drafts",
            Self::PreFiling => "Pre-Filing",
            Self::Exhibits => "Exhibits",
            Self::FileReady => "File-Ready",
        }
    }

    /// Whether the stage holds papers that are filed and served.
    #[must_use]
    pub fn is_filed(self) -> bool {
        matches!(self, Self::PreFiling | Self::FileReady)
    }
}

/// One file in a Court Paper Folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paper {
    pub path: PathBuf,
    pub stage: Stage,
    /// The kebab title: the file name without its date, draft version, and
    /// extension. A paper keeps its title from draft to File-Ready.
    pub title: String,
}

impl Paper {
    #[must_use]
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn is_pdf(&self) -> bool {
        has_extension(&self.path, "pdf")
    }

    /// Whether the paper is an order, which a judicial officer signs.
    #[must_use]
    pub fn is_order(&self) -> bool {
        self.title.split('-').any(|word| word == "order")
    }
}

/// The title a file name carries: `2026.12.01_motion-to-compel-draft-v.3.docx`
/// is `motion-to-compel`.
#[must_use]
pub fn title_of(file_name: &str) -> String {
    let stem = file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem);
    let stem = match stem.split_once('_') {
        Some((date, rest))
            if date.len() == 10 && NaiveDate::parse_from_str(date, "%Y.%m.%d").is_ok() =>
        {
            rest
        }
        _ => stem,
    };
    let stem = stem.rfind("-draft-v.").map_or(stem, |at| &stem[..at]);
    stem.to_string()
}

/// Every paper in `folder`, by stage and then by name. Editor lock files and
/// folder metadata are never papers.
pub fn scan(folder: &Path) -> Result<Vec<Paper>> {
    let mut papers = Vec::new();
    for stage in Stage::ALL {
        let directory = folder.join(stage.folder());
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(error).with_context(|| format!("list {}", directory.display()))
            }
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry.with_context(|| format!("list {}", directory.display()))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !entry.file_type()?.is_file() || model::editor_files::is_editor_artifact(&name) {
                continue;
            }
            found.push(Paper {
                path: entry.path(),
                stage,
                title: title_of(&name),
            });
        }
        found.sort_by(|a, b| a.path.cmp(&b.path));
        papers.extend(found);
    }
    Ok(papers)
}

/// The papers that are filed and served: the PDFs in `Pre-Filing/` and
/// `File-Ready/`.
#[must_use]
pub fn filed_papers(papers: &[Paper]) -> Vec<&Paper> {
    papers
        .iter()
        .filter(|paper| paper.stage.is_filed() && paper.is_pdf())
        .collect()
}

/// `folder` as a Court Paper Folder: a directory holding a manifest or at
/// least one stage subfolder.
pub fn resolve_folder(folder: &Path) -> Result<PathBuf> {
    let folder = folder
        .canonicalize()
        .with_context(|| format!("open {}", folder.display()))?;
    let is_packet = folder.join(MANIFEST).is_file()
        || Stage::ALL
            .iter()
            .any(|stage| folder.join(stage.folder()).is_dir());
    if !is_packet {
        return Err(anyhow!(
            "{} is not a Court Paper Folder: it holds no {MANIFEST} and none of {}",
            folder.display(),
            Stage::ALL
                .map(|stage| format!("{}/", stage.folder()))
                .join(", ")
        ));
    }
    Ok(folder)
}

pub(crate) fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .is_some_and(|found| found.to_string_lossy().eq_ignore_ascii_case(extension))
}

/// Report a verb's error the way every `project` verb does.
pub(crate) fn finish(verb: &str, result: Result<std::process::ExitCode>) -> std::process::ExitCode {
    result.unwrap_or_else(|error| {
        eprintln!("navigator project packet {verb}: {error:#}");
        std::process::ExitCode::from(2)
    })
}

#[cfg(test)]
pub(crate) mod fixtures;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_survives_from_draft_to_file_ready() {
        assert_eq!(
            title_of("2026.12.01_motion-to-compel-draft-v.3.docx"),
            "motion-to-compel"
        );
        assert_eq!(
            title_of("2026.12.09_motion-to-compel.pdf"),
            "motion-to-compel"
        );
        assert_eq!(title_of("notes.md"), "notes");
    }

    #[test]
    fn a_manifest_rejects_an_unknown_method_and_an_unknown_court() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(MANIFEST),
            "recipients:\n  - name: Counsel\n    method: fax\n    address: x\n",
        )
        .unwrap();
        assert!(Manifest::read(dir.path()).is_err());
        std::fs::write(dir.path().join(MANIFEST), "court: moon-district\n").unwrap();
        assert!(Manifest::read(dir.path()).is_err());
        std::fs::remove_file(dir.path().join(MANIFEST)).unwrap();
        assert_eq!(Manifest::read(dir.path()).unwrap(), Manifest::default());
    }

    #[test]
    fn the_scan_lists_papers_by_stage_and_never_a_lock_file() {
        let dir = tempfile::tempdir().unwrap();
        for path in [
            "Drafts/2026.12.01_motion-draft-v.1.docx",
            "Drafts/~$26.12.01_motion-draft-v.1.docx",
            "Pre-Filing/2026.12.01_motion.pdf",
            "File-Ready/2026.12.01_declaration.pdf",
            "File-Ready/.DS_Store",
        ] {
            let target = dir.path().join(path);
            std::fs::create_dir_all(target.parent().unwrap()).unwrap();
            std::fs::write(target, b"x").unwrap();
        }
        let papers = scan(dir.path()).unwrap();
        let listed: Vec<(Stage, &str)> = papers
            .iter()
            .map(|paper| (paper.stage, paper.title.as_str()))
            .collect();
        assert_eq!(
            listed,
            vec![
                (Stage::Drafts, "motion"),
                (Stage::PreFiling, "motion"),
                (Stage::FileReady, "declaration"),
            ]
        );
        assert_eq!(filed_papers(&papers).len(), 2);
    }

    #[test]
    fn a_blocked_manifest_a_blank_recipient_and_a_file_for_a_stage_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let manifest = dir.path().join(MANIFEST);
        std::fs::create_dir(&manifest).unwrap();
        let error = Manifest::read(dir.path()).unwrap_err().to_string();
        assert!(
            error.contains(&format!("read {}", manifest.display())),
            "{error}"
        );
        std::fs::remove_dir(&manifest).unwrap();
        let blank = "recipients:\n  - name: ' '\n    method: mail\n    address: 1 Example Street\n";
        std::fs::write(&manifest, blank).unwrap();
        let error = format!("{:#}", Manifest::read(dir.path()).unwrap_err());
        assert!(error.contains("needs a name and an address"), "{error}");
        let stage = dir.path().join(Stage::ALL[0].folder());
        std::fs::write(&stage, b"a file").unwrap();
        let error = scan(dir.path()).unwrap_err().to_string();
        assert!(
            error.contains(&format!("list {}", stage.display())),
            "{error}"
        );
    }
}
