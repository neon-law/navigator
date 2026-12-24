//! Deliver an explicit set of generated pointers from an isolated Project worktree.
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};

use super::lifecycle::{git, git_text};

const MAIN: &str = "refs/remotes/origin/main";

pub fn require_checkout(root: &Path) -> Result<PathBuf> {
    let root = root.canonicalize().context("resolve Project checkout")?;
    let git_root = git_text(&root, &["rev-parse", "--show-toplevel"])?;
    ensure!(
        Path::new(&git_root).canonicalize()? == root,
        "--land requires the Project repository root"
    );
    ensure!(
        super::manifest::read(&root).is_some_and(|manifest| manifest.project.is_some()),
        "--land requires a Project checkout"
    );
    Ok(root)
}

struct SelectedPointer {
    relative: String,
    bytes: Option<Vec<u8>>,
    removal_base: Option<Vec<u8>>,
}

fn selected_pointers(root: &Path, paths: &[PathBuf]) -> Result<Vec<SelectedPointer>> {
    let mut selected = std::collections::BTreeMap::new();
    crate::document_sync::ensure_documents_tree_is_safe(&root.join("blobs"))?;
    for path in paths {
        let path = crate::document_read::lexical(root, path);
        let relative = path.strip_prefix(root)?;
        ensure!(
            relative.starts_with("blobs")
                && relative.extension().is_some_and(|ext| ext == "yaml")
                && crate::document_sync::slug_for_pointer(relative).is_some(),
            "pointer landing accepts only generated YAML under blobs/"
        );
        crate::document_sync::ensure_document_path_is_safe(root, &path, false, true)?;
        let bytes = std::fs::read(&path)?;
        let text = std::str::from_utf8(&bytes).context("the staged pointer is not UTF-8")?;
        model::document_pointers::DocumentPointer::from_yaml(text)?;
        selected.insert(crate::document_sync::slash_path(relative)?, bytes);
    }
    Ok(selected
        .into_iter()
        .map(|(relative, bytes)| SelectedPointer {
            relative,
            bytes: Some(bytes),
            removal_base: None,
        })
        .collect())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Delivery {
    Verified,
    AlreadyPresent,
}

pub async fn land(root: &Path, paths: &[PathBuf]) -> Result<Delivery> {
    if paths.is_empty() {
        println!("No generated pointers to land.");
        return Ok(Delivery::AlreadyPresent);
    }
    let root = require_checkout(root)?;
    let pointers = selected_pointers(&root, paths)?;
    land_selected(&root, &pointers).await
}

/// Confirm that a Project has a repository to receive a Pointer removal.
pub(crate) async fn prepare_removals(root: &Path) -> Result<()> {
    let root = require_checkout(root)?;
    refresh_source(&root).await
}

/// Land only the confirmed removals, even if sync repaired other files locally.
pub(crate) async fn land_removals(
    root: &Path,
    client: &crate::remote::DocumentClient,
    slugs: &[String],
) -> Result<()> {
    if slugs.is_empty() {
        return Ok(());
    }
    let root = require_checkout(root)?;
    refresh_source(&root).await?;
    let mut removals = Vec::new();
    for slug in slugs {
        for extension in crate::document_sync::POINTER_READ_EXTENSIONS {
            let relative = format!("blobs/{slug}.{extension}");
            let Some(bytes) = revision_bytes(&root, &relative) else {
                continue;
            };
            let pointer =
                model::document_pointers::DocumentPointer::from_yaml(std::str::from_utf8(&bytes)?)?;
            let chain = client.list_revisions(slug).await?;
            ensure!(
                chain
                    .revisions
                    .iter()
                    .all(|revision| revision.deleted_at.is_some())
                    && chain
                        .revisions
                        .iter()
                        .any(|revision| revision.asset_id == pointer.current_version.asset_id),
                "the live chain at {slug} no longer matches the confirmed removal"
            );
            removals.push(SelectedPointer {
                relative,
                bytes: None,
                removal_base: Some(bytes),
            });
        }
    }
    if !removals.is_empty() {
        land_from_fetched_source(&root, &removals).await?;
    }
    Ok(())
}

async fn land_selected(root: &Path, pointers: &[SelectedPointer]) -> Result<Delivery> {
    refresh_source(root).await?;
    land_from_fetched_source(root, pointers).await
}

async fn refresh_source(root: &Path) -> Result<()> {
    let origin = git_text(root, &["remote", "get-url", "origin"])?;
    super::workspace::verify_checkout_binding(root, &origin).await?;
    git_text(
        root,
        &[
            "fetch",
            "--no-tags",
            "origin",
            "+refs/heads/main:refs/remotes/origin/main",
        ],
    )
    .context("refresh the Project's origin/main")?;
    Ok(())
}

async fn land_from_fetched_source(root: &Path, pointers: &[SelectedPointer]) -> Result<Delivery> {
    if pointers
        .iter()
        .all(|pointer| revision_bytes(root, &pointer.relative) == pointer.bytes)
    {
        println!("All generated pointers are already on origin/main.");
        finish_checkout(root)?;
        return Ok(Delivery::AlreadyPresent);
    }
    let scratch = tempfile::tempdir().context("prepare isolated Project landing worktree")?;
    let checkout = scratch.path().join("checkout");
    let checkout_arg = checkout.to_str().context("unsupported worktree path")?;
    git_text(
        root,
        &["worktree", "add", "--detach", "--", checkout_arg, MAIN],
    )?;
    let result = async {
        let working = super::manifest::read(root).context("read source checkout manifest")?;
        let reviewed = super::manifest::read(&checkout).context("read origin/main manifest")?;
        ensure!(
            working.project == reviewed.project
                && working.host == reviewed.host
                && working.firm == reviewed.firm
                && working.brand == reviewed.brand,
            "origin/main is bound to a different Project, host, Firm, or Brand"
        );
        land_isolated(&checkout, pointers).await
    }
    .await;
    // A failed remote review keeps its topic branch for the existing push resume command.
    let cleanup = git_text(root, &["worktree", "remove", "--force", "--", checkout_arg]);
    match (result, cleanup) {
        (Ok(()), Ok(_)) => {
            git_text(
                root,
                &[
                    "fetch",
                    "--no-tags",
                    "origin",
                    "+refs/heads/main:refs/remotes/origin/main",
                ],
            )?;
            verify_published_pointers(root, pointers)?;
            finish_checkout(root)?;
            Ok(Delivery::Verified)
        }
        (Err(error), _) => Err(error.context("Pointer files remain in the source checkout")),
        (Ok(()), Err(error)) => {
            let retained = scratch.keep();
            Err(error.context(format!(
                "Review completed; isolated worktree retained at {}",
                retained.display()
            )))
        }
    }
}

fn verify_published_pointers(root: &Path, pointers: &[SelectedPointer]) -> Result<()> {
    for pointer in pointers {
        ensure!(
            revision_bytes(root, &pointer.relative) == pointer.bytes,
            "the published Project revision does not contain the exact pointer: {}",
            pointer.relative
        );
    }
    Ok(())
}

async fn land_isolated(checkout: &Path, pointers: &[SelectedPointer]) -> Result<()> {
    for pointer in pointers {
        let path = checkout.join(&pointer.relative);
        crate::document_sync::ensure_documents_tree_is_safe(&checkout.join("blobs"))?;
        if let Some(bytes) = &pointer.bytes {
            crate::files::create_parent(&path)?;
            crate::document_sync::ensure_document_path_is_safe(checkout, &path, true, true)?;
            std::fs::write(path, bytes)?;
        } else {
            crate::document_sync::ensure_document_path_is_safe(checkout, &path, false, true)?;
            ensure!(
                pointer.removal_base.as_deref() == Some(std::fs::read(&path)?.as_slice()),
                "origin/main changed {} after its removal was verified",
                pointer.relative
            );
            std::fs::remove_file(path)?;
        }
    }
    let branch = format!("push/document-{}", uuid::Uuid::now_v7());
    super::push::dispatch(
        checkout,
        "main",
        Some(&branch),
        "Update Project document Pointers",
        None,
        false,
    )
    .await
    .with_context(|| format!("If the topic already exists, resume repository push on {branch}"))
}

fn revision_bytes(root: &Path, path: &str) -> Option<Vec<u8>> {
    let target = format!("{MAIN}:{path}");
    git(root, &["cat-file", "blob", &target])
        .ok()
        .filter(|output| output.status.success())
        .map(|output| output.stdout)
}

fn dirty_paths(root: &Path) -> Result<Vec<String>> {
    let output = git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
    )?;
    ensure!(
        output.status.success(),
        "cannot inspect local working changes"
    );
    let status = std::str::from_utf8(&output.stdout).context("checkout paths must be UTF-8")?;
    status
        .split_terminator('\0')
        .map(|entry| {
            let path = entry.get(3..).context("invalid Git status record")?;
            ensure!(!path.is_empty(), "invalid empty Git status path");
            Ok(path.to_owned())
        })
        .collect()
}

fn all_match_upstream(root: &Path, paths: &[String]) -> bool {
    paths.iter().all(|relative| {
        let local = root.join(relative);
        let metadata = local.symlink_metadata();
        if metadata
            .as_ref()
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            let path = Path::new(relative);
            return path.starts_with("blobs")
                && crate::document_sync::slug_for_pointer(path).is_some()
                && git(root, &["cat-file", "-e", &format!("HEAD:{relative}")])
                    .is_ok_and(|result| result.status.success())
                && revision_bytes(root, relative).is_none()
                && [MAIN, "HEAD"].iter().any(|revision| {
                    git(
                        root,
                        &[
                            "--literal-pathspecs",
                            "diff",
                            "--cached",
                            "--quiet",
                            revision,
                            "--",
                            relative,
                        ],
                    )
                    .is_ok_and(|result| result.status.success())
                });
        }
        let Ok(metadata) = metadata else {
            return false;
        };
        if !metadata.is_file()
            || crate::document_sync::ensure_document_path_is_safe(root, &local, false, true)
                .is_err()
        {
            return false;
        }
        let Some(remote) = revision_bytes(root, relative) else {
            return false;
        };
        let index = git(
            root,
            &[
                "--literal-pathspecs",
                "diff",
                "--cached",
                "--quiet",
                MAIN,
                "--",
                relative,
            ],
        );
        let index_matches = index.is_ok_and(|result| result.status.success());
        let unstaged = git(
            root,
            &[
                "--literal-pathspecs",
                "diff",
                "--cached",
                "--quiet",
                "--",
                relative,
            ],
        );
        let index_unchanged = unstaged.is_ok_and(|result| result.status.success());
        (index_matches || index_unchanged)
            && std::fs::read(local).is_ok_and(|bytes| bytes == remote)
    })
}

fn can_fast_forward(root: &Path) -> bool {
    git_text(root, &["symbolic-ref", "--short", "HEAD"]).is_ok_and(|branch| branch == "main")
        && git(root, &["merge-base", "--is-ancestor", "HEAD", MAIN])
            .is_ok_and(|result| result.status.success())
}

pub(super) fn stale_checkout(root: &Path) -> bool {
    can_fast_forward(root)
        && git_text(root, &["rev-list", "--count", &format!("HEAD..{MAIN}")])
            .is_ok_and(|count| count != "0")
        && dirty_paths(root)
            .is_ok_and(|paths| !paths.is_empty() && all_match_upstream(root, &paths))
}

pub(crate) fn reconcile_local(root: &Path, apply: bool) -> Result<()> {
    let root = require_checkout(root)?;
    if stale_checkout(&root) {
        if apply {
            finish_checkout(&root)?;
        } else {
            println!(
                "Local changes already match fetched origin/main. Use --apply to fast-forward and retain a backup stash."
            );
        }
    } else {
        ensure!(
            !apply,
            "no duplicate local edits on a fast-forwardable main"
        );
        println!("No duplicate local edits on a fast-forwardable main.");
    }
    Ok(())
}

fn finish_checkout(root: &Path) -> Result<()> {
    if !can_fast_forward(root) {
        println!("The review merged. Local fast-forward requires main with no divergent commits.");
        return Ok(());
    }
    let paths = dirty_paths(root)?;
    if !all_match_upstream(root, &paths) {
        println!(
            "The review merged. Local work has additional changes; the checkout is preserved."
        );
        return Ok(());
    }
    let backup = if paths.is_empty() {
        None
    } else {
        let old = git_text(root, &["rev-parse", "--verify", "refs/stash"]).ok();
        let mut arguments = vec![
            "--literal-pathspecs",
            "stash",
            "push",
            "--include-untracked",
            "-m",
            "Navigator: changes already on origin/main",
            "--",
        ];
        arguments.extend(paths.iter().map(String::as_str));
        git_text(root, &arguments)
            .context("save a backup of local changes already on origin/main")?;
        let saved = git_text(root, &["rev-parse", "--verify", "refs/stash"])?;
        ensure!(
            Some(&saved) != old.as_ref(),
            "Git did not create the expected backup"
        );
        println!("Saved local changes in Git stash {saved}.");
        Some(saved)
    };
    match git_text(root, &["merge", "--ff-only", MAIN]) {
        Ok(_) => {
            println!("Local main now matches origin/main.");
            Ok(())
        }
        Err(error) => {
            if let Some(backup) = backup {
                git_text(root, &["stash", "apply", "--index", &backup])
                    .with_context(|| format!("Local fast-forward failed: {error:#}. Restore from stash {backup} if needed"))?;
            }
            Err(error.context("The review merged; could not fast-forward local main"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_forge;

    #[test]
    fn receipt_requires_the_exact_pointer_on_published_main() {
        let fixture = setup();
        let root = fixture.path();
        std::fs::create_dir(root.join("blobs")).unwrap();
        let path = "blobs/synthetic.eml.yaml";
        std::fs::write(root.join(path), b"published pointer").unwrap();
        git_text(root, &["add", "--", path]).unwrap();
        git_text(root, &["commit", "-m", "publish fixture pointer"]).unwrap();
        git_text(root, &["update-ref", MAIN, "HEAD"]).unwrap();

        let pointer = |bytes: &[u8]| SelectedPointer {
            relative: path.into(),
            bytes: Some(bytes.to_vec()),
            removal_base: None,
        };
        assert!(verify_published_pointers(root, &[pointer(b"published pointer")]).is_ok());
        assert!(verify_published_pointers(root, &[pointer(b"revised pointer")]).is_err());
        git_text(root, &["update-ref", MAIN, "HEAD^"]).unwrap();
        assert!(verify_published_pointers(root, &[pointer(b"published pointer")]).is_err());
    }

    fn setup() -> tempfile::TempDir {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        git_text(root, &["init", "--quiet", "--initial-branch=main"]).unwrap();
        for (key, value) in [
            ("commit.gpgsign", "false"),
            ("user.name", "Synthetic"),
            ("user.email", "synthetic@example.test"),
        ] {
            git_text(root, &["config", key, value]).unwrap();
        }
        std::fs::write(root.join("navigator.yaml"), "project: synthetic\n").unwrap();
        git_text(root, &["add", "navigator.yaml"]).unwrap();
        git_text(root, &["commit", "-m", "base"]).unwrap();
        fixture
    }

    #[test]
    fn reapply_duplicate_changes_fast_forwards_and_preserves_a_git_backup() {
        let fixture = setup();
        let root = fixture.path();
        let base = git_text(root, &["rev-parse", "HEAD"]).unwrap();
        git_text(root, &["switch", "-c", "reviewed"]).unwrap();
        std::fs::write(root.join("proof.txt"), "synthetic revision\n").unwrap();
        git_text(root, &["add", "proof.txt"]).unwrap();
        git_text(root, &["commit", "-m", "merged"]).unwrap();
        let merged = git_text(root, &["rev-parse", "HEAD"]).unwrap();
        git_text(root, &["update-ref", MAIN, &merged]).unwrap();
        git_text(root, &["switch", "main"]).unwrap();
        std::fs::write(root.join("proof.txt"), "synthetic revision\n").unwrap();
        std::fs::write(root.join("other.txt"), "other work\n").unwrap();
        assert!(!stale_checkout(root));
        assert!(reconcile_local(root, true).is_err());
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), base);
        std::fs::remove_file(root.join("other.txt")).unwrap();
        assert!(stale_checkout(root));
        reconcile_local(root, false).unwrap();
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), base);
        reconcile_local(root, true).unwrap();
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), merged);
        let backup = git_text(root, &["show", "refs/stash^3:proof.txt"]).unwrap();
        assert_eq!(backup, "synthetic revision");
        assert!(dirty_paths(root).unwrap().is_empty());
    }

    #[test]
    fn selection_refuses_raw_bytes_and_carries_only_named_validated_pointers() {
        let fixture = setup();
        let root = fixture.path();
        let pointer = serde_json::json!({
            "kind": "pleading", "visibility": "internal",
            "current_version": { "version": 1, "asset_id": uuid::Uuid::max(),
                "created_at": "2026-01-01T00:00:00Z", "sha256": "a".repeat(64), "size_bytes": 1 }
        });
        let yaml = serde_yaml::to_string(&pointer).unwrap();
        for relative in [
            "blobs/first.pdf.yaml",
            "blobs/other.pdf.yaml",
            "documents/first.pdf",
        ] {
            let path = root.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, &yaml).unwrap();
        }
        let first = selected_pointers(root, &[root.join("blobs/first.pdf.yaml")]).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].relative, "blobs/first.pdf.yaml");
        assert!(selected_pointers(root, &[root.join("documents/first.pdf")]).is_err());
    }

    fn pointer_yaml() -> String {
        serde_yaml::to_string(&serde_json::json!({
            "kind": "pleading", "visibility": "internal",
            "current_version": { "version": 1, "asset_id": uuid::Uuid::max(),
                "created_at": "2026-01-01T00:00:00Z", "sha256": "a".repeat(64), "size_bytes": 1 }
        }))
        .unwrap()
    }

    /// A checkout whose bare `origin` (at `origin`) main carries
    /// `origin_manifest` and, when asked, the pointer the tests land.
    fn published(origin: &Path, origin_manifest: &str, pointer: bool) -> tempfile::TempDir {
        let fixture = setup();
        let root = fixture.path();
        git_text(
            root,
            &["init", "--quiet", "--bare", origin.to_str().unwrap()],
        )
        .unwrap();
        std::fs::write(root.join("navigator.yaml"), origin_manifest).unwrap();
        if pointer {
            std::fs::create_dir_all(root.join("blobs")).unwrap();
            std::fs::write(root.join("blobs/first.pdf.yaml"), pointer_yaml()).unwrap();
        }
        git_text(root, &["add", "-A"]).unwrap();
        git_text(root, &["commit", "-m", "published"]).unwrap();
        git_text(root, &["remote", "add", "origin", origin.to_str().unwrap()]).unwrap();
        git_text(root, &["push", "--quiet", "origin", "main"]).unwrap();
        fixture
    }

    async fn bound_site(
        origin: &Path,
    ) -> (wiremock::MockServer, crate::projects::test_login::Login) {
        let id = uuid::Uuid::new_v4();
        let (server, login) = crate::projects::test_login::site(
            serde_json::json!([{ "id": id, "code": "synthetic" }]),
        )
        .await;
        crate::projects::test_login::answer(
            &server,
            "GET",
            &format!("/app/api/projects/{id}"),
            200,
            serde_json::json!({
                "code": "synthetic", "status": "open", "firm_id": null, "brand": "neon",
                "repository_remotes": { "origin": origin.to_str().unwrap(),
                    "github": null, "forgejo": null, "forgejo_status": "verified" },
            }),
        )
        .await;
        (server, login)
    }

    /// A Project checkout on a loopback forge, bound to a live site that
    /// serves one document.
    struct Bound {
        forge: test_forge::TestForge,
        slug: std::sync::Arc<std::sync::Mutex<String>>,
        project: uuid::Uuid,
        root: PathBuf,
        site: wiremock::MockServer,
        _login: crate::projects::test_login::Login,
    }

    async fn bound() -> Bound {
        let forge = test_forge::TestForge::start("firm/synthetic").await;
        let project = uuid::Uuid::from_u128(1);
        let (site, login) = crate::projects::test_login::site(
            serde_json::json!([{ "id": project, "code": "synthetic" }]),
        )
        .await;
        test_forge::bind(&site, project, "synthetic", &forge.remote()).await;
        let asset = uuid::Uuid::from_u128(2);
        let slug = test_forge::document(&site, project, asset, "memo.pdf", b"synthetic").await;
        let manifest = format!(
            "version: \"{}\"\nproject:\n  host: {}\n  name: synthetic\n",
            env!("CARGO_PKG_VERSION"),
            site.uri()
        );
        let root = forge.checkout("synthetic", &[("navigator.yaml", &manifest)]);
        Bound {
            forge,
            slug,
            project,
            root,
            site,
            _login: login,
        }
    }

    /// Write the live document's Pointer into the checkout.
    async fn generate(root: &Path) {
        let outcome = crate::projects::document_check::run(root, false, false)
            .await
            .unwrap();
        assert!(outcome.errors.is_empty());
        assert!(root.join("blobs/memo.pdf.yaml").is_file());
    }

    /// A generated Pointer goes through its own signed review, reaches main,
    /// and leaves the source checkout on the merged main with no local change.
    #[tokio::test]
    async fn a_generated_pointer_lands_through_a_review_and_is_verified_on_main() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_generated_pointer_lands_through_a_review_and_is_verified_on_main"
        )) {
            return;
        }
        let bound = bound().await;
        let root = &bound.root;
        generate(root).await;
        let base = bound.forge.main();
        let pointer = [PathBuf::from("blobs/memo.pdf.yaml")];
        assert_eq!(land(root, &pointer).await.unwrap(), Delivery::Verified);
        let main = bound.forge.main();
        assert_ne!(main, base);
        assert!(test_forge::holds(
            &bound.forge.bare,
            &main,
            "blobs/memo.pdf.yaml"
        ));
        assert_eq!(bound.forge.titles(), ["Update Project document Pointers"]);
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), main);
        assert!(dirty_paths(root).unwrap().is_empty());
        assert_eq!(
            git_text(root, &["worktree", "list"])
                .unwrap()
                .lines()
                .count(),
            1
        );
        // The same Pointer again needs no second review.
        assert_eq!(
            land(root, &pointer).await.unwrap(),
            Delivery::AlreadyPresent
        );
        assert_eq!(bound.forge.titles().len(), 1);
    }

    /// Only a chain whose every revision is retired loses its Pointer, and the
    /// removal lands through a review like any other change.
    #[tokio::test]
    async fn a_confirmed_removal_lands_and_a_live_chain_keeps_its_pointer() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_confirmed_removal_lands_and_a_live_chain_keeps_its_pointer"
        )) {
            return;
        }
        let bound = bound().await;
        let root = &bound.root;
        generate(root).await;
        land(root, &[PathBuf::from("blobs/memo.pdf.yaml")])
            .await
            .unwrap();
        let client =
            crate::remote::DocumentClient::for_check_tests(bound.site.uri(), bound.project);
        let selected = ["memo.pdf".to_string()];
        prepare_removals(root).await.unwrap();
        land_removals(root, &client, &[]).await.unwrap();
        let error = land_removals(root, &client, &selected).await.unwrap_err();
        assert!(error.to_string().contains("no longer matches"));
        assert_eq!(bound.forge.titles().len(), 1);

        bound.slug.lock().unwrap().clear();
        // A slug with no Pointer on main has nothing to remove.
        land_removals(root, &client, &["other.pdf".to_string()])
            .await
            .unwrap();
        assert_eq!(bound.forge.titles().len(), 1);
        land_removals(root, &client, &selected).await.unwrap();
        assert_eq!(bound.forge.titles().len(), 2);
        let main = bound.forge.main();
        assert!(!test_forge::holds(
            &bound.forge.bare,
            &main,
            "blobs/memo.pdf.yaml"
        ));
        assert!(!root.join("blobs/memo.pdf.yaml").exists());
    }

    /// A Pointer that main changed after its removal was verified is kept.
    #[tokio::test]
    async fn a_removal_is_refused_when_main_changed_the_pointer() {
        let fixture = setup();
        let root = fixture.path();
        std::fs::create_dir(root.join("blobs")).unwrap();
        std::fs::write(root.join("blobs/first.pdf.yaml"), pointer_yaml()).unwrap();
        let removal = SelectedPointer {
            relative: "blobs/first.pdf.yaml".into(),
            bytes: None,
            removal_base: Some(b"an earlier Pointer".to_vec()),
        };
        let error = land_isolated(root, &[removal]).await.unwrap_err();
        assert!(error.to_string().contains("after its removal was verified"));
        assert!(root.join("blobs/first.pdf.yaml").is_file());
    }

    #[tokio::test]
    async fn nothing_to_land_succeeds_without_reading_the_checkout() {
        land(Path::new("/nonexistent"), &[]).await.unwrap();
    }

    #[test]
    fn landing_requires_the_project_repository_root() {
        let fixture = setup();
        let root = fixture.path();
        std::fs::create_dir(root.join("nested")).unwrap();
        let error = require_checkout(&root.join("nested")).unwrap_err();
        assert!(error.to_string().contains("repository root"), "{error:#}");
        std::fs::write(root.join("navigator.yaml"), "version: 26.11.1\n").unwrap();
        let error = require_checkout(root).unwrap_err();
        assert!(error.to_string().contains("Project checkout"), "{error:#}");
        let error = reconcile_local(root, false).unwrap_err();
        assert!(error.to_string().contains("Project checkout"), "{error:#}");
    }

    #[tokio::test]
    async fn pointers_already_on_origin_main_fast_forward_without_a_review() {
        let remote = tempfile::tempdir().unwrap();
        let origin = remote.path().join("origin.git");
        let (site, _login) = bound_site(&origin).await;
        let manifest = format!("host: {}\nproject: synthetic\n", site.uri());
        let fixture = published(&origin, &manifest, true);
        let root = fixture.path();
        land(root, &[PathBuf::from("blobs/first.pdf.yaml")])
            .await
            .unwrap();
        assert_eq!(
            git_text(root, &["rev-parse", "HEAD"]).unwrap(),
            git_text(root, &["rev-parse", MAIN]).unwrap()
        );
    }

    /// Git that cannot run ends the landing at the step that needed it, with
    /// the generated Pointer still in the checkout.
    #[tokio::test]
    async fn a_landing_stops_where_git_cannot_run() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_landing_stops_where_git_cannot_run"
        )) {
            return;
        }
        let bound = bound().await;
        let root = &bound.root;
        generate(root).await;
        let pointer = [PathBuf::from("blobs/memo.pdf.yaml")];
        let break_command = crate::projects::test_git::break_command;
        {
            let _broken = break_command(&["worktree", "add"]);
            assert!(land(root, &pointer).await.is_err());
            let _broken = break_command(&["status", "--porcelain=v1"]);
            assert!(dirty_paths(root).is_err());
        }
        assert!(root.join(&pointer[0]).is_file());
        assert!(bound.forge.titles().is_empty());
        // The review merges, and the read that would confirm it cannot run.
        let _broken = break_command(&["fetch", "--no-tags", "origin"]);
        assert!(land(root, &pointer).await.is_err());
    }

    #[tokio::test]
    async fn an_origin_main_bound_elsewhere_keeps_the_pointer_local() {
        let remote = tempfile::tempdir().unwrap();
        let origin = remote.path().join("origin.git");
        let (site, _login) = bound_site(&origin).await;
        let fixture = published(
            &origin,
            "host: https://other.test\nproject: synthetic\n",
            false,
        );
        let root = fixture.path();
        std::fs::write(
            root.join("navigator.yaml"),
            format!("host: {}\nproject: synthetic\n", site.uri()),
        )
        .unwrap();
        git_text(root, &["commit", "-qam", "bind host"]).unwrap();
        std::fs::create_dir_all(root.join("blobs")).unwrap();
        std::fs::write(root.join("blobs/first.pdf.yaml"), pointer_yaml()).unwrap();
        let error = land(root, &[PathBuf::from("blobs/first.pdf.yaml")])
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("Pointer files remain"), "{message}");
        assert!(message.contains("different Project"), "{message}");
        assert!(root.join("blobs/first.pdf.yaml").is_file());
        let worktrees = git_text(root, &["worktree", "list", "--porcelain"]).unwrap();
        assert_eq!(worktrees.matches("worktree ").count(), 1, "{worktrees}");
    }

    /// A pointer missing from origin/main is written into the isolated
    /// worktree and handed to the review lane; a lane that cannot deliver
    /// leaves the pointer in the source checkout and removes the worktree.
    #[tokio::test]
    async fn an_undeliverable_review_keeps_the_pointer_local_and_removes_the_worktree() {
        let remote = tempfile::tempdir().unwrap();
        let origin = remote.path().join("origin.git");
        let (site, _login) = bound_site(&origin).await;
        let manifest = format!("host: {}\nproject: synthetic\n", site.uri());
        let fixture = published(&origin, &manifest, false);
        let root = fixture.path();
        std::fs::create_dir_all(root.join("blobs")).unwrap();
        std::fs::write(root.join("blobs/first.pdf.yaml"), pointer_yaml()).unwrap();
        let error = land(root, &[PathBuf::from("blobs/first.pdf.yaml")])
            .await
            .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains("Pointer files remain"), "{message}");
        assert!(message.contains("resume repository push"), "{message}");
        assert!(root.join("blobs/first.pdf.yaml").is_file());
        let worktrees = git_text(root, &["worktree", "list", "--porcelain"]).unwrap();
        assert_eq!(worktrees.matches("worktree ").count(), 1, "{worktrees}");
        assert!(revision_bytes(root, "blobs/first.pdf.yaml").is_none());
    }

    #[test]
    fn finishing_fast_forwards_a_pointer_removal_that_already_landed() {
        let fixture = setup();
        let root = fixture.path();
        let relative = "blobs/retired.pdf.yaml";
        std::fs::create_dir(root.join("blobs")).unwrap();
        std::fs::write(root.join(relative), pointer_yaml()).unwrap();
        git_text(root, &["add", "--", relative]).unwrap();
        git_text(root, &["commit", "-m", "File Pointer"]).unwrap();
        git_text(root, &["switch", "-c", "reviewed"]).unwrap();
        git_text(root, &["rm", "--", relative]).unwrap();
        git_text(root, &["commit", "-m", "Remove retired Pointer"]).unwrap();
        let merged = git_text(root, &["rev-parse", "HEAD"]).unwrap();
        git_text(root, &["update-ref", MAIN, &merged]).unwrap();
        git_text(root, &["switch", "main"]).unwrap();
        std::fs::remove_file(root.join(relative)).unwrap();

        assert!(stale_checkout(root));
        finish_checkout(root).unwrap();
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), merged);
        assert!(dirty_paths(root).unwrap().is_empty());
    }

    #[test]
    fn finishing_preserves_a_diverged_or_extra_local_change() {
        let fixture = setup();
        let root = fixture.path();
        git_text(root, &["update-ref", MAIN, "HEAD"]).unwrap();
        std::fs::write(root.join("extra.txt"), "local only\n").unwrap();
        finish_checkout(root).unwrap();
        assert!(root.join("extra.txt").is_file());
        assert_eq!(dirty_paths(root).unwrap(), ["extra.txt"]);
        reconcile_local(root, false).unwrap();
        assert!(reconcile_local(root, true).is_err());
        std::os::unix::fs::symlink("extra.txt", root.join("link.txt")).unwrap();
        assert!(!all_match_upstream(root, &["link.txt".to_owned()]));
        assert!(!all_match_upstream(root, &["absent.txt".to_owned()]));
        std::fs::remove_file(root.join("link.txt")).unwrap();
        git_text(root, &["switch", "-qc", "topic"]).unwrap();
        assert!(!can_fast_forward(root));
        finish_checkout(root).unwrap();
        assert!(!stale_checkout(root));
    }

    /// A review that merged while its worktree could not be removed says
    /// where the worktree is and leaves the source checkout for a retry.
    #[tokio::test]
    async fn a_worktree_that_cannot_be_removed_is_named_after_the_merge() {
        use std::os::unix::fs::PermissionsExt as _;
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_worktree_that_cannot_be_removed_is_named_after_the_merge"
        )) {
            return;
        }
        let bound = bound().await;
        let root = &bound.root;
        generate(root).await;
        let hooks = tempfile::tempdir().unwrap();
        let hook = hooks.path().join("post-checkout");
        std::fs::write(&hook, "#!/bin/sh\ngit worktree lock \"$PWD\" || true\n").unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
        let hooks = hooks.path().to_str().unwrap();
        git_text(root, &["config", "core.hooksPath", hooks]).unwrap();
        let head = git_text(root, &["rev-parse", "HEAD"]).unwrap();
        let error = land(root, &[PathBuf::from("blobs/memo.pdf.yaml")])
            .await
            .unwrap_err();
        assert!(error.to_string().contains("isolated worktree retained at"));
        let main = bound.forge.main();
        assert!(test_forge::holds(
            &bound.forge.bare,
            &main,
            "blobs/memo.pdf.yaml"
        ));
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), head);
        assert!(root.join("blobs/memo.pdf.yaml").is_file());
        let worktrees = git_text(root, &["worktree", "list", "--porcelain"]).unwrap();
        let retained = worktrees
            .lines()
            .filter_map(|line| line.strip_prefix("worktree "))
            .next_back()
            .unwrap();
        std::fs::remove_dir_all(Path::new(retained).parent().unwrap()).unwrap();
    }

    fn hook(name: &str, script: &str) -> tempfile::TempDir {
        let hooks = tempfile::tempdir().unwrap();
        crate::media_transcribe::tests::fake_tool(hooks.path(), name, script);
        hooks
    }

    /// After the merge, a source checkout that cannot take origin/main says so.
    #[tokio::test]
    async fn a_merge_the_source_checkout_cannot_fetch_is_an_error() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_merge_the_source_checkout_cannot_fetch_is_an_error"
        )) {
            return;
        }
        let bound = bound().await;
        let root = &bound.root;
        generate(root).await;
        let hooks = hook(
            "reference-transaction",
            r#"case "$GIT_DIR" in *worktrees*) exit 0 ;; esac
[ "$1" = prepared ] || exit 0
! grep -q refs/remotes/origin/main"#,
        );
        let hooks = hooks.path().to_str().unwrap();
        git_text(root, &["config", "core.hooksPath", hooks]).unwrap();
        let head = git_text(root, &["rev-parse", "HEAD"]).unwrap();
        let error = land(root, &[PathBuf::from("blobs/memo.pdf.yaml")])
            .await
            .unwrap_err();
        assert!(
            !format!("{error:#}").contains("Pointer files remain"),
            "{error:#}"
        );
        let main = bound.forge.main();
        assert!(test_forge::holds(
            &bound.forge.bare,
            &main,
            "blobs/memo.pdf.yaml"
        ));
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), head);
    }

    /// A refused fast-forward whose backup cannot be put back names the stash.
    #[test]
    fn a_backup_that_cannot_be_restored_is_named() {
        let fixture = setup();
        let root = fixture.path();
        git_text(root, &["switch", "-c", "reviewed"]).unwrap();
        std::fs::write(root.join("other.txt"), "reviewed\n").unwrap();
        git_text(root, &["add", "other.txt"]).unwrap();
        git_text(root, &["commit", "-m", "merged"]).unwrap();
        git_text(root, &["update-ref", MAIN, "HEAD"]).unwrap();
        git_text(root, &["switch", "main"]).unwrap();
        // The refused branch update leaves the merged file in the way.
        let hooks = hook(
            "reference-transaction",
            r#"[ "$1" = prepared ] || exit 0
while read -r old new name; do
  [ "$name" = refs/heads/main ] && [ "$old" != "$new" ] && exit 1
done
exit 0"#,
        );
        let hooks = hooks.path().to_str().unwrap();
        git_text(root, &["config", "core.hooksPath", hooks]).unwrap();
        std::fs::write(root.join("other.txt"), "reviewed\n").unwrap();
        let error = format!("{:#}", finish_checkout(root).unwrap_err());
        assert!(error.contains("Restore from stash"), "{error}");
        let backup = git_text(root, &["rev-parse", "refs/stash"]).unwrap();
        assert!(error.contains(&backup), "{error}");
    }

    #[test]
    fn a_path_below_a_file_never_matches_upstream() {
        let fixture = setup();
        let root = fixture.path();
        std::fs::write(root.join("plain"), "file").unwrap();
        assert!(!all_match_upstream(root, &["plain/below".into()]));
    }

    /// A fast-forward Git refuses puts the backed-up local work back.
    #[test]
    fn a_refused_fast_forward_restores_the_local_work_it_backed_up() {
        let fixture = setup();
        let root = fixture.path();
        let base = git_text(root, &["rev-parse", "HEAD"]).unwrap();
        git_text(root, &["switch", "-c", "reviewed"]).unwrap();
        std::fs::write(root.join("other.txt"), "reviewed\n").unwrap();
        git_text(root, &["add", "other.txt"]).unwrap();
        git_text(root, &["commit", "-m", "merged"]).unwrap();
        git_text(root, &["update-ref", MAIN, "HEAD"]).unwrap();
        git_text(root, &["switch", "main"]).unwrap();
        // This checkout takes only signed commits, and the fixture's is unsigned.
        git_text(root, &["config", "merge.verifySignatures", "true"]).unwrap();
        let error = finish_checkout(root).unwrap_err();
        assert!(error.to_string().contains("could not fast-forward"));
        let stash = ["rev-parse", "--verify", "refs/stash"];
        assert!(
            git_text(root, &stash).is_err(),
            "nothing local was backed up"
        );
        std::fs::write(root.join("other.txt"), "reviewed\n").unwrap();
        let error = finish_checkout(root).unwrap_err();
        assert!(error.to_string().contains("could not fast-forward"));
        assert_eq!(git_text(root, &["rev-parse", "HEAD"]).unwrap(), base);
        assert_eq!(
            std::fs::read_to_string(root.join("other.txt")).unwrap(),
            "reviewed\n"
        );
    }
}
