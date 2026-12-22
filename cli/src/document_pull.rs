//! `navigator project sync --pull`, and the open-document guard every sync
//! applies: what a plan is held back from, where a replaced local copy is
//! set aside, and the per-file summary of what the new revision changed.
//!
//! A pull only downloads. It never uploads, never deletes or refiles a live
//! document, and never overwrites local edits; each local copy it replaces
//! moves to `documents/.replaced/<UTC stamp>/` first. Every sync, pull or not,
//! leaves a document alone while an editor holds its lock file, because the
//! editor writes its old text back over the new revision on its next save.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::document_reconcile::Decision;

/// The hidden folder below `documents/` that holds replaced local copies.
/// Hidden, so no sync, check, or gate treats a copy as a document.
pub const REPLACED_DIRECTORY: &str = ".replaced";

/// Why a plan is held back from the step its decision would take, or `None`
/// when it goes ahead. `overwrites` says the step replaces local bytes.
#[must_use]
pub fn held(
    decision: Decision,
    document: &Path,
    has_local: bool,
    pull: bool,
    force_open: bool,
) -> Option<&'static str> {
    if pull {
        match decision {
            Decision::Upload => return Some("local edits kept; --pull never uploads"),
            Decision::Conflict => {
                return Some(
                    "local edits and a newer live revision; settle it with `navigator project sync --only <path>`",
                )
            }
            Decision::SoftDelete => return Some("--pull never deletes a live document"),
            _ => {}
        }
    }
    let overwrites = has_local && matches!(decision, Decision::ReplaceLocal | Decision::Conflict);
    if overwrites && !force_open && model::editor_files::open_lock_beside(document).is_some() {
        return Some("open in an editor; close it and run again, or pass --force-open");
    }
    None
}

/// Where `document` (below `root/documents/`) is set aside before a pull
/// replaces it.
#[must_use]
pub fn aside_path(root: &Path, document: &Path, stamp: &str) -> PathBuf {
    let documents = root.join(crate::document_sync::DOCUMENT_DIRECTORY);
    let relative = document.strip_prefix(&documents).unwrap_or(document);
    documents
        .join(REPLACED_DIRECTORY)
        .join(stamp)
        .join(relative)
}

/// The stamp naming one pull's folder of replaced copies.
#[must_use]
pub fn stamp_now() -> String {
    chrono::Utc::now().format("%Y%m%dT%H%M%SZ").to_string()
}

/// Copy `document` to its aside path before it is replaced, and return that
/// path.
///
/// # Errors
/// The copy cannot be made; the pull then replaces nothing.
pub fn set_aside(root: &Path, document: &Path, stamp: &str) -> Result<PathBuf> {
    let aside = aside_path(root, document, stamp);
    if let Some(parent) = aside.parent() {
        std::fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    std::fs::copy(document, &aside)
        .with_context(|| format!("set aside {} at {}", document.display(), aside.display()))?;
    Ok(aside)
}

/// One line saying what the new revision at `current` changed against the
/// copy set aside at `previous`: lines added and removed for a Word
/// document, PDF, or text file, and sizes otherwise.
#[must_use]
pub fn diff_summary(label: &str, previous: &Path, current: &Path) -> String {
    if let (Some(old), Some(new)) = (text_of(previous), text_of(current)) {
        let (added, removed) = line_changes(&old, &new);
        format!(
            "  {label}: +{added} -{removed} line(s); previous copy at {}",
            previous.display()
        )
    } else {
        let size = |path: &Path| std::fs::metadata(path).map_or(0, |meta| meta.len());
        format!(
            "  {label}: {} -> {} bytes; previous copy at {}",
            size(previous),
            size(current),
            previous.display()
        )
    }
}

/// The lines `new` adds and `old` loses, counted as multisets so a moved
/// line counts as neither.
#[must_use]
pub fn line_changes(old: &str, new: &str) -> (usize, usize) {
    use std::collections::BTreeMap;
    let mut counts: BTreeMap<&str, i64> = BTreeMap::new();
    for line in old.lines().map(str::trim).filter(|line| !line.is_empty()) {
        *counts.entry(line).or_default() -= 1;
    }
    for line in new.lines().map(str::trim).filter(|line| !line.is_empty()) {
        *counts.entry(line).or_default() += 1;
    }
    counts.values().fold((0, 0), |(added, removed), count| {
        let magnitude = usize::try_from(count.unsigned_abs()).unwrap_or(usize::MAX);
        if *count > 0 {
            (added + magnitude, removed)
        } else {
            (added, removed + magnitude)
        }
    })
}

/// A document's text, when its kind has text to compare.
fn text_of(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())?;
    match extension.as_str() {
        "docx" => word::package_text(&name, &bytes).ok(),
        "pdf" => std::panic::catch_unwind(|| pdf_extract::extract_text_from_mem(&bytes))
            .ok()?
            .ok(),
        "md" | "txt" | "yaml" | "yml" | "csv" => String::from_utf8(bytes).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pull_holds_back_every_write_to_the_site_and_every_local_edit() {
        let path = Path::new("documents/a.docx");
        assert!(held(Decision::Upload, path, true, true, false).is_some());
        assert!(held(Decision::Conflict, path, true, true, false).is_some());
        assert!(held(Decision::SoftDelete, path, false, true, false).is_some());
        assert_eq!(held(Decision::ReplaceLocal, path, true, true, false), None);
        assert_eq!(held(Decision::Download, path, false, true, false), None);
        assert_eq!(held(Decision::Upload, path, true, false, false), None);
    }

    #[test]
    fn an_open_document_is_never_overwritten_without_force_open() {
        let dir = tempfile::tempdir().unwrap();
        let document = dir.path().join("a.docx");
        std::fs::write(&document, b"old").unwrap();
        assert_eq!(
            held(Decision::ReplaceLocal, &document, true, false, false),
            None
        );
        std::fs::write(dir.path().join("~$a.docx"), b"lock").unwrap();
        let reason = held(Decision::ReplaceLocal, &document, true, false, false).unwrap();
        assert!(reason.contains("open in an editor"));
        assert!(held(Decision::ReplaceLocal, &document, true, true, false).is_some());
        assert_eq!(
            held(Decision::ReplaceLocal, &document, true, false, true),
            None
        );
        // Fetching a missing copy replaces nothing, so the lock is no bar.
        assert_eq!(
            held(Decision::Download, &document, false, false, false),
            None
        );
    }

    #[test]
    fn a_replaced_copy_is_set_aside_under_a_hidden_stamped_folder() {
        let root = tempfile::tempdir().unwrap();
        let document = root.path().join("documents/Work Product/memo.md");
        std::fs::create_dir_all(document.parent().unwrap()).unwrap();
        std::fs::write(&document, "one\ntwo\n").unwrap();
        let aside = set_aside(root.path(), &document, "20261210T000000Z").unwrap();
        assert_eq!(
            aside,
            root.path()
                .join("documents/.replaced/20261210T000000Z/Work Product/memo.md")
        );
        assert!(model::editor_files::path_has_editor_artifact(
            aside.strip_prefix(root.path().join("documents")).unwrap()
        ));
        std::fs::write(&document, "one\nthree\nfour\n").unwrap();
        let line = diff_summary("memo.md", &aside, &document);
        assert!(line.contains("+2 -1 line(s)"), "{line}");
    }

    #[test]
    fn moved_lines_are_neither_added_nor_removed() {
        assert_eq!(line_changes("a\nb\nc", "c\na\nb"), (0, 0));
        assert_eq!(line_changes("a\nb", "a\nb\nb"), (1, 0));
    }

    #[test]
    fn a_copy_that_cannot_be_set_aside_names_the_path() {
        let root = tempfile::tempdir().unwrap();
        let gone = root.path().join("documents/gone.pdf");
        let error = super::set_aside(root.path(), &gone, "stamp").unwrap_err();
        assert!(error.to_string().contains("gone.pdf"), "{error}");
        let file = root.path().join("file");
        std::fs::write(&file, b"plain").unwrap();
        let error = super::set_aside(&file, &file.join("documents/a.pdf"), "stamp").unwrap_err();
        assert!(error.to_string().starts_with("create "), "{error}");
        let image = root.path().join("photo.png");
        std::fs::write(&image, b"png").unwrap();
        assert_eq!(super::text_of(&image), None);
    }
}
