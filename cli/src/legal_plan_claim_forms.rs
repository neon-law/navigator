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
