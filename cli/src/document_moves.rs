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

use anyhow::{anyhow, Result};
use model::document_pointers::DocumentPointer;
use uuid::Uuid;

use crate::document_deletion::RemovedPointers;
use crate::document_layout::{document_path, recorded_folder};
use crate::document_sync::{
    committed_pointers, pointer_path_for_slug, slash_path, CommittedPointer, DocumentScope,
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
    for CommittedPointer {
        relative: pointer_path,
        slug,
        pointer,
    } in committed_pointers(root, |_| true)?
    {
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
        let relative = crate::files::below(&path, &documents)?;
        if relative.starts_with(crate::document_layout::MAIL_DIRECTORY)
            || crate::document_layout::is_sibling(relative)
            || crate::document_layout::is_case_timeline(relative)
            || crate::document_sync::authority_capture_folder(relative).is_some()
        {
            continue;
        }
        let bytes = crate::files::read(&path)?;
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
        crate::document_sync::write_pointer_atomically(&target, &planned.pointer.to_yaml()?)?;
        if target != source {
            crate::files::remove_file(&source)?;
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

    fn moved_memo(root: &Path, to_slug: &str) -> LocalMove {
        let mut pointer = pointer("memo", &"a".repeat(64));
        pointer.folder = Some(model::document_pointers::Folder::parse("Case Notes").unwrap());
        write(
            root,
            "blobs/memo.docx.yaml",
            pointer.to_yaml().unwrap().as_bytes(),
        );
        LocalMove {
            asset_id: Uuid::from_u128(1),
            from_pointer: PathBuf::from("blobs/memo.docx.yaml"),
            from_slug: "memo.docx".into(),
            to_relative: PathBuf::from(format!("Case Notes/{to_slug}")),
            to_slug: to_slug.into(),
            pointer,
        }
    }

    async fn deployment(moved_slug: &str, rollback_status: u16) -> wiremock::MockServer {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let route = format!(
            "/app/api/projects/{}/documents/{}",
            Uuid::from_u128(9),
            Uuid::from_u128(1)
        );
        Mock::given(method("PATCH"))
            .and(path(route.clone()))
            .and(body_partial_json(serde_json::json!({"slug": "memo.docx"})))
            .respond_with(
                ResponseTemplate::new(rollback_status)
                    .set_body_json(serde_json::json!({"slug": "memo.docx"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(route.clone()))
            .and(body_partial_json(serde_json::json!({"reslug": true})))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"slug": moved_slug})),
            )
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(route))
            .and(body_partial_json(
                serde_json::json!({"folder": "Case Notes"}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        server
    }

    fn client(server: &wiremock::MockServer) -> crate::remote::DocumentClient {
        crate::remote::DocumentClient::for_check_tests(server.uri(), Uuid::from_u128(9))
    }

    #[tokio::test]
    async fn following_a_move_reslugs_the_live_row_moves_the_pointer_and_sets_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let planned = moved_memo(root, "Smith/memo.docx");
        assert_eq!(
            planned.describe(root, &root.join("documents/Case Notes/memo.docx")),
            "documents/Case Notes/memo.docx -> documents/Case Notes/Smith/memo.docx"
        );
        assert_eq!(
            planned.describe(Path::new("/elsewhere"), Path::new("/outside/memo.docx")),
            "memo.docx -> documents/Case Notes/Smith/memo.docx"
        );
        let mut unnamed = moved_memo(root, "Smith/memo.docx");
        unnamed.to_relative = PathBuf::from(
            <std::ffi::OsStr as std::os::unix::ffi::OsStrExt>::from_bytes(b"Case Notes/\xff"),
        );
        assert!(unnamed
            .describe(root, Path::new("/outside/memo.docx"))
            .ends_with("-> documents/Smith/memo.docx"));
        let server = deployment("Smith/memo.docx", 200).await;
        let target = follow(root, &client(&server), &planned).await.unwrap();
        assert_eq!(target, root.join("blobs/Smith/memo.docx.yaml"));
        assert!(!root.join("blobs/memo.docx.yaml").exists());
        let moved = crate::document_sync::read_pointer(&target)
            .unwrap()
            .unwrap();
        assert_eq!(moved.current_version.asset_id, Uuid::from_u128(1));
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    #[tokio::test]
    async fn an_occupied_target_or_an_unconfirmed_reslug_leaves_the_pointer_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let planned = moved_memo(root, "Smith/memo.docx");
        write(root, "blobs/Smith/memo.docx.yaml", b"occupied");
        let server = deployment("Smith/memo.docx", 200).await;
        let error = follow(root, &client(&server), &planned).await.unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error:#}");
        assert!(server.received_requests().await.unwrap().is_empty());

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let planned = moved_memo(root, "Smith/memo.docx");
        let server = deployment("somewhere-else.docx", 200).await;
        let error = follow(root, &client(&server), &planned).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("did not move to Smith/memo.docx"),
            "{error:#}"
        );
        assert!(root.join("blobs/memo.docx.yaml").is_file());
    }

    #[tokio::test]
    async fn a_pointer_that_cannot_be_written_moves_the_live_row_back() {
        for (rollback, expected) in [
            (200, "the live document was moved back"),
            (500, "could not be moved back"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            let planned = moved_memo(root, "Smith/memo.docx");
            // A file where the pointer's folder belongs blocks the write.
            write(root, "blobs/Smith", b"not a folder");
            let server = deployment("Smith/memo.docx", rollback).await;
            let error = follow(root, &client(&server), &planned).await.unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
            assert!(root.join("blobs/memo.docx.yaml").is_file());
        }
    }

    #[tokio::test]
    async fn a_same_slug_move_only_refiles_the_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut planned = moved_memo(root, "memo.docx");
        planned.to_relative = PathBuf::from("Case Notes/memo.docx");
        let server = deployment("memo.docx", 200).await;
        let target = follow(root, &client(&server), &planned).await.unwrap();
        assert_eq!(target, root.join("blobs/memo.docx.yaml"));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1, "no reslug for an unchanged slug");

        // A pointer that cannot be written stops the move before the site is asked.
        let _locked = crate::files::Locked::new(&root.join("blobs"));
        assert!(follow(root, &client(&server), &planned).await.is_err());
        let requests = server.received_requests().await.unwrap();
        assert_eq!(
            requests.len(),
            1,
            "a move that kept its slug has nothing to undo"
        );
    }

    /// A pointer that cannot leave its folder moves the live row back.
    #[tokio::test]
    async fn a_pointer_that_cannot_be_removed_moves_the_live_row_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let planned = moved_memo(root, "Smith/memo.docx");
        std::fs::create_dir(root.join("blobs/Smith")).unwrap();
        let _locked = crate::files::Locked::new(&root.join("blobs"));
        let server = deployment("Smith/memo.docx", 200).await;
        let error = follow(root, &client(&server), &planned).await.unwrap_err();
        assert!(
            format!("{error:#}").contains("the live document was moved back: remove "),
            "{error:#}"
        );
        assert!(root.join("blobs/memo.docx.yaml").is_file());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }

    /// A file the check cannot read stops it and is named.
    #[test]
    fn an_unreadable_candidate_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let memo = pointer("memo", &"a".repeat(64));
        write(
            root,
            "blobs/memo.docx.yaml",
            memo.to_yaml().unwrap().as_bytes(),
        );
        write(root, "documents/Case Notes/memo.docx", b"draft");
        let sealed = root.join("documents/Case Notes/memo.docx");
        let _sealed = crate::files::Locked::with_mode(&sealed, 0o000);
        let plan = local_moves(root, &RemovedPointers::default(), &DocumentScope::default());
        let error = plan.err().unwrap().to_string();
        assert!(
            error.starts_with("read ") && error.ends_with("memo.docx"),
            "{error}"
        );
    }

    /// Bytes at the bare root name no folder a pointer could record, so only a
    /// filed copy plans a move.
    #[test]
    fn only_bytes_under_a_folder_plan_a_move() {
        let root = Path::new("/synthetic");
        let sha = "a".repeat(64);
        let memo = pointer("memo", &sha);
        let from = Path::new("blobs/memo.docx.yaml");
        let plan = |relative: &str| {
            planned_move(root, Path::new(relative), from, "memo.docx", &memo).unwrap()
        };
        assert!(plan("memo.docx").is_none());
        // A `mail/` slug keeps its bytes at the checkout root, not here.
        assert!(plan("Docket Filings/mail/memo.docx").is_none());
        assert!(plan("Correspondence/memo.docx").is_some());
    }
}
