//! `navigator project import-source`: send a checkout's headless source to
//! the Project's Forgejo repository as its first commit.
//!
//! The CLI builds the archive with the same rules the server applies
//! ([`rules::source_archive`]): it reads the files Git would track (respecting
//! `.gitignore`), refuses the tree locally if any rule fails, and uploads the
//! deterministic canonical ZIP. The operation key defaults to the Project code
//! and the tree digest, so rerunning after an interruption joins the same
//! import instead of starting another.
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, ExitCode};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use rules::source_archive::{self, CanonicalTree};

/// Read the files Git would track under `directory`, as UTF-8 text.
pub fn tree_from_checkout(directory: &Path) -> Result<CanonicalTree> {
    let output = Command::new("git")
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .current_dir(directory)
        .output()
        .context("list the checkout's files with git")?;
    if !output.status.success() {
        bail!("{} is not a Git checkout", directory.display());
    }
    let mut files = BTreeMap::new();
    for raw in output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|raw| !raw.is_empty())
    {
        let path = std::str::from_utf8(raw).context("a tracked path is not UTF-8")?;
        let text = std::fs::read_to_string(directory.join(path))
            .with_context(|| format!("{path} is not UTF-8 text"))?;
        files.insert(path.to_string(), text);
    }
    CanonicalTree::from_files(files).map_err(|error| anyhow!("{error}"))
}

/// The default operation key: the code and the first 16 hex digits of the
/// tree digest, so the same tree retries the same import.
#[must_use]
pub fn default_operation_key(code: &str, tree: &CanonicalTree) -> String {
    format!("{code}-{}", &tree.digest()[..16])
}

/// `navigator project import-source <code> [--dir] [--operation-key] [--wait]`.
pub async fn run(
    host: Option<&str>,
    code: &str,
    directory: &Path,
    operation_key: Option<&str>,
    wait: bool,
) -> ExitCode {
    match run_inner(host, code, directory, operation_key, wait).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            ExitCode::from(2)
        }
    }
}

async fn run_inner(
    host: Option<&str>,
    code: &str,
    directory: &Path,
    operation_key: Option<&str>,
    wait: bool,
) -> Result<ExitCode> {
    let tree = tree_from_checkout(directory)?;
    let (base, token) = crate::remote::resolve(host)?;
    import_tree(&base, &token, code, &tree, operation_key, wait).await
}

/// Upload `tree` to the deployment at `base` and, with `wait`, poll until the
/// import commits or is refused.
async fn import_tree(
    base: &str,
    token: &str,
    code: &str,
    tree: &CanonicalTree,
    operation_key: Option<&str>,
    wait: bool,
) -> Result<ExitCode> {
    let archive = source_archive::write_canonical_zip(tree)?;
    let key = operation_key.map_or_else(|| default_operation_key(code, tree), str::to_string);
    let project_id = crate::projects::surfaces::resolve_project_id(base, token, code).await?;
    let client = reqwest::Client::new();
    let response = client
        .post(format!(
            "{base}/app/api/projects/{project_id}/source-imports"
        ))
        .query(&[("operation_key", key.as_str())])
        .bearer_auth(token)
        .header(reqwest::header::CONTENT_TYPE, "application/zip")
        .body(archive)
        .send()
        .await
        .context("POST source import")?;
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or_default();
    if status == reqwest::StatusCode::CONFLICT && body["error"] == "source_already_initialized" {
        println!("Source is already initialized for {code}; nothing to import.");
        return Ok(ExitCode::SUCCESS);
    }
    if !status.is_success() {
        bail!(
            "source import refused: {status}: {}",
            body["detail"]
                .as_str()
                .or(body["error"].as_str())
                .unwrap_or("")
        );
    }
    let import_id = body["id"].as_str().unwrap_or_default().to_string();
    println!(
        "Source import {import_id} recorded ({} files, tree {}).",
        tree.files.len(),
        tree.digest()
    );
    if !wait {
        return Ok(ExitCode::SUCCESS);
    }
    let status_url = format!("{base}/app/api/projects/{project_id}/source-imports/{import_id}");
    for _ in 0..120 {
        let current: serde_json::Value = client
            .get(&status_url)
            .bearer_auth(token)
            .send()
            .await
            .context("GET source import")?
            .json()
            .await
            .context("parse source import")?;
        match current["state"].as_str() {
            Some("committed") => {
                println!(
                    "Committed {} to {}.",
                    current["commit_sha"].as_str().unwrap_or_default(),
                    current["repository_url"].as_str().unwrap_or_default()
                );
                return Ok(ExitCode::SUCCESS);
            }
            Some("refused") => bail!(
                "source import refused: {}",
                current["last_error"].as_str().unwrap_or_default()
            ),
            _ => tokio::time::sleep(Duration::from_secs(5)).await,
        }
    }
    bail!("source import {import_id} is still pending; check again later")
}

#[cfg(test)]
mod tests {
    use super::{default_operation_key, import_tree, tree_from_checkout};
    use rules::source_archive::CanonicalTree;
    use std::collections::BTreeMap;
    use std::process::{Command, ExitCode};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const PROJECT: &str = "7f1c2d3e-0000-4000-8000-000000000001";
    const IMPORTS: &str = "/app/api/projects/7f1c2d3e-0000-4000-8000-000000000001/source-imports";

    /// Every file a fresh scaffold writes must be importable, and the scaffold
    /// writes no licence file.
    #[test]
    fn a_fresh_scaffold_is_a_valid_headless_source_tree() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("sample-import");
        crate::projects::repository::emit_scaffold(
            &directory,
            "sample-import",
            "navigator.example.test",
            "lawyer@example.com",
            "client@example.com",
        )
        .unwrap();
        // Reinitializing a scaffold that already holds `.git` is harmless.
        assert!(Command::new("git")
            .arg("init")
            .arg("-q")
            .current_dir(&directory)
            .status()
            .unwrap()
            .success());
        let tree = tree_from_checkout(&directory).unwrap();
        for license in ["LICENSE", "LICENSE.md", "LICENSE-MIT", "LICENSE-APACHE-2"] {
            assert!(
                !tree.files.contains_key(license),
                "{license} is not part of a Project repository"
            );
        }
    }

    fn tree() -> CanonicalTree {
        CanonicalTree::from_files(BTreeMap::from([(
            "navigator.yaml".to_string(),
            "version: 1\n".to_string(),
        )]))
        .unwrap()
    }

    /// A fake deployment that lists one visible Project and answers the
    /// import POST with `status` and `body`.
    async fn deployment(status: u16, body: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                { "id": PROJECT, "code": "matter-one" }
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(IMPORTS))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    async fn status_poll(server: &MockServer, body: serde_json::Value) {
        Mock::given(method("GET"))
            .and(path(format!("{IMPORTS}/imp-1")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn an_accepted_import_records_under_the_default_operation_key() {
        let tree = tree();
        let server = deployment(202, serde_json::json!({ "id": "imp-1" })).await;
        let code = import_tree(&server.uri(), "token", "matter-one", &tree, None, false)
            .await
            .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
        let requests = server.received_requests().await.unwrap();
        let upload = requests
            .iter()
            .find(|request| request.method.as_str() == "POST")
            .unwrap();
        let key = default_operation_key("matter-one", &tree);
        assert!(upload
            .url
            .query_pairs()
            .any(|(name, value)| name == "operation_key" && value == key));
        assert_eq!(
            rules::source_archive::canonicalize(&upload.body).unwrap(),
            tree,
            "the upload is the canonical archive of the checkout"
        );
    }

    #[tokio::test]
    async fn waiting_reports_the_commit_once_the_import_lands() {
        let server = deployment(202, serde_json::json!({ "id": "imp-1" })).await;
        status_poll(
            &server,
            serde_json::json!({
                "state": "committed",
                "commit_sha": "abc123",
                "repository_url": "https://forge.example/neon-law/matter-one",
            }),
        )
        .await;
        let code = import_tree(
            &server.uri(),
            "token",
            "matter-one",
            &tree(),
            Some("k"),
            true,
        )
        .await
        .unwrap();
        assert_eq!(code, ExitCode::SUCCESS);
    }

    /// An import that never lands stops the wait and says how to look again.
    #[tokio::test(start_paused = true)]
    async fn waiting_gives_up_on_an_import_that_stays_pending() {
        let server = deployment(202, serde_json::json!({ "id": "imp-1" })).await;
        status_poll(&server, serde_json::json!({ "state": "running" })).await;
        let error = import_tree(&server.uri(), "t", "matter-one", &tree(), None, true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("still pending"), "{error}");
    }

    #[tokio::test]
    async fn waiting_surfaces_a_refused_import() {
        let server = deployment(202, serde_json::json!({ "id": "imp-1" })).await;
        status_poll(
            &server,
            serde_json::json!({ "state": "refused", "last_error": "tree changed" }),
        )
        .await;
        let error = import_tree(
            &server.uri(),
            "token",
            "matter-one",
            &tree(),
            Some("k"),
            true,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("tree changed"), "{error}");
    }

    #[tokio::test]
    async fn an_initialized_source_is_a_clean_no_op() {
        for reason in ["source_already_initialized"] {
            let server = deployment(409, serde_json::json!({ "error": reason })).await;
            let code = import_tree(&server.uri(), "token", "matter-one", &tree(), None, true)
                .await
                .unwrap();
            assert_eq!(code, ExitCode::SUCCESS, "{reason}");
        }
    }

    #[tokio::test]
    async fn a_refused_upload_names_the_server_reason() {
        let server = deployment(
            422,
            serde_json::json!({ "error": "invalid_source", "detail": "drafts/a.pdf is binary" }),
        )
        .await;
        let error = import_tree(&server.uri(), "token", "matter-one", &tree(), None, false)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("drafts/a.pdf is binary"),
            "{error}"
        );
        let server = deployment(403, serde_json::json!({ "error": "forbidden" })).await;
        let error = import_tree(&server.uri(), "token", "matter-one", &tree(), None, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("forbidden"), "{error}");
    }

    #[test]
    fn a_directory_outside_git_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let error = tree_from_checkout(dir.path()).unwrap_err();
        assert!(error.to_string().contains("not a Git checkout"), "{error}");
    }

    fn git(dir: &std::path::Path, args: &[&str]) {
        assert!(Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success());
    }

    #[test]
    fn a_checkout_becomes_the_tree_the_server_accepts_and_ignored_files_stay_out() {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "--quiet"]);
        std::fs::write(dir.path().join("navigator.yaml"), "version: 1\n").unwrap();
        std::fs::create_dir_all(dir.path().join("drafts")).unwrap();
        std::fs::write(dir.path().join("drafts/a.md"), "a\n").unwrap();
        std::fs::write(dir.path().join(".gitignore"), "notes/\n").unwrap();
        std::fs::create_dir_all(dir.path().join("notes")).unwrap();
        std::fs::write(dir.path().join("notes/private.md"), "x").unwrap();
        let tree = tree_from_checkout(dir.path()).unwrap();
        assert_eq!(
            tree.files.keys().cloned().collect::<Vec<_>>(),
            [".gitignore", "drafts/a.md", "navigator.yaml"]
        );
        let bytes = rules::source_archive::write_canonical_zip(&tree).unwrap();
        assert_eq!(rules::source_archive::canonicalize(&bytes).unwrap(), tree);
        let key = default_operation_key("matter-one", &tree);
        assert_eq!(key, default_operation_key("matter-one", &tree));
        assert!(key.starts_with("matter-one-"));

        std::fs::write(dir.path().join("drafts/scan.pdf"), b"%PDF\0binary").unwrap();
        assert!(
            tree_from_checkout(dir.path()).is_err(),
            "legal bytes never leave as source"
        );
    }

    #[test]
    fn a_plain_directory_is_refused_and_a_changed_tree_gets_a_new_key() {
        let plain = tempfile::tempdir().unwrap();
        let error = tree_from_checkout(plain.path()).unwrap_err();
        assert!(
            error.to_string().contains("is not a Git checkout"),
            "{error}"
        );

        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "--quiet"]);
        std::fs::write(dir.path().join("navigator.yaml"), "version: 1\n").unwrap();
        let before = tree_from_checkout(dir.path()).unwrap();
        std::fs::write(dir.path().join("README.md"), "# Matter\n").unwrap();
        let after = tree_from_checkout(dir.path()).unwrap();
        let key = default_operation_key("matter-one", &before);
        assert_eq!(key.len(), "matter-one-".len() + 16);
        assert_ne!(key, default_operation_key("matter-one", &after));
        assert_ne!(key, default_operation_key("matter-two", &before));
    }

    #[tokio::test]
    async fn the_verb_uploads_a_checkout_with_the_stored_session_or_exits_two() {
        let server = deployment(202, serde_json::json!({ "id": "imp-1" })).await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let plain = tempfile::tempdir().unwrap();
        assert_eq!(
            super::run(Some(&server.uri()), "matter-one", plain.path(), None, false).await,
            ExitCode::from(2)
        );
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "--quiet"]);
        std::fs::write(dir.path().join("navigator.yaml"), "version: 1\n").unwrap();
        assert_eq!(
            super::run(
                Some(&server.uri()),
                "matter-one",
                dir.path(),
                Some("key-1"),
                false
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn only_a_checkout_of_utf8_text_can_be_imported() {
        let dir = tempfile::tempdir().unwrap();
        let error = tree_from_checkout(dir.path()).unwrap_err().to_string();
        assert!(error.contains("is not a Git checkout"), "{error}");
        assert!(tree_from_checkout(&dir.path().join("gone")).is_err());
        let init = Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status();
        assert!(init.unwrap().success());
        std::fs::write(dir.path().join("image.bin"), [0xff, 0xfe]).unwrap();
        let error = tree_from_checkout(dir.path()).unwrap_err().to_string();
        assert!(error.contains("image.bin is not UTF-8 text"), "{error}");
    }
}
