//! Bring an existing Project's editable Jujutsu change onto its verified main.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{ensure, Context, Result};
use serde_yaml::{Mapping, Value};

use super::watch::{
    checkout_commit, command, manifest_matches, verified_project_origin, verify_release_remotes,
    visible_projects,
};

const EDITABLE: &str = "@ & heads(@::) & ~bookmarks() & ~tags() & description(exact:\"\")";
const CONFLICT_PATHS: &str = "json(self.conflicted_files().map(|entry| entry.path()))";
const FORMAT_PATHS: &str = r#"json(self.diff().files().filter(|entry| entry.status() == "added" || entry.path().display() == "navigator.yaml").map(|entry| entry.path()))"#;

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Moved,
    AlreadyCurrent,
    NothingLeft,
    NeedsReview(Vec<String>),
}

pub(crate) async fn run(workspace: Option<&Path>, host: Option<&str>) -> ExitCode {
    match catch_up(workspace, host).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("navigator project catch-up: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn catch_up(workspace: Option<&Path>, host: Option<&str>) -> Result<bool> {
    let current = std::env::current_dir()?;
    let selected = if workspace.is_none() {
        Some(crate::document_sync::read_manifest(&current)?)
    } else {
        None
    };
    let (base, token) = crate::remote::resolve(
        host.or_else(|| selected.as_ref().and_then(|(_, host)| host.as_deref())),
    )?;
    let directory = workspace.map(Path::canonicalize).transpose()?;
    let mut projects = visible_projects(&base, &token).await?;
    projects.sort_by(|left, right| left.code.cmp(&right.code));
    let mut matched = false;
    let mut clean = true;
    for project in projects {
        let closed = matches!(project.status.as_str(), "closed" | "archived");
        if !(closed || matches!(project.status.as_str(), "open" | "pitch"))
            || selected
                .as_ref()
                .is_some_and(|(code, _)| code != &project.code)
        {
            continue;
        }
        ensure!(
            model::workspace::is_valid_slug(&project.code),
            "invalid Project code"
        );
        let root = directory
            .as_ref()
            .map_or_else(|| current.clone(), |dir| dir.join(&project.code));
        if directory.is_some()
            && fs::symlink_metadata(&root)
                .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            continue;
        }
        matched = true;
        if closed {
            println!(
                "{}: skipped (the live Project is {}; its checkout stays on its release)",
                project.code, project.status
            );
            continue;
        }
        let result = async {
            verify_checkout(&root, &base, &project.code).await?;
            let origin = verified_project_origin(&project, &base, &token).await?;
            verify_release_remotes(&root, origin)?;
            let outcome = rebase_working_copy(&root).await?;
            if !matches!(outcome, Outcome::NeedsReview(_)) {
                verify_gates(&root, &base, &project.code).await?;
            }
            Ok::<_, anyhow::Error>(outcome)
        }
        .await;
        match result {
            Ok(Outcome::Moved) => println!("{}: moved", project.code),
            Ok(Outcome::AlreadyCurrent) => println!("{}: already on main", project.code),
            Ok(Outcome::NothingLeft) => println!("{}: nothing left", project.code),
            Ok(Outcome::NeedsReview(paths)) => {
                println!("{}: needs review", project.code);
                for path in paths {
                    println!("  {path}");
                }
                clean = false;
            }
            Err(error) => {
                eprintln!("{}: needs review ({error:#})", project.code);
                clean = false;
            }
        }
    }
    ensure!(
        matched,
        "no existing Project checkouts match the requested scope"
    );
    Ok(clean)
}

async fn verify_checkout(root: &Path, host: &str, code: &str) -> Result<()> {
    ensure!(
        root.canonicalize()? == root,
        "checkout path resolves outside its assigned directory"
    );
    ensure!(
        manifest_matches(root, host, code),
        "checkout manifest names another Project or host"
    );
    for path in [".git", ".jj"] {
        ensure!(
            fs::symlink_metadata(root.join(path)).is_ok_and(|metadata| metadata.is_dir()),
            "a colocated Jujutsu checkout is required"
        );
    }
    let actual = command(root, "jj", &["root"]).await?;
    ensure!(
        Path::new(actual.trim()).canonicalize()? == root,
        "Project directory is not the Jujutsu root"
    );
    Ok(())
}

async fn rebase_working_copy(root: &Path) -> Result<Outcome> {
    command(
        root,
        "jj",
        &["log", "--no-graph", "-r", "@", "-T", "commit_id"],
    )
    .await?;
    let conflicts = paths_at(root, CONFLICT_PATHS).await?;
    if !conflicts.is_empty() {
        return Ok(Outcome::NeedsReview(conflicts));
    }
    let previous = checkout_commit(root, "parents(@)").await?;
    let local = checkout_commit(root, EDITABLE).await?;
    ensure!(
        !local.is_empty() && previous.lines().count() == 1,
        "the working copy must be a single, unnamed change without bookmarks, tags, or descendants"
    );
    command(
        root,
        "jj",
        &[
            "--ignore-working-copy",
            "--config",
            "git.abandon-unreachable-commits=false",
            "git",
            "fetch",
            "--remote",
            "origin",
        ],
    )
    .await?;
    let main = checkout_commit(root, "present(main@origin)").await?;
    ensure!(
        !main.is_empty() && main.lines().count() == 1,
        "origin has no unambiguous main bookmark"
    );
    if previous != main {
        command(
            root,
            "git",
            &["merge-base", "--is-ancestor", &previous, &main],
        )
        .await
        .context("the working copy has other local history or main has diverged")?;
        let source = format!("({EDITABLE}) & {local}");
        command(root, "jj", &["rebase", "-r", &source, "--onto", &main]).await?;
        ensure!(
            checkout_commit(root, "parents(@)").await? == main,
            "the working copy changed during catch-up; retry from its current state"
        );
        resolve_compatible_conflicts(root, &previous, &local, &main).await?;
    }
    let conflicts = paths_at(root, CONFLICT_PATHS).await?;
    if !conflicts.is_empty() {
        return Ok(Outcome::NeedsReview(conflicts));
    }
    let candidates = paths_at(root, FORMAT_PATHS).await?;
    let format_paths: HashSet<PathBuf> = candidates
        .into_iter()
        .filter(|path| {
            path == "navigator.yaml"
                || path.starts_with("drafts/")
                || path.starts_with("templates/")
        })
        .map(|path| root.join(path))
        .collect();
    crate::source_format::apply_included(root, false, |path| format_paths.contains(path))?;
    command(
        root,
        "jj",
        &["log", "--no-graph", "-r", "@", "-T", "commit_id"],
    )
    .await?;
    let empty = checkout_commit(root, &format!("({EDITABLE}) & empty()")).await?;
    if empty.is_empty() {
        return Ok(if previous == main {
            Outcome::AlreadyCurrent
        } else {
            Outcome::Moved
        });
    }
    if previous != main {
        // A semantic conflict resolution can empty the change after rebase.
        let empty_change = format!("({EDITABLE}) & {empty} & empty() & ~conflicts()");
        command(root, "jj", &["abandon", &empty_change]).await?;
    }
    Ok(Outcome::NothingLeft)
}

async fn paths_at(root: &Path, template: &str) -> Result<Vec<String>> {
    let paths = command(
        root,
        "jj",
        &[
            "--ignore-working-copy",
            "--color",
            "never",
            "log",
            "--no-graph",
            "-r",
            "@",
            "-T",
            template,
        ],
    )
    .await?;
    serde_json::from_str(&paths).context("read Jujutsu paths")
}

async fn resolve_compatible_conflicts(
    root: &Path,
    old_base: &str,
    local: &str,
    main: &str,
) -> Result<()> {
    for path in paths_at(root, CONFLICT_PATHS).await? {
        let working = checkout_commit(root, "@ & conflicts()").await?;
        let fileset = format!("file:{}", serde_json::to_string(&path)?);
        let choice = if path == "navigator.yaml" {
            manifest_resolution(root, old_base, local, main, &path).await?
        } else if path.starts_with("blobs/")
            && Path::new(&path)
                .extension()
                .is_some_and(|ext| ext == "yaml")
        {
            pointer_resolution(root, local, main, &path).await?
        } else {
            None
        };
        if let Some(revision) = choice {
            let target = format!("@ & {working} & conflicts()");
            command(
                root,
                "jj",
                &[
                    "restore", "--from", revision, "--into", &target, "--", &fileset,
                ],
            )
            .await?;
        }
    }
    Ok(())
}

async fn mapping_at(root: &Path, commit: &str, path: &str) -> Result<Option<Mapping>> {
    let metadata = command(
        root,
        "git",
        &["--literal-pathspecs", "ls-tree", commit, "--", path],
    )
    .await?;
    if !metadata.starts_with("100644 blob ") {
        return Ok(None);
    }
    let contents = command(root, "git", &["show", &format!("{commit}:{path}")]).await?;
    Ok(match serde_yaml::from_str::<Value>(&contents) {
        Ok(Value::Mapping(fields)) => Some(fields),
        _ => None,
    })
}

async fn manifest_resolution<'a>(
    root: &Path,
    old_base: &str,
    local: &'a str,
    main: &'a str,
    path: &str,
) -> Result<Option<&'a str>> {
    let (Some(base), Some(ours), Some(theirs)) = (
        mapping_at(root, old_base, path).await?,
        mapping_at(root, local, path).await?,
        mapping_at(root, main, path).await?,
    ) else {
        return Ok(None);
    };
    Ok(if ours == theirs || ours == base {
        Some(main)
    } else if theirs == base {
        Some(local)
    } else {
        None
    })
}

async fn pointer_resolution<'a>(
    root: &Path,
    local: &'a str,
    main: &'a str,
    path: &str,
) -> Result<Option<&'a str>> {
    let (Some(ours), Some(theirs)) = (
        mapping_at(root, local, path).await?,
        mapping_at(root, main, path).await?,
    ) else {
        return Ok(None);
    };
    let includes = |larger: &Mapping, smaller: &Mapping| {
        smaller
            .iter()
            .all(|(key, value)| larger.get(key) == Some(value))
    };
    Ok(if includes(&theirs, &ours) {
        Some(main)
    } else if includes(&ours, &theirs) {
        Some(local)
    } else {
        None
    })
}

async fn verify_gates(root: &Path, host: &str, code: &str) -> Result<()> {
    let revision = checkout_commit(root, "@").await?;
    let base = checkout_commit(root, "main@origin").await?;
    let temporary = tempfile::tempdir().context("create the offline gate checkout")?;
    let source = root.to_str().context("checkout path is not valid UTF-8")?;
    command(
        temporary.path(),
        "git",
        &[
            "clone",
            "--quiet",
            "--shared",
            "--no-checkout",
            "--",
            source,
            ".",
        ],
    )
    .await?;
    if let Ok(origin) = command(root, "git", &["remote", "get-url", "origin"]).await {
        command(
            temporary.path(),
            "git",
            &["remote", "set-url", "origin", origin.trim()],
        )
        .await?;
    }
    command(
        temporary.path(),
        "git",
        &["update-ref", "refs/remotes/origin/main", &base],
    )
    .await?;
    command(
        temporary.path(),
        "git",
        &["checkout", "--quiet", "--detach", &revision],
    )
    .await?;
    ensure!(
        manifest_matches(temporary.path(), host, code),
        "the rebased manifest names another Project or host"
    );
    ensure!(
        crate::commands::run_repository_gate(temporary.path(), true, false) == ExitCode::SUCCESS,
        "offline Project gate failed for the rebased revision"
    );
    ensure!(
        crate::commands::run_document_check_gate(temporary.path(), false, false).await
            == ExitCode::SUCCESS,
        "live document check failed for the rebased revision"
    );
    // The document check can repair its copy. The working change stays untouched.
    let proposed = command(temporary.path(), "git", &["status", "--porcelain"]).await?;
    ensure!(
        proposed.is_empty(),
        "live document check proposes repairs; run `navigator project gate --check` in the checkout to review them"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    async fn fixture_command(root: &Path, program: &str, args: &[&str]) {
        command(root, program, args).await.unwrap();
    }

    async fn init_git(path: &Path) {
        fixture_command(path, "git", &["init", "-q", "-b", "main"]).await;
        for (key, value) in [
            ("user.name", "Synthetic"),
            ("user.email", "synthetic@example.test"),
            ("commit.gpgsign", "false"),
        ] {
            fixture_command(path, "git", &["config", "--local", key, value]).await;
        }
    }

    async fn commit(root: &Path, message: &str) {
        fixture_command(root, "git", &["add", "."]).await;
        fixture_command(root, "git", &["commit", "-qm", message]).await;
    }

    /// ENG-1418: a closed or archived Project's checkout is reported as
    /// skipped, not as a failure, and its tree is left alone.
    #[tokio::test]
    async fn a_workspace_catch_up_skips_closed_projects() {
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"code": "closed-matter", "status": "closed"},
            {"code": "archived-matter", "status": "archived"},
            {"code": "absent-matter", "status": "open"},
        ]))
        .await;
        let workspace = tempfile::tempdir().unwrap();
        for code in ["closed-matter", "archived-matter"] {
            fs::create_dir(workspace.path().join(code)).unwrap();
        }
        assert!(catch_up(Some(workspace.path()), Some(&server.uri()))
            .await
            .unwrap());
        let empty = tempfile::tempdir().unwrap();
        assert!(catch_up(Some(empty.path()), Some(&server.uri()))
            .await
            .is_err());
        assert_eq!(
            run(Some(workspace.path()), Some(&server.uri())).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            run(Some(empty.path()), Some(&server.uri())).await,
            ExitCode::from(2)
        );
    }

    /// Route `jj` through a wrapper that pins a synthetic identity, or `None`
    /// when Jujutsu is unavailable.
    async fn jj_fixture(root: &Path) -> Option<crate::test_paths::Override> {
        if std::env::var_os("NAVIGATOR_TEST_JJ_BIN").is_none()
            && command(root, "jj", &["--version"]).await.is_err()
        {
            eprintln!("Jujutsu is unavailable; skipping the local checkout fixture");
            return None;
        }
        let config = root.join("jj-config");
        fs::create_dir(&config).unwrap();
        fs::write(
            config.join("fixture.toml"),
            "[user]\nname = \"Synthetic\"\nemail = \"synthetic@example.test\"\n[signing]\nbehavior = \"drop\"\n",
        )
        .unwrap();
        let jj = root.join("fixture-jj");
        fs::write(
            &jj,
            r#"#!/bin/sh
fixture_config=$(dirname "$0")/jj-config
export XDG_CONFIG_HOME="$fixture_config"
export JJ_CONFIG="$fixture_config/fixture.toml"
exec "${NAVIGATOR_TEST_JJ_BIN:-jj}" "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&jj, fs::Permissions::from_mode(0o755)).unwrap();
        Some(crate::test_paths::Override::new(&crate::test_paths::JJ, jj))
    }

    #[tokio::test]
    async fn moves_work_accepts_pointer_supersets_and_keeps_genuine_conflicts() {
        let root = tempfile::tempdir().unwrap();
        let Some(_jj) = jj_fixture(root.path()).await else {
            return;
        };
        let source = root.path().join("source");
        fs::create_dir(&source).unwrap();
        init_git(&source).await;
        fs::create_dir(source.join("blobs")).unwrap();
        let pointer = "blobs/example.pdf.yaml";
        fs::write(source.join(pointer), "version: 1\n").unwrap();
        commit(&source, "Base").await;
        let clones = ["draft", "superset", "same", "conflict"];
        let source_path = source.to_str().unwrap();
        for name in clones {
            fixture_command(
                root.path(),
                "git",
                &["clone", "-q", "--", source_path, name],
            )
            .await;
            let checkout = root.path().join(name);
            fixture_command(&checkout, "jj", &["git", "init", "--colocate"]).await;
        }
        let alias_draft = root.path().join("draft/templates/local-note.md");
        fs::create_dir_all(alias_draft.parent().unwrap()).unwrap();
        fs::write(
            &alias_draft,
            "---\nkind: memo\ntitle:   Synthetic draft\n---\n\nLocal work.\n",
        )
        .unwrap();
        fs::write(
            root.path().join("superset").join(pointer),
            "receipt: synthetic\nversion: 2\n",
        )
        .unwrap();
        fs::write(root.path().join("same").join(pointer), "version: 2\n").unwrap();
        fs::write(root.path().join("conflict").join(pointer), "version: 3\n").unwrap();
        fs::write(source.join(pointer), "version: 2\n").unwrap();
        commit(&source, "Bump").await;
        let updated = command(&source, "git", &["rev-parse", "HEAD"])
            .await
            .unwrap();
        for name in clones {
            let checkout = root.path().join(name).canonicalize().unwrap();
            let outcome = rebase_working_copy(&checkout).await.unwrap();
            assert_eq!(
                checkout_commit(&checkout, "parents(@)").await.unwrap(),
                updated.trim()
            );
            match name {
                "draft" => {
                    assert_eq!(outcome, Outcome::Moved);
                    let draft = fs::read_to_string(&alias_draft).unwrap();
                    assert!(draft.contains("title: Synthetic draft"), "{draft}");
                    assert!(draft.ends_with("Local work.\n"), "{draft}");
                }
                "superset" => {
                    assert_eq!(outcome, Outcome::Moved);
                    assert_eq!(
                        fs::read_to_string(checkout.join(pointer)).unwrap(),
                        "receipt: synthetic\nversion: 2\n"
                    );
                }
                "same" => assert_eq!(outcome, Outcome::NothingLeft),
                "conflict" => assert_eq!(outcome, Outcome::NeedsReview(vec![pointer.to_owned()])),
                _ => unreachable!(),
            }
        }
        assert_eq!(
            command(&source, "git", &["rev-parse", "HEAD"])
                .await
                .unwrap(),
            updated
        );
    }

    const MANIFEST: &str = "project:\n  name: sample-matter\n  host: www.example.test\n";

    #[tokio::test]
    async fn an_open_project_whose_checkout_fails_verification_needs_review() {
        let (server, login) = crate::projects::test_login::site(serde_json::json!([
            {"code": "sample-matter", "status": "open"},
            {"code": "proposed-matter", "status": "draft"},
        ]))
        .await;
        let workspace = tempfile::tempdir().unwrap();
        for code in ["sample-matter", "proposed-matter"] {
            fs::create_dir(workspace.path().join(code)).unwrap();
        }
        fs::write(
            workspace.path().join("sample-matter/navigator.yaml"),
            MANIFEST,
        )
        .unwrap();
        assert!(!catch_up(Some(workspace.path()), Some(&server.uri()))
            .await
            .unwrap());
        assert_eq!(
            run(Some(workspace.path()), Some(&server.uri())).await,
            ExitCode::FAILURE
        );
        drop((server, login));

        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"code": "Not A Code", "status": "pitch"},
        ]))
        .await;
        assert!(catch_up(Some(workspace.path()), Some(&server.uri()))
            .await
            .unwrap_err()
            .to_string()
            .contains("invalid Project code"));
    }

    #[tokio::test]
    async fn a_checkout_must_be_its_own_colocated_jujutsu_root_for_its_project() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let host = crate::credentials::base_url("www.example.test");
        let root = base.join("sample-matter");
        fs::create_dir(&root).unwrap();
        let refusal = |root: PathBuf, host: String, code: &'static str| async move {
            format!(
                "{:#}",
                verify_checkout(&root, &host, code).await.unwrap_err()
            )
        };
        let linked = base.join("linked");
        std::os::unix::fs::symlink(&root, &linked).unwrap();
        assert!(refusal(linked, host.clone(), "sample-matter")
            .await
            .contains("resolves outside its assigned directory"));
        assert!(refusal(root.clone(), host.clone(), "sample-matter")
            .await
            .contains("names another Project or host"));
        fs::write(root.join("navigator.yaml"), MANIFEST).unwrap();
        assert!(refusal(root.clone(), host.clone(), "other-matter")
            .await
            .contains("names another Project or host"));
        assert!(refusal(root.clone(), host.clone(), "sample-matter")
            .await
            .contains("colocated Jujutsu checkout is required"));

        let Some(_jj) = jj_fixture(&base).await else {
            return;
        };
        let (_, root) = checkout_of(&base, "colocated", MANIFEST).await;
        verify_checkout(&root, &host, "sample-matter")
            .await
            .unwrap();
        let error = format!(
            "{:#}",
            verify_gates(&root, &host, "other-matter")
                .await
                .unwrap_err()
        );
        assert!(
            error.contains("rebased manifest names another Project"),
            "{error}"
        );
        let error = format!(
            "{:#}",
            verify_gates(&root, &host, "sample-matter")
                .await
                .unwrap_err()
        );
        assert!(error.contains("offline Project gate failed"), "{error}");
    }

    /// A working copy that already holds a conflict is listed for review path
    /// by path before anything is fetched, and the run reports it unclean.
    #[tokio::test]
    async fn a_conflicted_working_copy_is_listed_for_review_before_any_fetch() {
        let scratch = tempfile::tempdir().unwrap();
        let workspace = scratch.path().canonicalize().unwrap();
        let Some(_jj) = jj_fixture(&workspace).await else {
            return;
        };
        let id = uuid::Uuid::new_v4();
        let recorded = "https://forge.example.test/firm/sample-matter.git";
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": id, "code": "sample-matter", "status": "open", "repository_url": recorded},
        ]))
        .await;
        let route = format!("/app/api/projects/{id}");
        let remotes = serde_json::json!({"repository_remotes": {"origin": recorded}});
        crate::projects::test_login::answer(&server, "GET", &route, 200, remotes).await;
        let manifest = format!(
            "project:\n  name: sample-matter\n  host: {}\n",
            server.uri()
        );
        let (source, checkout) = checkout_of(&workspace, "sample-matter", &manifest).await;
        fs::write(checkout.join("notes.md"), "Local work.\n").unwrap();
        fs::write(source.join("notes.md"), "Reviewed work.\n").unwrap();
        commit(&source, "Main edit").await;
        let contested = Outcome::NeedsReview(vec!["notes.md".to_owned()]);
        assert_eq!(rebase_working_copy(&checkout).await.unwrap(), contested);
        fixture_command(&checkout, "git", &["remote", "set-url", "origin", recorded]).await;

        assert!(!catch_up(Some(&workspace), Some(&server.uri()))
            .await
            .unwrap());
        let requests = server.received_requests().await.unwrap();
        assert!(requests.iter().any(|request| request.url.path() == route));
        assert_eq!(
            paths_at(&checkout, CONFLICT_PATHS).await.unwrap(),
            ["notes.md"]
        );
    }

    /// A conflicted file resolves to the side that carries the other, and
    /// stays contested when either side is absent or is not a YAML mapping.
    #[tokio::test]
    async fn a_resolution_needs_a_yaml_mapping_on_every_side() {
        let scratch = tempfile::tempdir().unwrap();
        let root = scratch.path();
        init_git(root).await;
        let pointer = "blobs/example.pdf.yaml";
        fs::create_dir(root.join("blobs")).unwrap();
        let mut commits = Vec::new();
        for contents in [
            "version: 1\n",
            "receipt: synthetic\nversion: 1\n",
            "- listed\n",
        ] {
            fs::write(root.join(pointer), contents).unwrap();
            commit(root, "Pointer").await;
            let head = command(root, "git", &["rev-parse", "HEAD"]).await.unwrap();
            commits.push(head.trim().to_owned());
        }
        let (smaller, larger, listed) = (&commits[0], &commits[1], &commits[2]);
        assert_eq!(
            pointer_resolution(root, smaller, larger, pointer)
                .await
                .unwrap(),
            Some(larger.as_str())
        );
        assert_eq!(
            pointer_resolution(root, smaller, listed, pointer)
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            pointer_resolution(root, smaller, larger, "blobs/absent.yaml")
                .await
                .unwrap(),
            None
        );
        assert_eq!(
            manifest_resolution(root, smaller, larger, listed, pointer)
                .await
                .unwrap(),
            None
        );
    }

    /// A colocated clone of a fresh origin whose `navigator.yaml` is `manifest`.
    async fn checkout_of(base: &Path, name: &str, manifest: &str) -> (PathBuf, PathBuf) {
        let source = base.join(format!("{name}-origin"));
        fs::create_dir(&source).unwrap();
        init_git(&source).await;
        fs::write(source.join("navigator.yaml"), manifest).unwrap();
        commit(&source, "Base").await;
        fixture_command(
            base,
            "git",
            &["clone", "-q", "--", source.to_str().unwrap(), name],
        )
        .await;
        let checkout = base.join(name).canonicalize().unwrap();
        fixture_command(&checkout, "jj", &["git", "init", "--colocate"]).await;
        (source, checkout)
    }

    #[tokio::test]
    async fn a_current_checkout_reports_its_state_without_rebasing() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let Some(_jj) = jj_fixture(&base).await else {
            return;
        };
        let (_, idle) = checkout_of(&base, "idle", MANIFEST).await;
        assert_eq!(
            rebase_working_copy(&idle).await.unwrap(),
            Outcome::NothingLeft
        );
        let (_, working) = checkout_of(&base, "working", MANIFEST).await;
        fs::write(working.join("notes.md"), "Local work.\n").unwrap();
        assert_eq!(
            rebase_working_copy(&working).await.unwrap(),
            Outcome::AlreadyCurrent
        );
        let (_, described) = checkout_of(&base, "described", MANIFEST).await;
        fixture_command(&described, "jj", &["describe", "-m", "Named work"]).await;
        assert!(rebase_working_copy(&described)
            .await
            .unwrap_err()
            .to_string()
            .contains("single, unnamed change"));
    }

    #[tokio::test]
    async fn a_manifest_conflict_takes_the_side_that_changed_its_meaning() {
        let scratch = tempfile::tempdir().unwrap();
        let base = scratch.path().canonicalize().unwrap();
        let Some(_jj) = jj_fixture(&base).await else {
            return;
        };
        let quoted = MANIFEST.replace("www.example.test", "\"www.example.test\"");
        let staging = MANIFEST.replace("www.example.test", "staging.example.test");
        let review = MANIFEST.replace("www.example.test", "review.example.test");
        // (local edit, main edit, outcome, manifest after catch-up)
        let cases = [
            (
                "restyled",
                &quoted,
                &staging,
                Outcome::NothingLeft,
                &staging,
            ),
            ("retargeted", &staging, &quoted, Outcome::Moved, &staging),
            (
                "contested",
                &staging,
                &review,
                Outcome::NeedsReview(vec!["navigator.yaml".to_owned()]),
                &staging,
            ),
        ];
        for (name, local, main, expected, _) in &cases {
            let (source, checkout) = checkout_of(&base, name, MANIFEST).await;
            fs::write(checkout.join("navigator.yaml"), local).unwrap();
            fs::write(source.join("navigator.yaml"), main).unwrap();
            commit(&source, "Main edit").await;
            let main_commit = command(&source, "git", &["rev-parse", "HEAD"])
                .await
                .unwrap();
            assert_eq!(
                &rebase_working_copy(&checkout).await.unwrap(),
                expected,
                "{name}"
            );
            assert_eq!(
                checkout_commit(&checkout, "parents(@)").await.unwrap(),
                main_commit.trim(),
                "{name}"
            );
        }
        for (name, _, _, expected, manifest) in &cases {
            if !matches!(expected, Outcome::NeedsReview(_)) {
                let text = fs::read_to_string(base.join(name).join("navigator.yaml")).unwrap();
                assert!(
                    text.contains(manifest.lines().nth(2).unwrap().trim()),
                    "{name}: {text}"
                );
            }
        }
    }

    /// With no workspace named, the current checkout supplies the Project and host.
    #[tokio::test]
    async fn one_checkout_is_brought_up_to_date_from_inside_it() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::one_checkout_is_brought_up_to_date_from_inside_it"
        )) {
            return;
        }
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"code": "another-matter", "status": "open"},
            {"code": "sample-matter", "status": "open"},
        ]))
        .await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        assert_eq!(run(None, None).await, ExitCode::from(2));
        let manifest = MANIFEST.replace("www.example.test", &server.uri());
        fs::write("navigator.yaml", manifest).unwrap();
        assert!(!catch_up(None, None).await.unwrap());
        let asked = server.received_requests().await.unwrap();
        assert!(!asked
            .iter()
            .any(|request| request.url.path().contains("another-matter")));
    }

    /// A checkout that is current and passes both gates is reported clean, and
    /// a live document its tree does not point at sends it to review.
    #[tokio::test]
    async fn a_current_checkout_passes_its_gates_until_the_live_inventory_differs() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_current_checkout_passes_its_gates_until_the_live_inventory_differs"
        )) {
            return;
        }
        // The gate names a repository from its workflow run before its path.
        std::env::remove_var("GITHUB_REPOSITORY");
        let scratch = tempfile::tempdir().unwrap();
        let workspace = scratch.path().canonicalize().unwrap();
        if jj_fixture(&workspace).await.is_none() {
            return;
        }
        let id = uuid::Uuid::from_u128(1);
        let firm = uuid::Uuid::from_u128(2);
        let recorded = "https://forge.example.test/firm/sample-matter.git";
        let brand = views::brand::BrandKey::Neon.as_str();
        let (server, _login) = site(serde_json::json!([
            {"id": id, "code": "sample-matter", "status": "open", "firm_id": firm,
             "brand": brand, "repository_url": recorded},
        ]))
        .await;
        let host = "site.example.test";
        crate::projects::test_login::serve(host, &server.uri());
        let source = workspace.join("origin");
        fs::create_dir(&source).unwrap();
        // Name the branch first: the scaffold keeps a repository it finds.
        init_git(&source).await;
        crate::projects::repository::emit_scaffold(
            &source,
            "sample-matter",
            "site.example.test",
            "lawyer@example.test",
            "client@example.com",
        )
        .unwrap();
        let manifest = source.join("navigator.yaml");
        let mut contents = fs::read_to_string(&manifest).unwrap();
        for (key, value) in [("firm", firm.to_string()), ("brand", brand.to_owned())] {
            contents = crate::projects::set::replace_project_key(&contents, key, &value).unwrap();
        }
        fs::write(&manifest, contents).unwrap();
        commit(&source, "Base").await;
        let checkout = workspace.join("sample-matter");
        let from = source.to_str().unwrap();
        fixture_command(&workspace, "git", &["clone", "-q", from, "sample-matter"]).await;

        // The recorded forge is not served, so `jj` fetches from the local source.
        let jj = workspace.join("fixture-jj");
        let script = fs::read_to_string(&jj).unwrap().replace(
            "exec ",
            &format!(
                "case \" $* \" in *\" git fetch \"*)\n\
                 git remote set-url origin '{from}'\n\
                 \"${{NAVIGATOR_TEST_JJ_BIN:-jj}}\" \"$@\"\nfetched=$?\n\
                 git remote set-url origin '{recorded}'\nexit $fetched;;\nesac\nexec "
            ),
        );
        fs::write(&jj, script).unwrap();
        let _jj = crate::test_paths::Override::new(&crate::test_paths::JJ, jj);
        fixture_command(&checkout, "jj", &["git", "init", "--colocate"]).await;
        fixture_command(&checkout, "git", &["remote", "set-url", "origin", recorded]).await;

        let project = format!("/app/api/projects/{id}");
        let remotes = serde_json::json!({"repository_remotes": {"origin": recorded}});
        answer(&server, "GET", &project, 200, remotes).await;
        let handles = serde_json::json!({
            "code": "sample-matter", "repository_url": recorded,
            "lawyer_dri": ["lawyer@example.test"], "client_dri": ["client@example.com"],
            "private_slack_channel": null, "private_notion_page": null,
            "calendar_id": null, "legal_plan": null, "dangling_dri_person_ids": [],
        });
        let surfaces = format!("/app/api/project-surfaces/{id}");
        answer(&server, "GET", &surfaces, 200, handles).await;
        let integrity = format!("{project}/documents/integrity");
        assert!(!catch_up(Some(&workspace), Some(host)).await.unwrap());
        let empty = serde_json::json!({"assets": []});
        answer(&server, "GET", &integrity, 200, empty).await;
        assert!(catch_up(Some(&workspace), Some(host)).await.unwrap());
        assert_eq!(
            rebase_working_copy(&checkout).await.unwrap(),
            Outcome::NothingLeft
        );

        // Local work follows main when it moves, and stays put when it has not.
        let draft = fs::read_dir(checkout.join("drafts"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|extension| extension == "md"))
            .unwrap();
        let stub = fs::read_to_string(&draft).unwrap();
        let local = stub.replacen("---\n", "---\njurisdiction: NV\n", 1);
        fs::write(&draft, &local).unwrap();
        fs::write(source.join("README.md"), "# Published\n").unwrap();
        commit(&source, "Publish").await;
        for _ in 0..2 {
            assert!(catch_up(Some(&workspace), Some(host)).await.unwrap());
            let kept = fs::read_to_string(&draft).unwrap();
            assert_eq!(kept, local);
            let followed = fs::read_to_string(checkout.join("README.md")).unwrap();
            assert_eq!(followed, "# Published\n");
        }
    }
}
