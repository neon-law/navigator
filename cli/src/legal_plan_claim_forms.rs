//! Keep private Legal Plan claim blanks and mappings bound to their approved version.
use std::{io::Write as _, path::PathBuf, time::Duration};

use anyhow::{ensure, Context, Result};
use base64::Engine as _;
use serde_json::{json, Value};
use uuid::Uuid;

const MAX_BLANK_BYTES: usize = 1_048_576;

#[derive(clap::Subcommand)]
pub enum Action {
    /// List active and prior registered versions.
    List,
    /// Register a reviewed PDF and field map as the active version.
    Register {
        /// Provider's form revision.
        #[arg(long)]
        version: String,
        /// Path to the approved blank PDF.
        #[arg(long)]
        pdf: PathBuf,
        /// Path to the private JSON field mapping.
        #[arg(long)]
        mapping: PathBuf,
    },
    /// Save the exact registered blank by its version UUID.
    Download {
        /// Registered version UUID.
        #[arg(long)]
        version: Uuid,
        /// Write a new file at this path.
        #[arg(long)]
        out: PathBuf,
    },
}

fn read_limited(path: &std::path::Path, limit: usize) -> Result<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).context("open private claim form input")?;
    let mut data = Vec::new();
    file.take((limit + 1) as u64)
        .read_to_end(&mut data)
        .context("read private claim form input")?;
    ensure!(
        !data.is_empty() && data.len() <= limit,
        "claim form input is empty or too large"
    );
    Ok(data)
}

pub(super) async fn run(
    base: &str,
    token: &str,
    route: &str,
    plan: Uuid,
    action: Action,
) -> Result<Value> {
    let route = format!("{route}/{plan}/claim-forms");
    let client = crate::remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(30))
        .build()?;
    match action {
        Action::List => super::call(client.get(route).bearer_auth(token), "claim form list").await,
        Action::Register {
            version,
            pdf,
            mapping,
        } => {
            let blank = read_limited(&pdf, MAX_BLANK_BYTES)?;
            let fields: Value = serde_json::from_slice(&read_limited(&mapping, 131_072)?)
                .context("parse private claim form field mapping")?;
            let body = json!({
                "provider_version": version,
                "pdf_base64": base64::engine::general_purpose::STANDARD.encode(blank),
                "fields": fields
            });
            super::call(
                client.post(route).bearer_auth(token).json(&body),
                "claim form registration",
            )
            .await
        }
        Action::Download { version, out } => {
            let response = client
                .get(format!("{route}/{version}"))
                .bearer_auth(token)
                .send()
                .await?;
            ensure!(
                response.status().is_success(),
                "claim form download refused ({})",
                response.status()
            );
            ensure!(
                response
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .is_some_and(|value| value == "application/pdf"),
                "the site returned no PDF"
            );
            let mut response = response;
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                ensure!(
                    data.len().saturating_add(chunk.len()) <= MAX_BLANK_BYTES,
                    "the site returned an oversized PDF"
                );
                data.extend_from_slice(&chunk);
            }
            ensure!(data.starts_with(b"%PDF-"), "the site returned no PDF");
            let parent = out
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."));
            let mut temporary = tempfile::NamedTempFile::new_in(parent)
                .context("create the private claim blank output")?;
            temporary
                .write_all(&data)
                .context("write the private claim blank")?;
            temporary
                .persist_noclobber(out)
                .context("save the new private claim blank")?;
            Ok(json!({ "version": version, "bytes": data.len() }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{bearer_token, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn plan() -> Uuid {
        Uuid::from_u128(7)
    }

    fn route(server: &MockServer) -> String {
        format!("{}/app/api/legal-plans", server.uri())
    }

    #[test]
    fn a_blank_or_oversized_file_is_refused_before_the_site() {
        let dir = tempfile::tempdir().unwrap();
        let empty = dir.path().join("empty.pdf");
        std::fs::write(&empty, b"").unwrap();
        assert!(read_limited(&empty, 16)
            .unwrap_err()
            .to_string()
            .contains("empty or too large"));
        let huge = dir.path().join("huge.pdf");
        std::fs::write(&huge, vec![0; 17]).unwrap();
        assert!(read_limited(&huge, 16)
            .unwrap_err()
            .to_string()
            .contains("empty or too large"));
        std::fs::write(&huge, b"%PDF-ok").unwrap();
        assert_eq!(read_limited(&huge, 16).unwrap(), b"%PDF-ok");
    }

    #[tokio::test]
    async fn list_and_register_post_the_reviewed_blank() {
        let server = MockServer::start().await;
        let plan = plan();
        Mock::given(method("GET"))
            .and(path(format!("/app/api/legal-plans/{plan}/claim-forms")))
            .and(bearer_token("tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"versions":[]})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/legal-plans/{plan}/claim-forms")))
            .and(bearer_token("tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"id": plan})))
            .mount(&server)
            .await;
        let listed = run(&server.uri(), "tok", &route(&server), plan, Action::List)
            .await
            .unwrap();
        assert_eq!(listed["versions"], json!([]));

        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("blank.pdf");
        let mapping = dir.path().join("fields.json");
        std::fs::write(&pdf, b"%PDF-1.4").unwrap();
        std::fs::write(&mapping, b"{\"member\":\"1\"}").unwrap();
        let registered = run(
            &server.uri(),
            "tok",
            &route(&server),
            plan,
            Action::Register {
                version: "2026.12".into(),
                pdf,
                mapping,
            },
        )
        .await
        .unwrap();
        assert_eq!(registered["id"], json!(plan));

        let bad = dir.path().join("bad.json");
        std::fs::write(&bad, b"not-json").unwrap();
        let pdf = dir.path().join("blank.pdf");
        assert!(run(
            &server.uri(),
            "tok",
            &route(&server),
            plan,
            Action::Register {
                version: "2026.12".into(),
                pdf,
                mapping: bad,
            },
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("field mapping"));
    }

    #[tokio::test]
    async fn download_saves_the_registered_pdf_and_refuses_a_non_pdf() {
        let server = MockServer::start().await;
        let plan = plan();
        let version = Uuid::from_u128(9);
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/legal-plans/{plan}/claim-forms/{version}"
            )))
            .and(bearer_token("tok"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/pdf")
                    .set_body_bytes(b"%PDF-1.4 synthetic"),
            )
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("saved.pdf");
        let saved = run(
            &server.uri(),
            "tok",
            &route(&server),
            plan,
            Action::Download {
                version,
                out: out.clone(),
            },
        )
        .await
        .unwrap();
        assert_eq!(saved["bytes"], 18);
        assert_eq!(std::fs::read(&out).unwrap(), b"%PDF-1.4 synthetic");

        let refused = Uuid::from_u128(11);
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/legal-plans/{plan}/claim-forms/{refused}"
            )))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        assert!(run(
            &server.uri(),
            "tok",
            &route(&server),
            plan,
            Action::Download {
                version: refused,
                out: dir.path().join("no.pdf"),
            },
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("refused"));

        let not_pdf = Uuid::from_u128(13);
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/legal-plans/{plan}/claim-forms/{not_pdf}"
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/pdf")
                    .set_body_bytes(b"not a pdf"),
            )
            .mount(&server)
            .await;
        assert!(run(
            &server.uri(),
            "tok",
            &route(&server),
            plan,
            Action::Download {
                version: not_pdf,
                out: dir.path().join("bad.pdf"),
            },
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("no PDF"));

        let html = Uuid::from_u128(15);
        Mock::given(method("GET"))
            .and(path(format!(
                "/app/api/legal-plans/{plan}/claim-forms/{html}"
            )))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/html")
                    .set_body_bytes(b"%PDF-1.4"),
            )
            .mount(&server)
            .await;
        assert!(run(
            &server.uri(),
            "tok",
            &route(&server),
            plan,
            Action::Download {
                version: html,
                out: dir.path().join("html.pdf"),
            },
        )
        .await
        .unwrap_err()
        .to_string()
        .contains("no PDF"));
    }
}
