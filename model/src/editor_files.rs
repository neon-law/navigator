//! Files an editor or an operating system writes beside a document, which are
//! never documents themselves: Office and `LibreOffice` lock files, temporary
//! saves, unfinished downloads, and folder metadata.
//!
//! Every surface that lists, uploads, imports, or points at a document asks
//! [`classify`] (or [`is_editor_artifact`]) first, so a 162-byte `~$` owner
//! file is never planned, uploaded, or given a pointer, wherever it appears.

use std::path::{Component, Path, PathBuf};

/// Why a file name is not a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorArtifact {
    /// `~$…`: the owner file Word, Excel, or `PowerPoint` writes while a
    /// document is open.
    OfficeOwner,
    /// `.~lock.…#`: the lock file `LibreOffice` writes while a document is open.
    LibreOfficeLock,
    /// `*.tmp`: an editor's temporary save.
    TemporarySave,
    /// `*.crdownload`, `*.part`, `*.partial`, `*.download`: an unfinished
    /// browser download.
    PartialDownload,
    /// `.DS_Store`, `._*`, `Thumbs.db`, `desktop.ini`, and any other hidden
    /// file: folder metadata and resource forks.
    SystemMetadata,
}

impl EditorArtifact {
    /// The rule, as an error or a skip notice names it.
    #[must_use]
    pub fn rule(self) -> &'static str {
        match self {
            Self::OfficeOwner => "an Office lock file (`~$*`) is never a document",
            Self::LibreOfficeLock => "a LibreOffice lock file (`.~lock.*#`) is never a document",
            Self::TemporarySave => "an editor's temporary save (`*.tmp`) is never a document",
            Self::PartialDownload => "an unfinished download is never a document",
            Self::SystemMetadata => {
                "folder metadata (`.DS_Store`, `._*`, `Thumbs.db`, `desktop.ini`, hidden files) is never a document"
            }
        }
    }
}

/// Why `name` (a bare file name, not a path) is not a document, or `None`
/// when it may be one.
#[must_use]
pub fn classify(name: &str) -> Option<EditorArtifact> {
    let lower = name.to_ascii_lowercase();
    if name.starts_with("~$") {
        return Some(EditorArtifact::OfficeOwner);
    }
    if lower.starts_with(".~lock.") {
        return Some(EditorArtifact::LibreOfficeLock);
    }
    if std::path::Path::new(&lower)
        .extension()
        .is_some_and(|ext| ext == "tmp")
    {
        return Some(EditorArtifact::TemporarySave);
    }
    if [".crdownload", ".part", ".partial", ".download"]
        .iter()
        .any(|suffix| lower.ends_with(suffix))
    {
        return Some(EditorArtifact::PartialDownload);
    }
    if name.starts_with('.') || ["thumbs.db", "desktop.ini"].contains(&lower.as_str()) {
        return Some(EditorArtifact::SystemMetadata);
    }
    None
}

/// Whether `name` is an editor or system file rather than a document.
#[must_use]
pub fn is_editor_artifact(name: &str) -> bool {
    classify(name).is_some()
}

/// Whether any component of `relative` is an editor or system file or a
/// hidden folder, so nothing below `.replaced/` or `.Trashes/` is a document.
#[must_use]
pub fn path_has_editor_artifact(relative: &Path) -> bool {
    relative.components().any(|component| match component {
        Component::Normal(part) => is_editor_artifact(&part.to_string_lossy()),
        _ => false,
    })
}

/// The lock file an editor holds beside `document` while it is open, when
/// one is there. Word names its owner file `~$` plus the name, dropping the
/// first two characters of a longer name; `LibreOffice` writes
/// `.~lock.<name>#`.
#[must_use]
pub fn open_lock_beside(document: &Path) -> Option<PathBuf> {
    let directory = document.parent()?;
    let name = document.file_name()?.to_str()?;
    let mut candidates = vec![format!("~${name}"), format!(".~lock.{name}#")];
    if let Some((offset, _)) = name.char_indices().nth(2) {
        candidates.push(format!("~${}", &name[offset..]));
    }
    candidates
        .into_iter()
        .map(|candidate| directory.join(candidate))
        .find(|path| path.is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_editor_and_system_file_is_classified() {
        for (name, expected) in [
            ("~$a.docx", EditorArtifact::OfficeOwner),
            ("~$udget.xlsx", EditorArtifact::OfficeOwner),
            ("~$eck.pptx", EditorArtifact::OfficeOwner),
            (".~lock.motion.docx#", EditorArtifact::LibreOfficeLock),
            ("~WRL0001.tmp", EditorArtifact::TemporarySave),
            ("motion.docx.crdownload", EditorArtifact::PartialDownload),
            (".DS_Store", EditorArtifact::SystemMetadata),
            ("._motion.pdf", EditorArtifact::SystemMetadata),
            ("Thumbs.db", EditorArtifact::SystemMetadata),
            ("desktop.ini", EditorArtifact::SystemMetadata),
        ] {
            assert_eq!(classify(name), Some(expected), "{name}");
        }
        for name in [
            "2026.12.01_motion.docx",
            "a.docx",
            "tmp-notes.pdf",
            "$100 receipt.pdf",
        ] {
            assert_eq!(classify(name), None, "{name}");
        }
    }

    #[test]
    fn a_hidden_folder_hides_everything_below_it() {
        assert!(path_has_editor_artifact(Path::new(".replaced/2026/a.pdf")));
        assert!(path_has_editor_artifact(Path::new("Work Product/~$a.docx")));
        assert!(!path_has_editor_artifact(Path::new("Work Product/a.docx")));
    }

    #[test]
    fn the_lock_beside_an_open_document_is_found_in_each_naming() {
        let dir = tempfile::tempdir().unwrap();
        let short = dir.path().join("a.docx");
        let long = dir.path().join("2026.12.01_motion.docx");
        let odt = dir.path().join("brief.odt");
        for path in [&short, &long, &odt] {
            std::fs::write(path, b"x").unwrap();
        }
        assert_eq!(open_lock_beside(&short), None);
        std::fs::write(dir.path().join("~$a.docx"), b"lock").unwrap();
        std::fs::write(dir.path().join("~$26.12.01_motion.docx"), b"lock").unwrap();
        std::fs::write(dir.path().join(".~lock.brief.odt#"), b"lock").unwrap();
        assert_eq!(open_lock_beside(&short), Some(dir.path().join("~$a.docx")));
        assert_eq!(
            open_lock_beside(&long),
            Some(dir.path().join("~$26.12.01_motion.docx"))
        );
        assert_eq!(
            open_lock_beside(&odt),
            Some(dir.path().join(".~lock.brief.odt#"))
        );
    }

    #[test]
    fn each_artifact_names_the_rule_that_excludes_it() {
        for (name, rule) in [
            ("~$a.docx", "Office lock file"),
            (".~lock.a.odt#", "LibreOffice lock file"),
            ("a.tmp", "temporary save"),
            ("a.pdf.crdownload", "unfinished download"),
            (".DS_Store", "folder metadata"),
        ] {
            let found = classify(name).map(EditorArtifact::rule);
            assert!(found.is_some_and(|text| text.contains(rule)));
        }
        assert!(!path_has_editor_artifact(Path::new(
            "../Work Product/a.docx"
        )));
    }
}
