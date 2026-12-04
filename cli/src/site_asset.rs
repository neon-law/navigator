//! `navigator site asset upload` — file one local public-safe asset to one
//! or more logged-in deployments' public assets buckets, through
//! `POST /app/api/assets` (`portal::assets_api`). This is the OAuth-backed
//! sibling of the ADC-backed `hudson ops assets upload` batch command
//! (`cli::assets::run_upload`): that command targets real GCS directly with
//! an operator's own bucket credentials for bulk gallery publication; this
//! one goes out with nothing but a `navigator site login` bearer, so the
//! caller never needs a bucket name or a GCP credential.
//!
//! `ASSET_NAME` is the local path the CLI reads bytes from. When it lives
//! below `server/public/`, its path relative to that root becomes the
//! bucket key — matching `docs/assets.md`'s convention for a hand-placed
//! asset (a brand SVG, a hero image, a font file). Pass `--key` when the
//! file lives elsewhere (a generated asset not yet staged under
//! `server/public/`) or the deployed key should differ from the local
//! path. The content type is always derived from the key's extension, the
//! same derivation the server itself performs and cross-checks — there is
//! no `--content-type` override to drift out of sync with it.
//!
//! The CLI reads no GCP environment and writes nothing locally: the server
//! resolves the bearer, checks the Owner/Admin tier, validates the key and
//! content type, checks the declared `sha256` against what it decodes, and
//! writes through `cloud::StorageService`. After a host's write succeeds,
//! this reads the asset straight back through that deployment's own public
//! `/assets/{key}` origin and compares it byte-for-byte against the local
//! file — proof the object a browser will actually fetch matches what was
//! sent, not merely that the authenticated write returned success.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use clap::Subcommand;
use serde::Deserialize;

use crate::palette;

/// `navigator site asset upload` — the OAuth-backed sibling of the
/// ADC-backed `hudson ops assets upload` batch command (`ops assets`
/// above): one asset, one or more deployments, no bucket credential.
#[derive(Subcommand)]
pub enum AssetAction {
    /// Prepare a separate upload-ready MP4 locally. Requires ffmpeg and ffprobe.
    /// Keeps the original, refuses output replacement, and verifies decoding.
    PrepareVideo {
        /// Original local MP4, up to 2 GiB and 3–600 seconds.
        input: PathBuf,
        /// New MP4 path; inspect the result before uploading it separately.
        output: PathBuf,
    },
    /// Upload one local public-safe asset to one or more logged-in hosts,
    /// through `POST /app/api/assets`. `ASSET_NAME` is the local path to
    /// read; when it lives under `server/public/`, its relative path is
    /// also the bucket key it is stored — and served back — under, e.g.
    /// `img/vesta-home/logo.svg` or `brand/rabbit.svg`. Content type is
    /// always derived from the key's extension.
    Upload {
        /// Target host. Repeatable — pass `--host` once per deployment
        /// (e.g. staging and production) to publish to each independently.
        /// Each host's result is reported on its own line; the command
        /// exits non-zero if any requested host fails.
        #[arg(long = "host", required = true)]
        hosts: Vec<String>,
        /// Local path to the asset. Under `server/public/`, or paired with
        /// `--key`.
        asset_name: PathBuf,
        /// Explicit bucket key. Required when `ASSET_NAME` lives outside
        /// `server/public/`; overrides the default relative-path key.
        #[arg(long)]
        key: Option<String>,
    },
}

/// Run a local video preparation or upload a public asset through the site.
pub async fn run(action: AssetAction) -> ExitCode {
    match action {
        AssetAction::PrepareVideo { input, output } => {
            crate::video_prepare::run_prepare(&input, &output).await
        }
        AssetAction::Upload {
            hosts,
            asset_name,
            key,
        } => upload(&hosts, &asset_name, key.as_deref()).await,
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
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

/// `POST /app/api/assets` response — `portal::assets_api::UploadAssetResponse`
/// carries no `Deserialize`, so this is the CLI's own read-side mirror of the
/// same wire shape.
#[derive(Debug, Deserialize)]
struct UploadedAsset {
    key: String,
    bytes: usize,
    content_type: String,
    sha256: String,
    unchanged: bool,
}

/// The content type `portal::assets_api::expected_content_type` derives for
/// `key` — kept in sync with that function by hand, since the two crates
/// share no code. An unrecognized extension is `None`, which the caller
/// reports rather than sending a request the server will reject anyway.
fn expected_content_type(key: &str) -> Option<&'static str> {
    let path = Path::new(key);
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("png") => Some("image/png"),
        Some("jpg" | "jpeg") => Some("image/jpeg"),
        Some("webp") => Some("image/webp"),
        Some("avif") => Some("image/avif"),
        Some("svg") => Some("image/svg+xml"),
        Some("ico") => Some("image/x-icon"),
        Some("mp4") => Some("video/mp4"),
        Some("woff2") => Some("font/woff2"),
        Some("woff") => Some("font/woff"),
        Some("txt")
            if key.starts_with("fonts/")
                && path.file_name().and_then(|name| name.to_str()) == Some("OFL.txt") =>
        {
            Some("text/plain")
        }
        _ => None,
    }
}

/// The bucket key for `asset_name`: `explicit_key` verbatim (backslashes
/// normalized) when given, otherwise `asset_name`'s path relative to
/// `server/public/` under `root`. Errors when neither applies — an asset
/// outside `server/public/` needs an explicit `--key`.
fn resolve_key(root: &Path, asset_name: &Path, explicit_key: Option<&str>) -> Result<String> {
    if let Some(key) = explicit_key.map(str::trim).filter(|key| !key.is_empty()) {
        return Ok(key.replace('\\', "/"));
    }
    let public_root = root.join("server/public");
    let relative = asset_name.strip_prefix(&public_root).unwrap_or(asset_name);
    if relative == asset_name && asset_name.is_absolute() {
        return Err(anyhow!(
            "{} is outside server/public — pass --key brand/... or img/...",
            asset_name.display()
        ));
    }
    Ok(relative.to_string_lossy().replace('\\', "/"))
}

async fn upload_to_host(
    host: &str,
    key: &str,
    bytes: &[u8],
    content_type: &str,
    sha256: &str,
) -> Result<UploadedAsset> {
    let (base, token) = crate::remote::resolve(Some(host))?;
    let body = serde_json::json!({
        "key": key,
        "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        "content_type": content_type,
        "sha256": sha256,
    });
    let url = format!("{base}/app/api/assets");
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
            "asset upload to {base} failed: {status}: {}",
            first_line(&text)
        ));
    }
    let uploaded: UploadedAsset =
        serde_json::from_str(&text).context("parse asset upload response")?;

    // Read the object back through the deployment's own public origin — the
    // same route a browser uses — and compare it byte-for-byte, so success
    // here proves the write is live, not merely that the server accepted it.
    let asset_url = format!("{base}/assets/{key}");
    let served = client()
        .get(&asset_url)
        .send()
        .await
        .with_context(|| format!("GET {asset_url}"))?;
    if !served.status().is_success() {
        return Err(anyhow!(
            "{base} accepted the upload but {asset_url} answered {}",
            served.status()
        ));
    }
    let served_bytes = served
        .bytes()
        .await
        .with_context(|| format!("read {asset_url}"))?;
    if served_bytes.as_ref() != bytes {
        return Err(anyhow!(
            "{base} accepted the upload but {asset_url} serves different bytes — read-back verification failed"
        ));
    }

    Ok(uploaded)
}

/// `navigator site asset upload --host <h1> [--host <h2> ...] ASSET_NAME`
/// — publish one local asset to every named host, reporting each
/// separately. Exits non-zero if any requested host fails; hosts that
/// succeeded before a later failure have still been published — there is no
/// cross-host transaction, since each deployment is an independent write.
async fn upload(hosts: &[String], asset_name: &Path, key: Option<&str>) -> ExitCode {
    let root = match std::env::current_dir() {
        Ok(dir) => dir,
        Err(error) => {
            eprintln!("navigator: asset upload: current directory: {error}");
            return ExitCode::from(2);
        }
    };
    run_upload(&root, hosts, asset_name, key).await
}

/// [`upload`] with the repository root passed explicitly rather than read
/// from the process's current directory — the seam the test module drives,
/// so exercising this command never mutates process-global state that a
/// concurrently running test could observe.
async fn run_upload(
    root: &Path,
    hosts: &[String],
    asset_name: &Path,
    key: Option<&str>,
) -> ExitCode {
    let local_path: PathBuf = if asset_name.is_absolute() {
        asset_name.to_path_buf()
    } else {
        root.join(if key.is_some() {
            asset_name.to_path_buf()
        } else {
            Path::new("server/public").join(asset_name)
        })
    };
    let bytes = match std::fs::read(&local_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!(
                "navigator: asset upload: read {}: {error}",
                local_path.display()
            );
            return ExitCode::from(2);
        }
    };
    let key = match resolve_key(root, asset_name, key) {
        Ok(key) => key,
        Err(error) => {
            eprintln!("navigator: asset upload: {error:#}");
            return ExitCode::from(2);
        }
    };
    let Some(content_type) = expected_content_type(&key) else {
        eprintln!(
            "navigator: asset upload: `{key}` has an unsupported extension for a public asset"
        );
        return ExitCode::from(2);
    };
    let sha256 = model::documents::sha256_hex(&bytes);

    let mut failures = Vec::new();
    for host in hosts {
        match upload_to_host(host, &key, &bytes, content_type, &sha256).await {
            Ok(uploaded) => {
                println!(
                    "{host}: {} {} ({} bytes, {}, sha256:{})",
                    if uploaded.unchanged {
                        "unchanged"
                    } else {
                        "uploaded"
                    },
                    uploaded.key,
                    uploaded.bytes,
                    uploaded.content_type,
                    uploaded.sha256
                );
            }
            Err(error) => {
                eprintln!("{host}: {error:#}");
                failures.push(host.clone());
            }
        }
    }

    if failures.is_empty() {
        ExitCode::SUCCESS
    } else {
        eprintln!(
            "{}",
            palette::dim(format!("failed host(s): {}", failures.join(", ")))
        );
        ExitCode::from(1)
    }
}
