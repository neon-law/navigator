//! Document placement in a Project checkout.
//!
//! A Project lays out its own folders below `documents/`. A fresh checkout
//! starts from the standard matter folders; once `documents/` exists, its
//! folders are the owner's to add, rename, or delete. Existing pointers keep
//! their identities and placement, including optional and legacy folders. A new
//! document keeps the folder it was dropped into, standard or the Project's
//! own; sibling folders such as `invoices/` keep their own naming rules.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, Context, Result};
use model::document_pointers::{is_legacy_rooted_slug, DocumentPointer, Folder, MatterFolder};

use crate::document_sync::{
    committed_pointers, CommittedPointer, DOCUMENT_DIRECTORY, POINTER_DIRECTORY,
};

pub use model::document_pointers::SIBLING_FOLDERS;

fn first_component(relative: &Path) -> Option<&str> {
    relative
        .components()
        .next()
        .and_then(|part| part.as_os_str().to_str())
}

/// Whether the slug (or path below `documents/`) sits in a sibling folder.
#[must_use]
pub fn is_sibling(relative: &Path) -> bool {
    first_component(relative).is_some_and(|first| SIBLING_FOLDERS.contains(&first))
}

/// Whether the path below `documents/` sits in the Case Timeline folder
/// `project sync` and the docket verbs render Docket Entry records into.
/// The records are renderings the store owns, checked by their own drift
/// gate, so they are never documents: no slug, no upload, no filename rule.
#[must_use]
pub fn is_case_timeline(relative: &Path) -> bool {
    first_component(relative) == Some(crate::projects::docket::timeline_write::FOLDER)
}

/// Whether the path below `documents/` begins with a fixed nested
/// subfolder's two-component name (LAW-215): a `Work Product` or `Client
/// Production` subfolder.
fn begins_with_nested_subfolder(relative: &Path) -> bool {
    MatterFolder::ALL
        .iter()
        .filter(|folder| folder.is_nested_subfolder())
        .any(|folder| relative.starts_with(folder.as_str()))
}

/// The matter folder a path below `documents/` sits in, if any. A fixed
/// subfolder wins over its bare parent, so bytes under `Work
/// Product/Research (Work Product)/` or `Client Production/Agreements/`
/// name the subfolder (LAW-215).
pub fn matter_folder_of(relative: &Path) -> Option<MatterFolder> {
    if begins_with_nested_subfolder(relative) {
        return MatterFolder::ALL
            .iter()
            .copied()
            .find(|folder| folder.is_nested_subfolder() && relative.starts_with(folder.as_str()));
    }
    first_component(relative).and_then(MatterFolder::parse)
}

/// The folder a path below `documents/` sits in: a standard matter folder
/// ([`matter_folder_of`]), else the Project's own top-level folder holding
/// it. A file at the top of `documents/`, a sibling folder, the Case
/// Timeline, and the legacy `mail` tree name none.
#[must_use]
pub fn folder_of(relative: &Path) -> Option<Folder> {
    if let Some(folder) = matter_folder_of(relative) {
        return Some(folder.into());
    }
    if relative.components().count() < 2 || is_sibling(relative) || is_case_timeline(relative) {
        return None;
    }
    first_component(relative).and_then(|first| Folder::parse(first).ok())
}

/// Whether `folder` is one of the Project's own folders rather than a
/// standard matter folder.
#[must_use]
pub fn is_own_folder(folder: &Folder) -> bool {
    folder.standard().is_none()
}

/// The bytes path, below `documents/`, for `slug` kept in `folder`. A slug
/// that already starts with its folder is not nested inside it again.
#[must_use]
pub fn bytes_relative(slug: &Path, folder: &Folder) -> PathBuf {
    if is_sibling(slug) || is_legacy_rooted_slug(slug) || slug.starts_with(folder.as_str()) {
        slug.to_path_buf()
    } else {
        Path::new(folder.as_str()).join(slug)
    }
}

/// The git-ignored root folder beside `documents/` that keeps the bytes of
/// every `mail/…` slug, with the saved `.eml`, drafts, and sent copies.
pub const MAIL_DIRECTORY: &str = "mail";

/// Where the bytes at `relative`, a path in `documents/` terms, sit below the
/// checkout: `mail/…` bytes in the root `mail/` folder, all others under
/// `documents/`.
#[must_use]
pub fn bytes_path(root: &Path, relative: &Path) -> PathBuf {
    if relative.starts_with(MAIL_DIRECTORY) {
        root.join(relative)
    } else {
        root.join(DOCUMENT_DIRECTORY).join(relative)
    }
}

/// The path in `documents/` terms of bytes at `path`: below `documents/`, or
/// `mail/…` for bytes in the root `mail/` folder.
#[must_use]
pub fn relative_of_bytes<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    path.strip_prefix(root.join(DOCUMENT_DIRECTORY))
        .ok()
        .or_else(|| {
            path.strip_prefix(root)
                .ok()
                .filter(|relative| relative.starts_with(MAIL_DIRECTORY))
        })
}

/// The bytes path for the document `pointer` describes, below the checkout.
#[must_use]
pub fn document_path(root: &Path, slug: &Path, pointer: &DocumentPointer) -> PathBuf {
    match pointer.checkout_path.as_deref() {
        Some(path) => bytes_path(root, Path::new(path)),
        None => bytes_path(root, &bytes_relative(slug, &pointer.matter_folder())),
    }
}

/// The slug a bytes path (below `documents/`) names, and the folder it was
/// found in. A standard matter folder is not part of the slug. In one of
/// the Project's own folders the slug is the whole path, so the slug path is
/// the folder and two files of the same name in different folders never
/// share a slug. A file at the top of `documents/` or in a sibling folder is
/// its own slug.
#[must_use]
pub fn slug_of_bytes(relative: &Path) -> (PathBuf, Option<Folder>) {
    match folder_of(relative) {
        Some(folder) if is_own_folder(&folder) => (relative.to_path_buf(), Some(folder)),
        Some(folder) => (
            relative
                .strip_prefix(folder.as_str())
                .unwrap_or(relative)
                .to_path_buf(),
            Some(folder),
        ),
        None => (relative.to_path_buf(), None),
    }
}

/// The `folder:` a pointer of `kind` records for bytes kept in `folder`:
/// `None` when `kind` already maps there, so a pointer names a folder only
/// when it has to.
#[must_use]
pub fn recorded_folder(kind: &str, folder: Folder) -> Option<Folder> {
    (!folder.is(MatterFolder::for_kind(kind))).then_some(folder)
}

/// Give a fresh checkout the default document tree and a Blob directory.
/// Once `documents/` exists, its folders are the owner's: sync never
/// recreates one the owner deleted or adds one they did not make, because a
/// Project's folders match what the Project is (Waleed, 2026-12-11).
pub fn ensure_tree(root: &Path) -> Result<()> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    let mut folders = vec![root.join(POINTER_DIRECTORY)];
    if !documents.exists() {
        folders.extend(
            MatterFolder::TREE
                .into_iter()
                .filter(|folder| {
                    matches!(
                        folder,
                        MatterFolder::ClientProduction
                            | MatterFolder::CorrespondenceServed
                            | MatterFolder::Costs
                            | MatterFolder::DocketFilings
                            | MatterFolder::Engagement
                            | MatterFolder::WorkProduct
                    ) || folder.is_work_product_subfolder()
                })
                .map(|folder| documents.join(folder.as_str())),
        );
    }
    for path in folders {
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => {
                return Err(anyhow!(
                    "{} must be a directory to hold matter documents",
                    path.display()
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                crate::files::create_dir_all(&path)?;
            }
            Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
        }
    }
    Ok(())
}

/// One file a relocation moved, or would move under a dry run, as paths
/// relative to the checkout root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub from: String,
    pub to: String,
}

/// What [`relocate_bytes`] did: the moves, the pointers that took the
/// Project's own folder their bytes already sit in, and the files it left
/// alone because the destination already exists.
#[derive(Debug, Default)]
pub struct Relocation {
    pub moves: Vec<Move>,
    pub adopted: Vec<String>,
    pub skipped: Vec<String>,
}

impl Relocation {
    /// Print every move and every skip, one per line.
    pub fn report(&self, dry_run: bool) {
        let verb = if dry_run { "would move" } else { "moved" };
        for movement in &self.moves {
            println!("{verb} {} -> {}", movement.from, movement.to);
        }
        let keep = if dry_run { "would keep" } else { "kept" };
        for adopted in &self.adopted {
            println!("{keep} {adopted}");
        }
        for skipped in &self.skipped {
            println!("left {skipped}");
        }
    }
}

/// Move the local bytes of every committed pointer from `documents/<slug>`,
/// where they sat before the matter folders, into the folder the pointer
/// names. Bytes at `documents/<slug>` inside one of the Project's own
/// folders are already where the owner put them: they stay, and a pointer
/// that names no folder takes that one, the only pointer key this writes, so
/// a checksum or asset id cannot change. Idempotent; a destination that
/// already exists is left alone and reported. `dry_run` touches nothing.
pub fn relocate_bytes(root: &Path, dry_run: bool) -> Result<Relocation> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    let mut relocation = Relocation::default();
    if !documents.is_dir() {
        return Ok(relocation);
    }
    crate::document_sync::ensure_documents_tree_is_safe(&documents)?;
    for CommittedPointer {
        relative,
        slug,
        mut pointer,
    } in committed_pointers(root, |slug| {
        !is_sibling(slug)
            && !is_legacy_rooted_slug(slug)
            && matter_folder_of(slug).is_none()
            && documents.join(slug).is_file()
    })? {
        let legacy = documents.join(&slug);
        if pointer.checkout_path.is_none() {
            if let Some(own) = folder_of(&slug).filter(is_own_folder) {
                if pointer.folder.is_none() {
                    let label = display(root, &legacy);
                    relocation
                        .adopted
                        .push(format!("{label} in its folder {own}"));
                    if !dry_run {
                        pointer.folder = Some(own);
                        crate::document_sync::write_pointer_atomically(
                            &root.join(&relative),
                            &pointer.to_yaml()?,
                        )?;
                    }
                }
                continue;
            }
        }
        let target = document_path(root, &slug, &pointer);
        if target.exists() {
            relocation.skipped.push(format!(
                "{}: {} already exists",
                display(root, &legacy),
                display(root, &target)
            ));
            continue;
        }
        move_file(root, &legacy, &target, dry_run)?;
        relocation.moves.push(Move {
            from: display(root, &legacy),
            to: display(root, &target),
        });
    }
    relocate_mail(root, &documents, dry_run, &mut relocation)?;
    if !dry_run {
        remove_emptied_directories(root, &documents, &relocation.moves)?;
    }
    Ok(relocation)
}

/// Move every file under `documents/mail/` to the root `mail/` folder, where
/// the bytes of each `mail/…` slug sit. The same bytes already there make the
/// old copy a leftover, removed; different bytes are left alone and reported.
fn relocate_mail(
    root: &Path,
    documents: &Path,
    dry_run: bool,
    relocation: &mut Relocation,
) -> Result<()> {
    let legacy_mail = documents.join(MAIL_DIRECTORY);
    if !legacy_mail.is_dir() {
        return Ok(());
    }
    if !dry_run {
        crate::document_sync::ensure_root_gitignore(root)?;
        crate::document_sync::raw_document_is_git_ignored(
            root,
            &root.join(MAIL_DIRECTORY).join(".navigator-ignore-probe"),
        )?;
    }
    let mut entries = crate::files::walk(&legacy_mail)?;
    entries.sort_by(|a, b| a.path().cmp(b.path()));
    for entry in entries {
        if !entry.file_type().is_file() {
            continue;
        }
        let legacy = entry.path();
        let target = root.join(legacy.strip_prefix(documents)?);
        if target.exists() {
            if crate::files::read(&target)? != crate::files::read(legacy)? {
                relocation.skipped.push(format!(
                    "{}: {} already exists with different bytes",
                    display(root, legacy),
                    display(root, &target)
                ));
                continue;
            }
            if !dry_run {
                crate::files::remove_file(legacy)?;
            }
        } else {
            move_file(root, legacy, &target, dry_run)?;
        }
        relocation.moves.push(Move {
            from: display(root, legacy),
            to: display(root, &target),
        });
    }
    Ok(())
}

/// `navigator project repository migrate-documents`: move a checkout to the
/// `blobs/` layout and its bytes into their matter folders, reporting every
/// move. Offline and idempotent.
pub fn migrate_checkout(root: &Path, dry_run: bool) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| format!("resolve {}", root.display()))?;
    if !root.join(crate::projects::manifest::FILE).is_file() {
        return Err(anyhow!(
            "{} is not a Project checkout: it has no navigator.yaml",
            root.display()
        ));
    }
    let (legacy, _) = crate::document_sync::legacy_layout(&root)?;
    let verb = if dry_run { "would move" } else { "moved" };
    for pointer in &legacy {
        println!(
            "{verb} {} -> {}",
            display(&root, &pointer.from),
            display(&root, &pointer.to)
        );
    }
    let pointers = if dry_run {
        legacy.len()
    } else {
        crate::document_sync::migrate_legacy_layout(&root)?
    };
    // A dry run has not moved the pointers yet, so it cannot read where
    // their bytes belong; it reports the pointer moves only.
    let relocation = if dry_run {
        Relocation::default()
    } else {
        let relocation = relocate_bytes(&root, false)?;
        relocation.report(false);
        ensure_tree(&root)?;
        relocation
    };
    println!(
        "{} file(s) {verb}, {} left in place",
        pointers + relocation.moves.len(),
        relocation.skipped.len()
    );
    Ok(())
}

/// `navigator project repository migrate-folders`: reslug a checkout into
/// the extended matter folder tree (LAW-215). Pointers naming the bare
/// `Discovery` folder are rewritten to `Discovery (Served)`; every committed
/// pointer's bytes move from wherever the five-folder tree kept them into
/// the folder the pointer resolves to now — checksums, asset ids, and
/// version chains untouched. Bytes under `documents/` no pointer names are
/// left where they are and listed, never guessed at. Idempotent; `dry_run`
/// reports without touching anything.
///
/// # Errors
/// A checkout that is not one, an unsafe documents tree, or a move the
/// filesystem refuses.
pub fn migrate_folder_tree(root: &Path, dry_run: bool) -> Result<()> {
    let root = root
        .canonicalize()
        .with_context(|| format!("resolve {}", root.display()))?;
    if !root.join(crate::projects::manifest::FILE).is_file() {
        return Err(anyhow!(
            "{} is not a Project checkout: it has no navigator.yaml",
            root.display()
        ));
    }
    let documents = root.join(DOCUMENT_DIRECTORY);
    let mut moved = 0_usize;
    let mut refiled = 0_usize;
    let mut slugs = std::collections::BTreeSet::new();
    if documents.is_dir() {
        crate::document_sync::ensure_documents_tree_is_safe(&documents)?;
        for CommittedPointer {
            relative,
            slug,
            pointer,
        } in committed_pointers(&root, |slug| !is_sibling(slug))?
        {
            let pointer_path = root.join(&relative);
            let _ = slugs.insert(slug.clone());
            // A pointer on the bare `Discovery` folder is refiled onto the
            // served twin the fresh tree creates; its YAML is rewritten —
            // the only pointer write this verb makes (LAW-215).
            let legacy_discovery = pointer
                .folder
                .as_ref()
                .is_some_and(|folder| folder.is(MatterFolder::Discovery));
            let mut effective = pointer.clone();
            if legacy_discovery {
                effective.folder = Some(MatterFolder::DiscoveryServed.into());
            }
            if legacy_discovery && !dry_run {
                let raw = crate::files::read_to_string(&pointer_path)?;
                let refiled_yaml =
                    raw.replace("folder: Discovery\n", "folder: Discovery (Served)\n");
                crate::files::write(&pointer_path, refiled_yaml)?;
            }
            if legacy_discovery {
                refiled += 1;
                println!(
                    "{verb} {} -> folder: Discovery (Served)",
                    display(&root, &pointer_path),
                    verb = if dry_run { "would refile" } else { "refiled" }
                );
            }
            let target = document_path(&root, &slug, &effective);
            if target.is_file() {
                continue;
            }
            let source = MatterFolder::ALL
                .iter()
                .map(|folder| documents.join(folder.as_str()).join(&slug))
                .find(|path| path.is_file())
                .or_else(|| {
                    let flat = documents.join(&slug);
                    flat.is_file().then_some(flat)
                });
            let Some(legacy) = source else {
                continue;
            };
            move_file(&root, &legacy, &target, dry_run)?;
            moved += 1;
            println!(
                "{verb} {} -> {}",
                display(&root, &legacy),
                display(&root, &target),
                verb = if dry_run { "would move" } else { "moved" }
            );
        }
        if !dry_run {
            ensure_tree(&root)?;
        }
        list_unplaced_discovery(&root, &documents, &slugs);
    }
    println!("{refiled} pointer(s) refiled, {moved} file(s) moved");
    Ok(())
}

/// List the bytes under the bare `Discovery` folder no committed pointer
/// names: whether they were served or are the firm's draft is the lawyer's
/// call, not the migration's (LAW-215).
fn list_unplaced_discovery(
    root: &Path,
    documents: &Path,
    slugs: &std::collections::BTreeSet<PathBuf>,
) {
    let bare = documents.join(MatterFolder::Discovery.as_str());
    if !bare.is_dir() {
        return;
    }
    for entry in walkdir::WalkDir::new(&bare)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter_map(std::result::Result::ok)
        .filter(|entry| entry.file_type().is_file())
    {
        let below = entry
            .path()
            .strip_prefix(&bare)
            .unwrap_or(entry.path())
            .to_path_buf();
        if !slugs.contains(&below) {
            println!(
                "unplaced {} — no pointer names it; file it as served or draft",
                display(root, entry.path())
            );
        }
    }
}

fn move_file(root: &Path, from: &Path, to: &Path, dry_run: bool) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    crate::document_sync::ensure_document_path_is_safe(root, from, false, true)?;
    crate::files::create_parent(to)?;
    crate::document_sync::ensure_document_path_is_safe(root, to, true, false)?;
    std::fs::rename(from, to)
        .with_context(|| format!("move {} to {}", from.display(), to.display()))
}

/// Move bytes left at `documents/<slug>` for a live document with no pointer
/// yet into the matter folder its live `kind` names, so `project sync`
/// compares them with the live copy instead of downloading a second one.
/// Bytes in one of the Project's own folders stay where the owner put them.
/// `removed` slugs are a pending deletion's leftovers and stay where they are.
pub fn relocate_unpointed(
    root: &Path,
    live: &[(PathBuf, String)],
    removed: &dyn Fn(&str) -> bool,
) -> Result<Vec<Move>> {
    let documents = root.join(DOCUMENT_DIRECTORY);
    let mut moves = Vec::new();
    for (slug, kind) in live {
        if is_sibling(slug) || is_legacy_rooted_slug(slug) || folder_of(slug).is_some() {
            continue;
        }
        let legacy = documents.join(slug);
        let pointer = crate::document_sync::pointer_path_for_slug(root, slug);
        let slashed = crate::document_sync::slash_path(slug)?;
        if !legacy.is_file() || pointer.exists() || removed(&slashed) {
            continue;
        }
        let target = documents.join(bytes_relative(slug, &MatterFolder::for_kind(kind).into()));
        if target.exists() {
            continue;
        }
        move_file(root, &legacy, &target, false)?;
        moves.push(Move {
            from: display(root, &legacy),
            to: display(root, &target),
        });
    }
    Ok(moves)
}

/// Remove directories the relocation emptied: the folders a moved file came
/// from, and their parents, below `documents/` and outside the matter
/// folders and the sibling folders. A directory still holding anything is
/// kept, and so is every folder no move touched, so an empty folder the
/// owner made stays.
fn remove_emptied_directories(root: &Path, documents: &Path, moves: &[Move]) -> Result<()> {
    let mut directories: Vec<PathBuf> = moves
        .iter()
        .flat_map(|movement| {
            root.join(&movement.from)
                .ancestors()
                .skip(1)
                .map(Path::to_path_buf)
                .collect::<Vec<_>>()
        })
        .filter(|path| {
            path.strip_prefix(documents).is_ok_and(|below| {
                below.components().count() > 0
                    && !is_sibling(below)
                    && matter_folder_of(below).is_none()
            })
        })
        .filter(|path| path.is_dir())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    // Deepest first, so a parent is empty once its children are gone.
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for directory in directories {
        if crate::files::list(&directory)?.is_empty() {
            std::fs::remove_dir(&directory)
                .with_context(|| format!("remove {}", directory.display()))?;
        }
    }
    Ok(())
}

fn display(root: &Path, path: &Path) -> String {
    crate::document_sync::slash_path(path.strip_prefix(root).unwrap_or(path))
        .unwrap_or_else(|_| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slug_maps_to_a_matter_folder_and_back() {
        let slug = Path::new("pleadings/complaint.pdf");
        assert_eq!(
            bytes_relative(slug, &MatterFolder::DocketFilings.into()),
            PathBuf::from("Docket Filings/pleadings/complaint.pdf")
        );
        assert_eq!(
            slug_of_bytes(Path::new("Docket Filings/pleadings/complaint.pdf")),
            (slug.to_path_buf(), Some(MatterFolder::DocketFilings.into()))
        );
        // Outside every standard folder, the top folder is the Project's
        // own and the whole path is the slug.
        assert_eq!(
            slug_of_bytes(Path::new("pleadings/complaint.pdf")),
            (
                slug.to_path_buf(),
                Some(Folder::parse("pleadings").unwrap())
            )
        );
        assert_eq!(
            slug_of_bytes(Path::new("complaint.pdf")),
            (PathBuf::from("complaint.pdf"), None)
        );
    }

    #[test]
    fn a_mail_slug_keeps_its_bytes_in_the_root_mail_folder() {
        let root = Path::new("/matter");
        let slug = Path::new("mail/message/notice.pdf");
        let bytes = root.join("mail/message/notice.pdf");
        assert_eq!(bytes_path(root, slug), bytes);
        assert_eq!(relative_of_bytes(root, &bytes), Some(slug));
        assert_eq!(
            bytes_path(root, Path::new("Costs/receipt.pdf")),
            root.join("documents/Costs/receipt.pdf")
        );
        assert_eq!(relative_of_bytes(root, &root.join("notes/call.md")), None);
    }

    #[test]
    fn a_sibling_folder_keeps_its_bytes_at_the_slug() {
        let slug = Path::new("invoices/INV-1.pdf");
        assert_eq!(
            bytes_relative(slug, &MatterFolder::WorkProduct.into()),
            slug
        );
        assert!(is_sibling(slug));
    }

    #[test]
    fn a_folder_is_recorded_only_when_the_kind_does_not_name_it() {
        assert_eq!(
            recorded_folder("exhibit", MatterFolder::ClientProduction.into()),
            None
        );
        assert_eq!(
            recorded_folder("unclassified", MatterFolder::Discovery.into()),
            Some(MatterFolder::Discovery.into())
        );
        // LAW-215: the new kind-to-folder defaults record the subfolder a
        // kind now names, and a file dropped into one needs no `folder:`.
        assert_eq!(
            recorded_folder("memo", MatterFolder::ResearchWorkProduct.into()),
            None
        );
        assert_eq!(
            recorded_folder("transcript", MatterFolder::ClientCallsWorkProduct.into()),
            None
        );
        assert_eq!(
            recorded_folder("onboarding", MatterFolder::Engagement.into()),
            None
        );
        assert_eq!(
            recorded_folder("memo", MatterFolder::WorkProduct.into()),
            Some(MatterFolder::WorkProduct.into())
        );
    }

    /// LAW-215: a fixed nested subfolder's two-component name is matched
    /// whole, so bytes under one name the subfolder, not the bare parent,
    /// and its slug strips the whole nested prefix — for a `Work Product`
    /// subfolder and for a `Client Production` one alike.
    #[test]
    fn a_work_product_subfolder_is_matched_whole_and_strips_its_nested_prefix() {
        let slug = Path::new("motions/dismiss.pdf");
        assert!(begins_with_nested_subfolder(Path::new(
            "Work Product/Motions (Work Product)/motions/dismiss.pdf"
        )));
        assert_eq!(
            matter_folder_of(Path::new(
                "Work Product/Motions (Work Product)/motions/dismiss.pdf"
            )),
            Some(MatterFolder::MotionsWorkProduct)
        );
        assert_eq!(
            slug_of_bytes(Path::new(
                "Work Product/Motions (Work Product)/motions/dismiss.pdf"
            )),
            (
                slug.to_path_buf(),
                Some(MatterFolder::MotionsWorkProduct.into())
            )
        );
        // A file directly under `Work Product/` still names the parent, and
        // a lookalike first component is not a subfolder.
        assert_eq!(
            matter_folder_of(Path::new("Work Product/notes.md")),
            Some(MatterFolder::WorkProduct)
        );
        assert_eq!(
            matter_folder_of(Path::new("Work Product (old)/notes.md")),
            None
        );
        assert_eq!(
            bytes_relative(slug, &MatterFolder::MotionsWorkProduct.into()),
            PathBuf::from("Work Product/Motions (Work Product)/motions/dismiss.pdf")
        );
        // The Client Production subfolders match the same way.
        assert!(begins_with_nested_subfolder(Path::new(
            "Client Production/Agreements/nda.pdf"
        )));
        assert_eq!(
            matter_folder_of(Path::new("Client Production/Agreements/nda.pdf")),
            Some(MatterFolder::ClientProductionAgreements)
        );
        assert_eq!(
            matter_folder_of(Path::new("Client Production/exhibit.pdf")),
            Some(MatterFolder::ClientProduction)
        );
        assert_eq!(
            slug_of_bytes(Path::new("Client Production/Screenshots/img.png")),
            (
                PathBuf::from("img.png"),
                Some(MatterFolder::ClientProductionScreenshots.into())
            )
        );
    }

    /// A fresh checkout starts from the standard tree; once `documents/`
    /// exists its folders are the owner's, and none is added back.
    #[test]
    fn a_fresh_checkout_gets_the_standard_tree_and_an_existing_one_is_left_alone() {
        let fresh = tempfile::tempdir().unwrap();
        ensure_tree(fresh.path()).unwrap();
        assert!(fresh.path().join("documents/Costs").is_dir());
        assert!(fresh.path().join("documents/Work Product").is_dir());

        let existing = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(existing.path().join("documents/Licenses and Renewals")).unwrap();
        ensure_tree(existing.path()).unwrap();
        let mut names: Vec<_> = std::fs::read_dir(existing.path().join("documents"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["Licenses and Renewals"]);
    }

    /// A legacy nested folder is created only when a pointer puts its bytes there.
    #[test]
    fn migration_can_file_legacy_pointers_in_an_optional_folder() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("navigator.yaml"), "project: synthetic\n").unwrap();
        ensure_tree(root.path()).unwrap();
        let documents = root.path().join("documents");
        std::fs::create_dir_all(documents.join("Work Product")).unwrap();
        let bytes = documents.join("Work Product/nda.pdf");
        std::fs::write(&bytes, b"bytes").unwrap();
        let yaml = format!(
            "kind: agreement\nfolder: Client Production/Agreements\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: 01990000-0000-7000-8000-000000000001\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: '{}'\n  size_bytes: 5\n",
            "a".repeat(64)
        );
        let pointer = root.path().join("blobs/nda.pdf.yaml");
        std::fs::create_dir_all(root.path().join("blobs")).unwrap();
        std::fs::write(&pointer, &yaml).unwrap();

        migrate_folder_tree(root.path(), false).unwrap();
        let destination = documents.join("Client Production/Agreements/nda.pdf");
        assert_eq!(std::fs::read(&destination).unwrap(), b"bytes");
        assert!(!bytes.exists());
        assert_eq!(std::fs::read_to_string(&pointer).unwrap(), yaml);
    }
    fn migration_pointer() -> String {
        format!("kind: exhibit\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: 01990000-0000-7000-8000-000000000001\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: '{}'\n  size_bytes: 5\n", "a".repeat(64))
    }
    #[test]
    fn offline_checkout_migration_dry_run_then_publish_retains_pointer_identity() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("navigator.yaml"), "project: synthetic\n").unwrap();
        std::fs::write(
            root.path().join(".gitignore"),
            crate::projects::repository::ROOT_GITIGNORE,
        )
        .unwrap();
        let documents = root.path().join("documents");
        std::fs::create_dir_all(documents.join("nested")).unwrap();
        let bytes = documents.join("nested/evidence.pdf");
        let legacy = documents.join("nested/evidence.pdf.yaml");
        std::fs::write(&bytes, b"bytes").unwrap();
        let yaml = migration_pointer();
        std::fs::write(&legacy, &yaml).unwrap();
        migrate_checkout(root.path(), true).unwrap();
        assert!(legacy.is_file() && bytes.is_file());
        assert!(!root.path().join("blobs/nested/evidence.pdf.yaml").exists());
        migrate_checkout(root.path(), false).unwrap();
        // The bytes sit in a folder the owner made: they stay, and the
        // pointer takes that folder, its only change, so its identity holds.
        assert!(!legacy.exists() && bytes.is_file());
        let pointer = root.path().join("blobs/nested/evidence.pdf.yaml");
        let kept = DocumentPointer::from_yaml(&std::fs::read_to_string(&pointer).unwrap()).unwrap();
        let mut expected = DocumentPointer::from_yaml(&yaml).unwrap();
        expected.folder = Some(Folder::parse("nested").unwrap());
        assert_eq!(kept, expected);
        assert!(!documents.join("Client Production/nested").exists());
        migrate_checkout(root.path(), false).unwrap();
        assert_eq!(std::fs::read(&bytes).unwrap(), b"bytes");
        assert_eq!(
            DocumentPointer::from_yaml(&std::fs::read_to_string(pointer).unwrap()).unwrap(),
            expected
        );
    }
    #[test]
    fn relocation_keeps_conflicting_edited_destination_and_moves_distinct_live_bytes() {
        let root = tempfile::tempdir().unwrap();
        let documents = root.path().join("documents");
        std::fs::create_dir_all(documents.join("Client Production")).unwrap();
        for file in ["conflict.pdf", "removed.pdf", "fresh.pdf"] {
            std::fs::write(documents.join(file), file.as_bytes()).unwrap();
        }
        std::fs::write(
            documents.join("Client Production/conflict.pdf"),
            b"local edit",
        )
        .unwrap();
        let live = vec![
            (PathBuf::from("conflict.pdf"), "exhibit".into()),
            (PathBuf::from("removed.pdf"), "exhibit".into()),
            (PathBuf::from("fresh.pdf"), "exhibit".into()),
        ];
        assert!(documents.join("Client Production/conflict.pdf").exists());
        let moves = relocate_unpointed(root.path(), &live, &|slug| slug == "removed.pdf").unwrap();
        assert_eq!(moves.len(), 1);
        assert_eq!(
            std::fs::read(documents.join("Client Production/conflict.pdf")).unwrap(),
            b"local edit"
        );
        assert_eq!(
            std::fs::read(documents.join("conflict.pdf")).unwrap(),
            b"conflict.pdf"
        );
        assert!(documents.join("removed.pdf").exists());
        assert!(!documents.join("fresh.pdf").exists());
        assert_eq!(
            std::fs::read(documents.join("Client Production/fresh.pdf")).unwrap(),
            b"fresh.pdf"
        );
        assert!(
            relocate_unpointed(root.path(), &live, &|slug| slug == "removed.pdf")
                .unwrap()
                .is_empty()
        );
    }
    #[test]
    fn offline_migrations_refuse_non_checkout_before_creating_any_tree() {
        let root = tempfile::tempdir().unwrap();
        assert!(migrate_checkout(root.path(), false)
            .unwrap_err()
            .to_string()
            .contains("navigator.yaml"));
        assert!(migrate_folder_tree(root.path(), false)
            .unwrap_err()
            .to_string()
            .contains("navigator.yaml"));
        assert!(!root.path().join("documents").exists());
        assert!(!root.path().join("blobs").exists());
    }

    fn checkout_with_pointer(slug: &str, folder: Option<&str>) -> tempfile::TempDir {
        let root = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root.path())
            .status()
            .unwrap()
            .success());
        std::fs::write(root.path().join("navigator.yaml"), "project: synthetic\n").unwrap();
        std::fs::write(
            root.path().join(".gitignore"),
            crate::projects::repository::ROOT_GITIGNORE,
        )
        .unwrap();
        let pointer = root.path().join("blobs").join(format!("{slug}.yaml"));
        std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        let mut yaml = migration_pointer();
        if let Some(folder) = folder {
            yaml = format!("{yaml}folder: {folder}\n");
        }
        std::fs::write(pointer, yaml).unwrap();
        root
    }

    #[test]
    fn relocation_moves_legacy_mail_and_keeps_an_occupied_destination() {
        let root = checkout_with_pointer("evidence.pdf", None);
        let documents = root.path().join("documents");
        std::fs::create_dir_all(documents.join("mail/2026")).unwrap();
        std::fs::create_dir_all(documents.join("Client Production")).unwrap();
        std::fs::create_dir_all(root.path().join("mail/2026")).unwrap();
        std::fs::write(documents.join("evidence.pdf"), b"legacy").unwrap();
        std::fs::write(documents.join("Client Production/evidence.pdf"), b"placed").unwrap();
        std::fs::write(documents.join("mail/2026/fresh.eml"), b"fresh").unwrap();
        std::fs::write(documents.join("mail/2026/same.eml"), b"same").unwrap();
        std::fs::write(documents.join("mail/2026/differs.eml"), b"old").unwrap();
        std::fs::write(root.path().join("mail/2026/same.eml"), b"same").unwrap();
        std::fs::write(root.path().join("mail/2026/differs.eml"), b"new").unwrap();

        let preview = relocate_bytes(root.path(), true).unwrap();
        preview.report(true);
        assert!(documents.join("mail/2026/fresh.eml").is_file());
        assert!(documents.join("mail/2026/same.eml").is_file());

        let relocation = relocate_bytes(root.path(), false).unwrap();
        relocation.report(false);
        let moved: Vec<_> = relocation.moves.iter().map(|m| m.to.as_str()).collect();
        assert_eq!(moved, ["mail/2026/fresh.eml", "mail/2026/same.eml"]);
        assert_eq!(preview.moves, relocation.moves);
        assert_eq!(relocation.skipped.len(), 2, "{:?}", relocation.skipped);
        assert!(relocation.skipped[0].contains("Client Production/evidence.pdf already exists"));
        assert!(relocation.skipped[1].contains("different bytes"));
        assert_eq!(
            std::fs::read(root.path().join("mail/2026/fresh.eml")).unwrap(),
            b"fresh"
        );
        assert!(!documents.join("mail/2026/same.eml").exists());
        assert_eq!(
            std::fs::read(documents.join("mail/2026/differs.eml")).unwrap(),
            b"old"
        );
        assert_eq!(
            std::fs::read(root.path().join("mail/2026/differs.eml")).unwrap(),
            b"new"
        );
        assert_eq!(
            std::fs::read(documents.join("evidence.pdf")).unwrap(),
            b"legacy"
        );
    }

    /// Bytes whose pointer names their checkout path move there, and one
    /// unreadable pointer stops the relocation before anything moves.
    #[test]
    fn relocation_follows_a_checkout_path_and_stops_at_an_unreadable_pointer() {
        let root = checkout_with_pointer("evidence.pdf", None);
        let documents = root.path().join("documents");
        std::fs::create_dir_all(&documents).unwrap();
        std::fs::write(documents.join("evidence.pdf"), b"bytes").unwrap();
        let pointer = root.path().join("blobs/evidence.pdf.yaml");
        std::fs::write(&pointer, "kind: [").unwrap();
        assert!(relocate_bytes(root.path(), false).is_err());
        assert!(documents.join("evidence.pdf").is_file());
        let own = format!("{}checkout_path: evidence/one.pdf\n", migration_pointer());
        std::fs::write(&pointer, own).unwrap();
        let relocation = relocate_bytes(root.path(), false).unwrap();
        assert_eq!(relocation.moves.len(), 1, "{:?}", relocation.skipped);
        assert!(root.path().join(&relocation.moves[0].to).is_file());
        assert!(!documents.join("evidence.pdf").exists());
    }

    #[test]
    fn a_checkout_without_documents_has_no_tree_to_migrate() {
        let root = checkout_with_pointer("evidence.pdf", None);
        migrate_folder_tree(root.path(), false).unwrap();
        assert!(!root.path().join("documents").exists());
    }

    #[test]
    fn folder_tree_migration_refiles_bare_discovery_and_lists_unplaced_bytes() {
        let root = checkout_with_pointer("requests.pdf", Some("Discovery"));
        let documents = root.path().join("documents");
        std::fs::create_dir_all(documents.join("Discovery")).unwrap();
        std::fs::write(documents.join("Discovery/requests.pdf"), b"served").unwrap();
        std::fs::write(documents.join("Discovery/stray.pdf"), b"stray").unwrap();
        let pointer = root.path().join("blobs/requests.pdf.yaml");

        migrate_folder_tree(root.path(), true).unwrap();
        assert!(std::fs::read_to_string(&pointer)
            .unwrap()
            .contains("folder: Discovery\n"));
        assert!(documents.join("Discovery/requests.pdf").is_file());

        migrate_folder_tree(root.path(), false).unwrap();
        assert!(std::fs::read_to_string(&pointer)
            .unwrap()
            .contains("folder: Discovery (Served)\n"));
        assert_eq!(
            std::fs::read(documents.join("Discovery (Served)/requests.pdf")).unwrap(),
            b"served"
        );
        assert!(documents.join("Discovery/stray.pdf").is_file());
        // A second pass finds the bytes already placed.
        migrate_folder_tree(root.path(), false).unwrap();
        assert!(documents.join("Discovery (Served)/requests.pdf").is_file());
    }

    #[test]
    fn a_blob_path_that_is_a_file_cannot_hold_the_tree() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("blobs"), b"not a folder").unwrap();
        let error = ensure_tree(root.path()).unwrap_err();
        assert!(
            error.to_string().contains("must be a directory"),
            "{error:#}"
        );
    }

    #[test]
    fn folder_tree_migration_keeps_one_copy_of_flat_bytes_and_skips_pointers_without_bytes() {
        let root = checkout_with_pointer("motion.pdf", None);
        let documents = root.path().join("documents");
        std::fs::create_dir_all(&documents).unwrap();
        std::fs::write(documents.join("motion.pdf"), b"flat").unwrap();
        let missing = root.path().join("blobs/absent.pdf.yaml");
        std::fs::write(&missing, migration_pointer()).unwrap();

        migrate_folder_tree(root.path(), false).unwrap();
        let placed: Vec<_> = walkdir::WalkDir::new(&documents)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name() == "motion.pdf")
            .collect();
        assert_eq!(placed.len(), 1);
        assert_eq!(std::fs::read(placed[0].path()).unwrap(), b"flat");
    }

    /// A checkout whose tree cannot be created or inspected names the path.
    #[test]
    fn a_tree_that_cannot_be_made_names_its_path() {
        let root = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("absent/target", root.path().join("documents")).unwrap();
        let error = ensure_tree(root.path()).unwrap_err();
        assert!(format!("{error:#}").contains("documents"), "{error:#}");
        let file = root.path().join("file");
        std::fs::write(&file, b"plain").unwrap();
        let error = format!("{:#}", ensure_tree(&file).unwrap_err());
        assert!(error.starts_with("inspect "), "{error}");

        let from = file.with_file_name("source.pdf");
        std::fs::write(&from, b"bytes").unwrap();
        let below = file.join("below/copy.pdf");
        let error = format!(
            "{:#}",
            move_file(root.path(), &from, &below, false).unwrap_err()
        );
        assert!(error.starts_with("create "), "{error}");
        assert!(from.is_file(), "the bytes stay where they were");
        let outside = display(Path::new("elsewhere"), Path::new("a/source.pdf"));
        assert_eq!(outside, "a/source.pdf");
    }

    /// Every refused step names its path and leaves the bytes in place.
    #[test]
    fn a_relocation_the_filesystem_refuses_keeps_the_bytes() {
        use crate::files::Locked;
        let failure = |error: anyhow::Error| format!("{error:#}");
        let filed = || {
            let root = checkout_with_pointer("evidence.pdf", None);
            let documents = root.path().join("documents");
            for folder in ["mail/2026", "nested/deep", "Client Production"] {
                std::fs::create_dir_all(documents.join(folder)).unwrap();
            }
            (root, documents)
        };

        let (root, documents) = filed();
        let held = documents.join("mail/2026/same.eml");
        std::fs::write(&held, b"same").unwrap();
        std::fs::create_dir_all(root.path().join("mail/2026")).unwrap();
        std::fs::write(root.path().join("mail/2026/same.eml"), b"same").unwrap();
        {
            let _sealed = Locked::with_mode(&held, 0o000);
            let error = failure(relocate_bytes(root.path(), false).err().unwrap());
            assert!(error.starts_with("read "), "{error}");
        }
        {
            let _locked = Locked::new(held.parent().unwrap());
            let error = failure(relocate_bytes(root.path(), false).err().unwrap());
            assert!(error.starts_with("remove "), "{error}");
        }
        assert_eq!(std::fs::read(&held).unwrap(), b"same");

        let (root, documents) = filed();
        let flat = documents.join("evidence.pdf");
        std::fs::write(&flat, b"flat").unwrap();
        {
            let _locked = Locked::new(&documents.join("Client Production"));
            let error = failure(relocate_bytes(root.path(), false).err().unwrap());
            assert!(error.starts_with("move "), "{error}");
        }
        assert_eq!(std::fs::read(&flat).unwrap(), b"flat");

        let emptied = [Move {
            from: "documents/nested/deep/a.pdf".into(),
            to: String::new(),
        }];
        let remove = || {
            let result = remove_emptied_directories(root.path(), &documents, &emptied);
            failure(result.unwrap_err())
        };
        {
            let _sealed = Locked::with_mode(&documents.join("nested/deep"), 0o000);
            assert!(remove().starts_with("list "));
        }
        {
            let _locked = Locked::new(&documents.join("nested"));
            assert!(remove().starts_with("remove "));
        }
        assert!(documents.join("nested/deep").is_dir());
    }

    /// Legacy mail moves only where Git ignores it, and a pointer that cannot
    /// be rewritten stops the migration that would refile it.
    #[test]
    fn a_checkout_that_cannot_hold_the_new_place_is_left_as_it_was() {
        use crate::files::Locked;
        let bare = tempfile::tempdir().unwrap();
        let mail = bare.path().join("documents/mail/fresh.eml");
        std::fs::create_dir_all(mail.parent().unwrap()).unwrap();
        std::fs::write(&mail, b"fresh").unwrap();
        assert!(relocate_bytes(bare.path(), false).is_err());
        assert_eq!(std::fs::read(&mail).unwrap(), b"fresh");

        let root = checkout_with_pointer("requests.pdf", Some("Discovery"));
        let served = root.path().join("documents/Discovery/requests.pdf");
        std::fs::create_dir_all(served.parent().unwrap()).unwrap();
        std::fs::write(&served, b"served").unwrap();
        let pointer = root.path().join("blobs/requests.pdf.yaml");
        {
            let _locked = Locked::with_mode(&pointer, 0o400);
            let error = migrate_folder_tree(root.path(), false).unwrap_err();
            assert!(error.to_string().starts_with("write "), "{error:#}");
        }
        assert!(served.is_file());

        let own = checkout_with_pointer("evidence/photo.pdf", None);
        let photo = own.path().join("documents/evidence/photo.pdf");
        std::fs::create_dir_all(photo.parent().unwrap()).unwrap();
        std::fs::write(&photo, b"bytes").unwrap();
        {
            let _locked = Locked::new(&own.path().join("blobs/evidence"));
            assert!(relocate_bytes(own.path(), false).is_err());
        }
        assert!(
            !std::fs::read_to_string(own.path().join("blobs/evidence/photo.pdf.yaml"))
                .unwrap()
                .contains("folder:")
        );

        // An occupied matter folder keeps both copies of an unpointed file.
        let documents = own.path().join("documents");
        std::fs::create_dir_all(documents.join("Client Production")).unwrap();
        std::fs::write(documents.join("scan.pdf"), b"flat").unwrap();
        std::fs::write(documents.join("Client Production/scan.pdf"), b"placed").unwrap();
        let live = [("scan.pdf".into(), "exhibit".to_string())];
        let moves = relocate_unpointed(own.path(), &live, &|_| false).unwrap();
        assert!(moves.is_empty());
        assert_eq!(std::fs::read(documents.join("scan.pdf")).unwrap(), b"flat");
        let unnamed = std::os::unix::ffi::OsStrExt::from_bytes(&b"a/\xff.pdf"[..]);
        let unnamed: &std::ffi::OsStr = unnamed;
        assert!(display(Path::new("elsewhere"), Path::new(unnamed)).starts_with("a/"));
    }

    /// Bytes an earlier checkout kept at `documents/onboarding/` move into
    /// `documents/Engagement/`; the pointer keeps its path and its text.
    #[test]
    fn relocation_moves_engagement_letters_into_the_engagement_folder() {
        for kind in model::document_pointers::ENGAGEMENT_KINDS {
            let root = tempfile::tempdir().unwrap();
            let slug = format!("{kind}/letter_signed.pdf");
            let blob = root.path().join(format!("blobs/{slug}.yaml"));
            std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
            let yaml = migration_pointer().replace("kind: exhibit", &format!("kind: {kind}"));
            assert!(yaml.contains(&format!("kind: {kind}")));
            std::fs::write(&blob, &yaml).unwrap();
            let bytes = root.path().join("documents").join(&slug);
            std::fs::create_dir_all(bytes.parent().unwrap()).unwrap();
            std::fs::write(&bytes, b"bytes").unwrap();

            let relocation = relocate_bytes(root.path(), false).unwrap();

            assert_eq!(relocation.moves.len(), 1);
            let moved = root.path().join("documents/Engagement").join(&slug);
            assert_eq!(std::fs::read(moved).unwrap(), b"bytes");
            assert!(!root.path().join("documents").join(kind).exists());
            assert_eq!(std::fs::read_to_string(&blob).unwrap(), yaml);
        }
    }

    /// A pointer filed beside the Project's own documents, and bytes that
    /// already sit where their pointer places them, are left alone.
    #[test]
    fn migration_leaves_sibling_and_already_placed_bytes_alone() {
        let root = checkout_with_pointer("invoices/INV-1.pdf", None);
        let own = root.path().join("blobs/evidence/photo.pdf.yaml");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        std::fs::write(&own, migration_pointer()).unwrap();
        let photo = root.path().join("documents/evidence/photo.pdf");
        std::fs::create_dir_all(photo.parent().unwrap()).unwrap();
        std::fs::write(&photo, b"bytes").unwrap();
        let relocation = relocate_bytes(root.path(), false).unwrap();
        assert!(relocation.moves.is_empty());
        assert!(std::fs::read_to_string(&own)
            .unwrap()
            .contains("folder: evidence"));
        migrate_folder_tree(root.path(), false).unwrap();
        assert_eq!(std::fs::read(&photo).unwrap(), b"bytes");
        let live = [
            ("invoices/INV-1.pdf".into(), "exhibit".to_string()),
            ("evidence/photo.pdf".into(), "exhibit".to_string()),
        ];
        let moved = relocate_unpointed(root.path(), &live, &|_| false).unwrap();
        assert!(moved.is_empty());
    }
}
