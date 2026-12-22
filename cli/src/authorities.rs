//! `navigator site authorities` — file or correct a global Authority (the
//! citation apparatus' shared reference data) with an archived artifact,
//! through the logged-in deployment's `/app/api/authorities` door
//! (`portal::authorities_api`).
//!
//! The CLI reads no database environment and writes nothing locally: the
//! server resolves the bearer back into the caller's session, checks the
//! lawyer tier, ingests the archive through the Asset service, and records
//! the Authority. This module only forms that authenticated HTTP request —
//! [`crate::remote::resolve`] is the same stored-login seam every other CLI
//! verb reaches through, reused here rather than duplicated.
//!
//! `hudson site authorities` is the compatibility spelling of the same
//! command.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use clap::Subcommand;
use serde::Deserialize;
use uuid::Uuid;

/// [`crate::remote::exit_code_for`] distinguishes a CI mint refusal from
/// every other failure — not reachable from this command today (it always
/// uses the stored login, never a CI-minted token), but reused so a future
/// caller of this function inherits that behavior for free.
async fn finish<F>(fut: F) -> ExitCode
where
    F: std::future::Future<Output = Result<()>>,
{
    match fut.await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            crate::remote::exit_code_for(&error)
        }
    }
}

/// The first non-blank line of a response body — an HTML error page or a
/// stack trace is one line of context, not a wall of text.
fn first_line(body: &str) -> String {
    body.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("(empty response body)")
        .to_string()
}

/// The `POST /app/api/authorities` response — `model::authorities::Authority`
/// carries no `Deserialize`, so this is the CLI's own read-side mirror of the
/// same wire shape `portal::authorities_api::create_authority_door` returns.
///
/// `pub` (and every field with it): `crate::document_sync`'s Authority
/// capture route reads `id`/`archived_asset_id` off this same response to
/// write the document pointer back at the capture's own path.
#[derive(Debug, Deserialize, serde::Serialize)]
pub struct AuthorityResponse {
    pub id: Uuid,
    pub class: String,
    pub citation: String,
    pub short_cite: Option<String>,
    pub title: String,
    pub publisher: Option<String>,
    pub issued_on: Option<String>,
    pub canonical_url: Option<String>,
    pub checked_on: Option<String>,
    pub archived_asset_id: Option<Uuid>,
    pub inserted_at: chrono::DateTime<chrono::Utc>,
    pub updated_at: chrono::DateTime<chrono::Utc>,
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// What a new Authority needs — mirrors `model::authorities::NewAuthority`
/// plus the archive this command reads locally, none of which a bare
/// datastore write (forbidden by the `legal-authority` skill) could carry
/// authenticated.
///
/// `pub`: `crate::document_sync`'s Authority capture route builds one
/// of these from a staged capture's sidecar to reach the same authenticated
/// door.
#[allow(clippy::too_many_arguments)]
pub struct NewAuthorityArgs<'a> {
    pub class: &'a str,
    pub citation: &'a str,
    pub title: &'a str,
    pub short_cite: Option<&'a str>,
    pub publisher: Option<&'a str>,
    pub issued_on: Option<&'a str>,
    pub canonical_url: Option<&'a str>,
    pub checked_on: Option<&'a str>,
    pub file: &'a Path,
    pub content_type: Option<&'a str>,
}

pub async fn create_authority(
    host: Option<&str>,
    args: &NewAuthorityArgs<'_>,
) -> Result<AuthorityResponse> {
    let bytes =
        std::fs::read(args.file).with_context(|| format!("read {}", args.file.display()))?;
    let (base, token) = crate::remote::resolve(host)?;
    let body = serde_json::json!({
        "class": args.class,
        "citation": args.citation,
        "title": args.title,
        "short_cite": args.short_cite,
        "publisher": args.publisher,
        "issued_on": args.issued_on,
        "canonical_url": args.canonical_url,
        "checked_on": args.checked_on,
        "archive_base64": base64::engine::general_purpose::STANDARD.encode(&bytes),
        "content_type": args.content_type,
    });
    let url = format!("{base}/app/api/authorities");
    let response = client()
        .post(&url)
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("POST {url}"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "authority create failed: {status}: {}",
            first_line(&text)
        ));
    }
    serde_json::from_str(&text).context("parse authority response")
}

/// `navigator site authorities create` — file a global Authority with its
/// archived artifact. Unlike a Project document, an Authority carries no
/// `--project`.
#[derive(Subcommand)]
pub enum AuthoritiesAction {
    /// Create (or find) the global Authority for `--citation`, archiving
    /// `--file` as its artifact. Repeating an already-recorded citation
    /// returns the existing Authority untouched — its original archive and
    /// metadata are never replaced.
    Create {
        #[command(flatten)]
        host: crate::commands::HostOpt,
        /// One of `case_law`, `statute`, `court_rule`, `regulation`, `administrative`, `secondary`.
        #[arg(long)]
        class: String,
        /// The citation — this is the Authority's identity: a second
        /// `create` with the same citation returns the first row.
        #[arg(long)]
        citation: String,
        #[arg(long)]
        title: String,
        #[arg(long)]
        short_cite: Option<String>,
        #[arg(long)]
        publisher: Option<String>,
        #[arg(long)]
        issued_on: Option<String>,
        #[arg(long)]
        canonical_url: Option<String>,
        #[arg(long)]
        checked_on: Option<String>,
        /// Path to the artifact to archive (the full text — a PDF or slip
        /// opinion, never committed to a Project repository).
        #[arg(long)]
        file: PathBuf,
        /// MIME type. Defaults to `application/octet-stream`.
        #[arg(long)]
        content_type: Option<String>,
    },
    /// Correct a field on an existing Authority, found by `<ID>` or
    /// `--citation`. Fields left out stay unchanged. `--citation` and
    /// `--class` are immutable — they are the Authority's identity;
    /// changing either means a new Authority, not an update of this one.
    Update {
        #[command(flatten)]
        host: crate::commands::HostOpt,
        /// The Authority's id. Give this or `--citation`, not both.
        id: Option<uuid::Uuid>,
        /// Look up the Authority by citation instead of id.
        #[arg(long)]
        citation: Option<String>,
        #[arg(long)]
        title: Option<String>,
        #[arg(long)]
        short_cite: Option<String>,
        #[arg(long)]
        publisher: Option<String>,
        #[arg(long)]
        issued_on: Option<String>,
        #[arg(long)]
        canonical_url: Option<String>,
        #[arg(long)]
        checked_on: Option<String>,
        /// A new artifact version to archive in place of the current one.
        #[arg(long)]
        file: Option<PathBuf>,
        /// MIME type of `--file`. Defaults to `application/octet-stream`.
        #[arg(long)]
        content_type: Option<String>,
    },
}

/// Run `navigator site authorities`.
#[must_use]
pub fn run(action: AuthoritiesAction) -> ExitCode {
    let runtime = || tokio::runtime::Runtime::new().expect("tokio runtime");
    match action {
        AuthoritiesAction::Create {
            host,
            class,
            citation,
            title,
            short_cite,
            publisher,
            issued_on,
            canonical_url,
            checked_on,
            file,
            content_type,
        } => runtime().block_on(create(
            host.host.as_deref(),
            &class,
            &citation,
            &title,
            short_cite.as_deref(),
            publisher.as_deref(),
            issued_on.as_deref(),
            canonical_url.as_deref(),
            checked_on.as_deref(),
            &file,
            content_type.as_deref(),
        )),
        AuthoritiesAction::Update {
            host,
            id,
            citation,
            title,
            short_cite,
            publisher,
            issued_on,
            canonical_url,
            checked_on,
            file,
            content_type,
        } => runtime().block_on(update(
            host.host.as_deref(),
            id,
            citation.as_deref(),
            title.as_deref(),
            short_cite.as_deref(),
            publisher.as_deref(),
            issued_on.as_deref(),
            canonical_url.as_deref(),
            checked_on.as_deref(),
            file.as_deref(),
            content_type.as_deref(),
        )),
    }
}

/// `navigator site authorities create --class … --citation … --title … --file …`
/// — file one Authority with its archived artifact through the live site's
/// `POST /app/api/authorities` door, using the stored login credential.
#[allow(clippy::too_many_arguments)]
pub async fn create(
    host: Option<&str>,
    class: &str,
    citation: &str,
    title: &str,
    short_cite: Option<&str>,
    publisher: Option<&str>,
    issued_on: Option<&str>,
    canonical_url: Option<&str>,
    checked_on: Option<&str>,
    file: &Path,
    content_type: Option<&str>,
) -> ExitCode {
    finish(async {
        let authority = create_authority(
            host,
            &NewAuthorityArgs {
                class,
                citation,
                title,
                short_cite,
                publisher,
                issued_on,
                canonical_url,
                checked_on,
                file,
                content_type,
            },
        )
        .await?;
        print!(
            "{}",
            serde_yaml::to_string(&authority).context("render authority as yaml")?
        );
        Ok(())
    })
    .await
}

/// What `navigator site authorities update` needs. Exactly one of `id` or
/// `citation` must be given to locate the existing Authority; every other
/// field is optional and left unchanged when absent.
#[allow(clippy::too_many_arguments)]
pub struct UpdateAuthorityArgs<'a> {
    pub id: Option<Uuid>,
    pub citation: Option<&'a str>,
    pub title: Option<&'a str>,
    pub short_cite: Option<&'a str>,
    pub publisher: Option<&'a str>,
    pub issued_on: Option<&'a str>,
    pub canonical_url: Option<&'a str>,
    pub checked_on: Option<&'a str>,
    pub file: Option<&'a Path>,
    pub content_type: Option<&'a str>,
}

pub async fn update_authority(
    host: Option<&str>,
    args: &UpdateAuthorityArgs<'_>,
) -> Result<AuthorityResponse> {
    match (args.id, args.citation) {
        (None, None) => return Err(anyhow!("give the Authority's id or --citation")),
        (Some(_), Some(_)) => {
            return Err(anyhow!("give the Authority's id or --citation, not both"))
        }
        _ => {}
    }

    let archive_base64 = match args.file {
        Some(file) => {
            let bytes = std::fs::read(file).with_context(|| format!("read {}", file.display()))?;
            Some(base64::engine::general_purpose::STANDARD.encode(&bytes))
        }
        None => None,
    };
    let (base, token) = crate::remote::resolve(host)?;
    let body = serde_json::json!({
        "id": args.id,
        "citation": args.citation,
        "title": args.title,
        "short_cite": args.short_cite,
        "publisher": args.publisher,
        "issued_on": args.issued_on,
        "canonical_url": args.canonical_url,
        "checked_on": args.checked_on,
        "archive_base64": archive_base64,
        "content_type": args.content_type,
    });
    let url = format!("{base}/app/api/authorities");
    let response = client()
        .patch(&url)
        .bearer_auth(&token)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("PATCH {url}"))?;
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "authority update failed: {status}: {}",
            first_line(&text)
        ));
    }
    serde_json::from_str(&text).context("parse authority response")
}

/// `navigator site authorities update <ID> | --citation …` — correct a
/// field on an existing Authority, leaving every field left out unchanged.
#[allow(clippy::too_many_arguments)]
pub async fn update(
    host: Option<&str>,
    id: Option<Uuid>,
    citation: Option<&str>,
    title: Option<&str>,
    short_cite: Option<&str>,
    publisher: Option<&str>,
    issued_on: Option<&str>,
    canonical_url: Option<&str>,
    checked_on: Option<&str>,
    file: Option<&Path>,
    content_type: Option<&str>,
) -> ExitCode {
    finish(async {
        let authority = update_authority(
            host,
            &UpdateAuthorityArgs {
                id,
                citation,
                title,
                short_cite,
                publisher,
                issued_on,
                canonical_url,
                checked_on,
                file,
                content_type,
            },
        )
        .await?;
        print!(
            "{}",
            serde_yaml::to_string(&authority).context("render authority as yaml")?
        );
        Ok(())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::{
        create, create_authority, first_line, update, update_authority, NewAuthorityArgs,
        UpdateAuthorityArgs,
    };
    use crate::credentials::{self, Credentials, HostCredential};
    use crate::test_paths::{Override, CREDENTIALS};
    use std::process::ExitCode;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    struct CredentialsEnv {
        _path: Override,
        _dir: tempfile::TempDir,
    }

    impl CredentialsEnv {
        fn logged_in(base: &str) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("navigator.json");
            let mut creds = Credentials::default();
            creds.set(
                base,
                HostCredential {
                    token: "test-token".into(),
                    person_email: Some("lawyer@neonlaw.com".into()),
                    role: Some("lawyer".into()),
                    expires_at: i64::MAX,
                },
            );
            credentials::save(&path, &creds).unwrap();
            Self {
                _path: Override::new(&CREDENTIALS, path),
                _dir: dir,
            }
        }

        /// A credentials file that exists but holds no login for any host.
        fn logged_out() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("navigator.json");
            credentials::save(&path, &Credentials::default()).unwrap();
            Self {
                _path: Override::new(&CREDENTIALS, path),
                _dir: dir,
            }
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn create_refuses_without_a_stored_login() {
        let server = MockServer::start().await;
        let _env = CredentialsEnv::logged_out();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opinion.pdf");
        std::fs::write(&file, b"synthetic opinion bytes").unwrap();

        let exit_code = create(
            Some(server.uri().as_str()),
            "case_law",
            "410 U.S. 113 (1973)",
            "Roe v. Wade",
            None,
            None,
            None,
            None,
            None,
            &file,
            None,
        )
        .await;

        assert_eq!(exit_code, ExitCode::from(2));
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "an unauthenticated caller must never reach the network"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn create_forms_the_request_correctly_against_a_mock() {
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::logged_in(&server_uri);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opinion.pdf");
        std::fs::write(&file, b"synthetic opinion bytes").unwrap();
        let asset_id = uuid::Uuid::now_v7();
        let authority_id = uuid::Uuid::now_v7();

        Mock::given(method("POST"))
            .and(path("/app/api/authorities"))
            .and(body_json(serde_json::json!({
                "class": "case_law",
                "citation": "410 U.S. 113 (1973)",
                "title": "Roe v. Wade",
                "short_cite": "Roe",
                "publisher": null,
                "issued_on": null,
                "canonical_url": "https://example.com/roe",
                "checked_on": null,
                "archive_base64": "c3ludGhldGljIG9waW5pb24gYnl0ZXM=",
                "content_type": "application/pdf",
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": authority_id,
                "class": "case_law",
                "citation": "410 U.S. 113 (1973)",
                "short_cite": "Roe",
                "title": "Roe v. Wade",
                "publisher": null,
                "issued_on": null,
                "canonical_url": "https://example.com/roe",
                "checked_on": null,
                "archived_asset_id": asset_id,
                "inserted_at": "2026-09-16T00:00:00Z",
                "updated_at": "2026-09-16T00:00:00Z",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let exit_code = create(
            Some(server_uri.as_str()),
            "case_law",
            "410 U.S. 113 (1973)",
            "Roe v. Wade",
            Some("Roe"),
            None,
            None,
            Some("https://example.com/roe"),
            None,
            &file,
            Some("application/pdf"),
        )
        .await;

        assert_eq!(exit_code, ExitCode::SUCCESS);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn update_refuses_without_an_identifier() {
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::logged_in(&server_uri);

        let exit_code = update(
            Some(server_uri.as_str()),
            None,
            None,
            Some("New Title"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await;

        assert_eq!(exit_code, ExitCode::from(2));
        assert!(
            server.received_requests().await.unwrap().is_empty(),
            "give id or --citation before ever reaching the network"
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn update_refuses_both_an_id_and_a_citation() {
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::logged_in(&server_uri);

        let exit_code = update(
            Some(server_uri.as_str()),
            Some(uuid::Uuid::now_v7()),
            Some("410 U.S. 113 (1973)"),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await;

        assert_eq!(exit_code, ExitCode::from(2));
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    /// LAW-61's repro: a field left off the command line stays unchanged —
    /// proven here at the request-shaping level: the PATCH body carries
    /// `null` for every field this call did not pass.
    #[tokio::test(flavor = "current_thread")]
    async fn update_forms_a_patch_request_leaving_unset_fields_null() {
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::logged_in(&server_uri);
        let authority_id = uuid::Uuid::now_v7();

        Mock::given(method("PATCH"))
            .and(path("/app/api/authorities"))
            .and(body_json(serde_json::json!({
                "id": null,
                "citation": "410 U.S. 113 (1973)",
                "title": null,
                "short_cite": null,
                "publisher": null,
                "issued_on": "2025-01-29",
                "canonical_url": null,
                "checked_on": null,
                "archive_base64": null,
                "content_type": null,
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": authority_id,
                "class": "case_law",
                "citation": "410 U.S. 113 (1973)",
                "short_cite": null,
                "title": "Roe v. Wade",
                "publisher": null,
                "issued_on": "2025-01-29",
                "canonical_url": null,
                "checked_on": null,
                "archived_asset_id": null,
                "inserted_at": "2026-09-16T00:00:00Z",
                "updated_at": "2026-09-24T00:00:00Z",
            })))
            .expect(1)
            .mount(&server)
            .await;

        let exit_code = update(
            Some(server_uri.as_str()),
            None,
            Some("410 U.S. 113 (1973)"),
            None,
            None,
            None,
            Some("2025-01-29"),
            None,
            None,
            None,
            None,
        )
        .await;

        assert_eq!(exit_code, ExitCode::SUCCESS);
    }

    #[test]
    fn first_line_takes_the_first_non_blank_line_and_falls_back_to_a_marker() {
        assert_eq!(
            first_line("\n  <html>Internal Server Error</html>  \n</body>\n"),
            "<html>Internal Server Error</html>",
            "the first non-blank line, trimmed, is the whole context"
        );
        assert_eq!(
            first_line("   \n\t\n"),
            "(empty response body)",
            "a blank body must not render as whitespace"
        );
        assert_eq!(first_line(""), "(empty response body)");
    }

    /// A server-side refusal reaches the caller as the command's failure
    /// exit with the response's first line as the only context — an HTML
    /// error page is one line of evidence, never a wall.
    #[tokio::test(flavor = "current_thread")]
    async fn create_reports_a_refused_write_through_the_first_line_seam() {
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::logged_in(&server_uri);
        Mock::given(method("POST"))
            .and(path("/app/api/authorities"))
            .respond_with(
                ResponseTemplate::new(500).set_body_string(
                    "<html>\r\n  <body>lawyer tier required</body>\r\n</html>\r\n",
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opinion.pdf");
        std::fs::write(&file, b"synthetic opinion bytes").unwrap();

        let exit_code = create(
            Some(server_uri.as_str()),
            "case_law",
            "410 U.S. 113 (1973)",
            "Roe v. Wade",
            None,
            None,
            None,
            None,
            None,
            &file,
            None,
        )
        .await;

        assert_eq!(exit_code, ExitCode::from(2));
    }

    /// The refusal's text is as small as its exit code: the message names
    /// the status and the body's first line only, never the remaining lines
    /// of the HTML error page.
    #[tokio::test(flavor = "current_thread")]
    async fn create_authority_names_the_status_and_only_the_first_line() {
        let server = MockServer::start().await;
        let server_uri = server.uri();
        let _env = CredentialsEnv::logged_in(&server_uri);
        Mock::given(method("POST"))
            .and(path("/app/api/authorities"))
            .respond_with(
                ResponseTemplate::new(500).set_body_string(
                    "<html>\r\n  <body>lawyer tier required</body>\r\n</html>\r\n",
                ),
            )
            .expect(1)
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opinion.pdf");
        std::fs::write(&file, b"synthetic opinion bytes").unwrap();
        let args = NewAuthorityArgs {
            class: "case_law",
            citation: "410 U.S. 113 (1973)",
            title: "Roe v. Wade",
            short_cite: None,
            publisher: None,
            issued_on: None,
            canonical_url: None,
            checked_on: None,
            file: &file,
            content_type: None,
        };

        let error = create_authority(Some(server_uri.as_str()), &args)
            .await
            .expect_err("a refused write surfaces as an error, not a parse");
        let message = format!("{error:#}");

        assert!(
            message.contains("authority create failed: 500 Internal Server Error"),
            "the message must name the refusing status, got: {message}"
        );
        assert!(
            message.contains("<html>"),
            "the message must carry the body's first line, got: {message}"
        );
        assert!(
            !message.contains("lawyer tier required") && !message.contains("</body>"),
            "the message must stop at the first line, got: {message}"
        );
    }

    fn action(args: &[&str]) -> super::AuthoritiesAction {
        #[derive(clap::Parser)]
        struct Wrapper {
            #[command(subcommand)]
            action: super::AuthoritiesAction,
        }
        <Wrapper as clap::Parser>::parse_from(
            std::iter::once("authorities").chain(args.iter().copied()),
        )
        .action
    }

    /// The synchronous entry point dispatches each subcommand onto its own
    /// runtime: a refused update with a new artifact names the refusal, and a
    /// create without a login never reaches the deployment.
    #[test]
    fn run_dispatches_create_and_update_through_their_own_runtime() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(MockServer::start());
        let uri = server.uri();
        runtime.block_on(
            Mock::given(method("PATCH"))
                .and(path("/app/api/authorities"))
                .respond_with(ResponseTemplate::new(422).set_body_string("unknown citation\n"))
                .expect(1)
                .mount(&server),
        );
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("statute.pdf");
        std::fs::write(&file, b"synthetic statute bytes").unwrap();
        let file = file.to_str().unwrap();

        {
            let _env = CredentialsEnv::logged_in(&uri);
            assert_eq!(
                super::run(action(&[
                    "update",
                    "--host",
                    &uri,
                    "--citation",
                    "1 Synthetic Code 1",
                    "--file",
                    file,
                    "--content-type",
                    "application/pdf",
                ])),
                ExitCode::from(2)
            );
            assert_eq!(
                super::run(action(&[
                    "update",
                    "--host",
                    &uri,
                    "--citation",
                    "1 Synthetic Code 1",
                    "--file",
                    "/nonexistent/statute.pdf",
                ])),
                ExitCode::from(2)
            );
        }
        let _env = CredentialsEnv::logged_out();
        assert_eq!(
            super::run(action(&[
                "create",
                "--host",
                &uri,
                "--class",
                "statute",
                "--citation",
                "1 Synthetic Code 1",
                "--title",
                "Synthetic Act",
                "--file",
                file,
            ])),
            ExitCode::from(2)
        );
        let requests = runtime.block_on(server.received_requests()).unwrap();
        assert_eq!(
            requests.len(),
            1,
            "only the logged-in update with bytes is sent"
        );
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert_eq!(body["archive_base64"], "c3ludGhldGljIHN0YXR1dGUgYnl0ZXM=");
    }

    #[tokio::test]
    async fn a_lost_request_names_its_method_and_route() {
        let base = "http://127.0.0.1:1";
        let _env = CredentialsEnv::logged_in(base);
        let file = tempfile::NamedTempFile::new().unwrap();
        let created = create_authority(
            Some(base),
            &NewAuthorityArgs {
                class: "case_law",
                citation: "1 Sample 1",
                title: "Cruller v. Prine",
                short_cite: None,
                publisher: None,
                issued_on: None,
                canonical_url: None,
                checked_on: None,
                file: file.path(),
                content_type: None,
            },
        )
        .await;
        let error = created.err().unwrap().to_string();
        assert_eq!(error, format!("POST {base}/app/api/authorities"));
        let updated = update_authority(
            Some(base),
            &UpdateAuthorityArgs {
                id: None,
                citation: Some("1 Sample 1"),
                title: None,
                short_cite: None,
                publisher: None,
                issued_on: None,
                canonical_url: None,
                checked_on: None,
                file: None,
                content_type: None,
            },
        )
        .await;
        let error = updated.err().unwrap().to_string();
        assert_eq!(error, format!("PATCH {base}/app/api/authorities"));
    }
}
