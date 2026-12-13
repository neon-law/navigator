//! Following a document the owner moved or renamed in the checkout.
//!
//! A Project's folders are the owner's (Waleed, 2026-12-11): a litigation
//! matter may get a subfolder named for that case, and a Project that is no
//! case at all lays out whatever folders it needs. When the owner moves a
//! file to a new folder or name in Finder, `project sync` must not put it
//! back. A document whose bytes are gone from where its pointer places them,
//! with exactly the same bytes now at one new path below `documents/` that
//! no pointer claims, was moved: sync moves the live document (its slug and
//! folder) and its pointer to match, and the bytes stay where the owner put
//! them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use model::document_pointers::DocumentPointer;
use uuid::Uuid;

use crate::document_deletion::RemovedPointers;
use crate::document_layout::{document_path, recorded_folder};
use crate::document_sync::{
    pointer_path_for_slug, read_pointer, slash_path, slug_for_pointer, DocumentScope,
    DOCUMENT_DIRECTORY,
};

/// One document the owner moved in the checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalMove {
    pub asset_id: Uuid,
    /// The pointer the document had, relative to the checkout.
    pub from_pointer: PathBuf,
    pub from_slug: String,
    /// Where the bytes sit now, below `documents/`.
    pub to_relative: PathBuf,
    pub to_slug: String,
    /// The pointer the document takes at its new place.
    pub pointer: DocumentPointer,
}

impl LocalMove {
    /// `documents/<old>` → `documents/<new>`, for messages.
    #[must_use]
    pub fn describe(&self, root: &Path, old: &Path) -> String {
        let old = old
            .strip_prefix(root)
            .ok()
            .and_then(|relative| slash_path(relative).ok())
            .unwrap_or_else(|| self.from_slug.clone());
        let new = slash_path(&self.to_relative).unwrap_or_else(|_| self.to_slug.clone());
        format!("{old} -> {DOCUMENT_DIRECTORY}/{new}")
    }
}

/// Every document the owner moved, paired with where its bytes were.
///
/// A pairing needs the same bytes on both sides and nothing else sharing
/// them: one missing document and one unclaimed file. Anything ambiguous is
/// left to the rest of sync, which never files duplicate bytes as a second
/// document on an unscoped run.
pub fn local_moves(
    root: &Path,
    removed: &RemovedPointers,
    scope: &DocumentScope,
) -> Result<Vec<(LocalMove, PathBuf)>> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    if !documents.is_dir() {
        return Ok(Vec::new());
    }
    let mut claimed = BTreeSet::new();
    let mut missing: BTreeMap<String, Vec<(PathBuf, String, DocumentPointer, PathBuf)>> =
        BTreeMap::new();
    for pointer_path in crate::document_read::discover_pointers(root)? {
        let Some(slug) = slug_for_pointer(&pointer_path) else {
            continue;
        };
        let Some(pointer) = read_pointer(&root.join(&pointer_path))? else {
            continue;
        };
        let expected = document_path(root, &slug, &pointer);
        claimed.insert(expected.clone());
        let slug_text = slash_path(&slug)?;
        if expected.exists()
            || pointer.checkout_path.is_some()
            || pointer.authority_id.is_some()
            || crate::document_layout::is_sibling(&slug)
            || slug.starts_with(crate::document_layout::MAIL_DIRECTORY)
            || removed.last_removal(&slug_text).is_some()
        {
            continue;
        }
        missing
            .entry(pointer.current_version.sha256.clone())
            .or_default()
            .push((pointer_path, slug_text, pointer, expected));
    }
    if missing.is_empty() {
        return Ok(Vec::new());
    }
    let mut found: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for path in crate::document_sync::discover(&documents)? {
        if claimed.contains(&path) {
            continue;
        }
        let Ok(relative) = path.strip_prefix(&documents) else {
            continue;
        };
        if relative.starts_with(crate::document_layout::MAIL_DIRECTORY)
            || crate::document_layout::is_sibling(relative)
            || crate::document_layout::is_case_timeline(relative)
            || crate::document_sync::authority_capture_folder(relative).is_some()
        {
            continue;
        }
        let bytes = std::fs::read(&path).with_context(|| format!("read {}", path.display()))?;
        let sha = model::documents::sha256_hex(&bytes);
        if missing.contains_key(&sha) {
            found.entry(sha).or_default().push(relative.to_path_buf());
        }
    }
    let mut moves = Vec::new();
    for (sha, paths) in found {
        let ([relative], Some([(from_pointer, from_slug, pointer, old)])) =
            (paths.as_slice(), missing.get(&sha).map(Vec::as_slice))
        else {
            continue;
        };
        let Some(planned) = planned_move(root, relative, from_pointer, from_slug, pointer)? else {
            continue;
        };
        if scope.includes(Path::new(&planned.to_slug)) || scope.includes(Path::new(from_slug)) {
            moves.push((planned, old.clone()));
        }
    }
    Ok(moves)
}

/// The move that puts the document `pointer` describes at `relative`, or
/// `None` when no slug and folder place its bytes exactly there (a file left
/// at the top of `documents/`, which names no folder).
fn planned_move(
    root: &Path,
    relative: &Path,
    from_pointer: &Path,
    from_slug: &str,
    pointer: &DocumentPointer,
) -> Result<Option<LocalMove>> {
    let (to_slug, folder) = crate::document_layout::slug_of_bytes(relative);
    let Some(folder) = folder else {
        return Ok(None);
    };
    let mut moved = pointer.clone();
    moved.folder = recorded_folder(&moved.kind, folder);
    let to_slug = slash_path(&to_slug)?;
    if document_path(root, Path::new(&to_slug), &moved)
        != root.join(DOCUMENT_DIRECTORY).join(relative)
    {
        return Ok(None);
    }
    Ok(Some(LocalMove {
        asset_id: pointer.current_version.asset_id,
        from_pointer: from_pointer.to_path_buf(),
        from_slug: from_slug.to_string(),
        to_relative: relative.to_path_buf(),
        to_slug,
        pointer: moved,
    }))
}

/// Move the live document and its pointer to where the owner put its bytes.
/// The bytes are not touched. The live slug moves first; if the pointer
/// cannot follow, the live slug is moved back.
pub async fn follow(
    root: &Path,
    client: &crate::remote::DocumentClient,
    planned: &LocalMove,
) -> Result<PathBuf> {
    let target = pointer_path_for_slug(root, Path::new(&planned.to_slug));
    let source = root.join(&planned.from_pointer);
    if target != source && target.exists() {
        return Err(anyhow!(
            "{} already exists; the move was not followed",
            target.strip_prefix(root).unwrap_or(&target).display()
        ));
    }
    if planned.to_slug != planned.from_slug {
        let moved = client
            .reslug(planned.asset_id, &planned.to_slug, false)
            .await?;
        if moved["slug"].as_str() != Some(planned.to_slug.as_str()) {
            return Err(anyhow!(
                "the live document did not move to {}; run `navigator project gate --check`",
                planned.to_slug
            ));
        }
    }
    let written = (|| -> Result<()> {
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("create {}", parent.display()))?;
        }
        crate::document_sync::write_pointer_atomically(&target, &planned.pointer.to_yaml()?)?;
        if target != source {
            std::fs::remove_file(&source)
                .with_context(|| format!("remove {}", source.display()))?;
        }
        Ok(())
    })();
    if let Err(error) = written {
        if planned.to_slug != planned.from_slug {
            if let Err(rollback) = client
                .reslug(planned.asset_id, &planned.from_slug, false)
                .await
            {
                return Err(error.context(format!(
                    "the pointer could not follow the move and the live document could not be moved back: {rollback:#}"
                )));
            }
        }
        return Err(error
            .context("the pointer could not follow the move; the live document was moved back"));
    }
    client
        .set_folder(
            planned.asset_id,
            planned
                .pointer
                .folder
                .as_ref()
                .map(model::document_pointers::Folder::as_str),
        )
        .await?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pointer(kind: &str, sha: &str) -> DocumentPointer {
        DocumentPointer::from_yaml(&format!(
            "kind: {kind}\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {sha}\n  size_bytes: 5\n",
            Uuid::from_u128(1)
        ))
        .unwrap()
    }

    fn write(root: &Path, relative: &str, bytes: &[u8]) {
        let path = root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// A file moved into a case's own subfolder below a standard folder, and
    /// a file moved into one of the Project's own folders, are both followed:
    /// the pointer moves to where the bytes now sit.
    #[test]
    fn a_moved_file_is_followed_to_its_new_folder() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let bytes = b"draft";
        let sha = model::documents::sha256_hex(bytes);
        write(
            root,
            "blobs/memo.docx.yaml",
            &pointer("memo", &sha).to_yaml().unwrap().into_bytes(),
        );
        write(
            root,
            "documents/Work Product/Research (Work Product)/Statute of Limitations/memo.docx",
            bytes,
        );
        let moves =
            local_moves(root, &RemovedPointers::default(), &DocumentScope::default()).unwrap();
        assert_eq!(moves.len(), 1);
        let (planned, old) = &moves[0];
        assert_eq!(planned.from_slug, "memo.docx");
        assert_eq!(planned.to_slug, "Statute of Limitations/memo.docx");
        assert_eq!(planned.pointer.folder, None, "memos default to that folder");
        assert!(old.ends_with("Work Product/Research (Work Product)/memo.docx"));

        let other = tempfile::tempdir().unwrap();
        let other = other.path();
        write(
            other,
            "blobs/notes.pdf.yaml",
            &pointer("unclassified", &sha)
                .to_yaml()
                .unwrap()
                .into_bytes(),
        );
        write(other, "documents/Licenses and Renewals/notes.pdf", bytes);
        let moves = local_moves(
            other,
            &RemovedPointers::default(),
            &DocumentScope::default(),
        )
        .unwrap();
        assert_eq!(moves.len(), 1);
        let planned = &moves[0].0;
        assert_eq!(planned.to_slug, "Licenses and Renewals/notes.pdf");
        assert_eq!(
            planned
                .pointer
                .folder
                .as_ref()
                .map(model::document_pointers::Folder::as_str),
            Some("Licenses and Renewals")
        );
    }

    /// Bytes still where the pointer places them, two candidate copies, or a
    /// file at the top of `documents/` are never treated as a move.
    #[test]
    fn nothing_ambiguous_is_followed() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let bytes = b"draft";
        let sha = model::documents::sha256_hex(bytes);
        write(
            root,
            "blobs/notes.pdf.yaml",
            &pointer("unclassified", &sha)
                .to_yaml()
                .unwrap()
                .into_bytes(),
        );
        write(root, "documents/notes.pdf", bytes);
        assert!(
            local_moves(root, &RemovedPointers::default(), &DocumentScope::default())
                .unwrap()
                .is_empty(),
            "a file at the top names no folder"
        );
        write(root, "documents/A/notes.pdf", bytes);
        write(root, "documents/B/notes.pdf", bytes);
        assert!(
            local_moves(root, &RemovedPointers::default(), &DocumentScope::default())
                .unwrap()
                .is_empty(),
            "two copies are ambiguous"
        );
        write(root, "documents/Work Product/notes.pdf", bytes);
        assert!(
            local_moves(root, &RemovedPointers::default(), &DocumentScope::default())
                .unwrap()
                .is_empty(),
            "bytes where the pointer places them were not moved"
        );
    }
}
