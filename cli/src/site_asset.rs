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

fn client() -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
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
    let client = client()?;
    let response = client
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
    let served = client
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

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const LOGO: &[u8] = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>";

    fn public_asset(root: &Path, key: &str, bytes: &[u8]) {
        let path = root.join("server/public").join(key);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    async fn accepting_site(unchanged: bool, public_bytes: &[u8]) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/assets"))
            .and(header("authorization", "Bearer synthetic-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "key": "img/logo.svg",
                "bytes": LOGO.len(),
                "content_type": "image/svg+xml",
                "sha256": model::documents::sha256_hex(LOGO),
                "unchanged": unchanged,
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/assets/img/logo.svg"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(public_bytes.to_vec()))
            .mount(&server)
            .await;
        server
    }

    #[test]
    fn content_types_follow_the_key_extension_the_server_accepts() {
        for (key, expected) in [
            ("img/hero.PNG", Some("image/png")),
            ("img/hero.jpeg", Some("image/jpeg")),
            ("img/hero.jpg", Some("image/jpeg")),
            ("img/hero.webp", Some("image/webp")),
            ("img/hero.avif", Some("image/avif")),
            ("brand/mark.svg", Some("image/svg+xml")),
            ("favicon.ico", Some("image/x-icon")),
            ("video/intro.mp4", Some("video/mp4")),
            ("fonts/body.woff2", Some("font/woff2")),
            ("fonts/body.woff", Some("font/woff")),
            ("fonts/family/OFL.txt", Some("text/plain")),
            ("img/OFL.txt", None),
            ("fonts/README.txt", None),
            ("scripts/app.js", None),
            ("no-extension", None),
        ] {
            assert_eq!(expected_content_type(key), expected, "{key}");
        }
    }

    #[test]
    fn keys_come_from_server_public_or_an_explicit_override() {
        let root = Path::new("/checkout");
        assert_eq!(
            resolve_key(root, Path::new("/checkout/server/public/img/a.png"), None).unwrap(),
            "img/a.png"
        );
        assert_eq!(
            resolve_key(root, Path::new("img/a.png"), None).unwrap(),
            "img/a.png"
        );
        assert_eq!(
            resolve_key(root, Path::new("/elsewhere/a.png"), Some(" brand\\a.png ")).unwrap(),
            "brand/a.png"
        );
        let error = resolve_key(root, Path::new("/elsewhere/a.png"), Some("  "))
            .unwrap_err()
            .to_string();
        assert!(error.contains("outside server/public"), "{error}");
    }

    #[test]
    fn a_response_body_is_summarized_by_its_first_non_blank_line() {
        assert_eq!(first_line("\n  \n  bad gateway \nstack"), "bad gateway");
        assert_eq!(first_line("   \n"), "(empty response body)");
    }

    #[tokio::test]
    async fn an_upload_succeeds_only_when_the_public_origin_serves_the_same_bytes() {
        let root = tempfile::tempdir().unwrap();
        public_asset(root.path(), "img/logo.svg", LOGO);

        let fresh = accepting_site(false, LOGO).await;
        let login = crate::test_paths::stored_login(&fresh.uri());
        let hosts = vec![fresh.uri()];
        let asset = Path::new("img/logo.svg");
        assert_eq!(
            run_upload(root.path(), &hosts, asset, None).await,
            ExitCode::SUCCESS
        );
        drop(login);

        let unchanged = accepting_site(true, LOGO).await;
        let login = crate::test_paths::stored_login(&unchanged.uri());
        let uploaded = upload_to_host(
            &unchanged.uri(),
            "img/logo.svg",
            LOGO,
            "image/svg+xml",
            &model::documents::sha256_hex(LOGO),
        )
        .await
        .unwrap();
        assert!(uploaded.unchanged);
        assert_eq!(uploaded.bytes, LOGO.len());
        // The verb itself: an absolute file outside server/public, with a key,
        // and a key-relative path read from the repository root.
        let outside = root.path().join("generated-logo.svg");
        std::fs::write(&outside, LOGO).unwrap();
        let action = AssetAction::Upload {
            hosts: vec![unchanged.uri()],
            asset_name: outside,
            key: Some("img/logo.svg".into()),
        };
        assert_eq!(run(action).await, ExitCode::SUCCESS);
        let hosts = vec![unchanged.uri()];
        assert_eq!(
            run_upload(
                root.path(),
                &hosts,
                Path::new("generated-logo.svg"),
                Some("img/logo.svg")
            )
            .await,
            ExitCode::SUCCESS
        );
        drop(login);

        let stale = accepting_site(false, b"<svg/>").await;
        let _login = crate::test_paths::stored_login(&stale.uri());
        let error = upload_to_host(&stale.uri(), "img/logo.svg", LOGO, "image/svg+xml", "x")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("read-back verification failed"), "{error}");
        let hosts = vec![stale.uri()];
        assert_eq!(
            run_upload(root.path(), &hosts, asset, None).await,
            ExitCode::from(1)
        );
    }

    #[tokio::test]
    async fn refused_writes_and_missing_public_objects_are_reported_per_host() {
        let refusing = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/assets"))
            .respond_with(ResponseTemplate::new(403).set_body_string("\nowner or admin required\n"))
            .mount(&refusing)
            .await;
        let login = crate::test_paths::stored_login(&refusing.uri());
        let error = upload_to_host(&refusing.uri(), "img/logo.svg", LOGO, "image/svg+xml", "x")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("403"), "{error}");
        assert!(error.ends_with("owner or admin required"), "{error}");
        drop(login);

        let unserved = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/assets"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&unserved)
            .await;
        let login = crate::test_paths::stored_login(&unserved.uri());
        let error = upload_to_host(&unserved.uri(), "img/logo.svg", LOGO, "image/svg+xml", "x")
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("parse asset upload response"));

        let missing = accepting_site(false, LOGO).await;
        drop(login);
        let _login = crate::test_paths::stored_login(&missing.uri());
        let error = upload_to_host(&missing.uri(), "img/absent.svg", LOGO, "image/svg+xml", "x")
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("accepted the upload but"), "{error}");
        assert!(error.contains("404"), "{error}");
    }

    #[tokio::test]
    async fn local_problems_stop_before_any_host_is_contacted() {
        let root = tempfile::tempdir().unwrap();
        let hosts = vec!["https://unreachable.example.test".to_owned()];
        assert_eq!(
            run_upload(root.path(), &hosts, Path::new("img/absent.svg"), None).await,
            ExitCode::from(2)
        );
        public_asset(root.path(), "scripts/app.js", b"0");
        assert_eq!(
            run_upload(root.path(), &hosts, Path::new("scripts/app.js"), None).await,
            ExitCode::from(2)
        );
        let outside = root.path().join("outside.svg");
        std::fs::write(&outside, LOGO).unwrap();
        assert_eq!(
            run_upload(root.path(), &hosts, &outside, None).await,
            ExitCode::from(2)
        );
    }

    #[tokio::test]
    async fn a_host_that_goes_away_names_the_request_that_was_lost() {
        let base = "http://127.0.0.1:1";
        let _login = crate::test_paths::stored_login(base);
        let error = upload_to_host(base, "logo.svg", LOGO, "image/svg+xml", "digest").await;
        let error = format!("{:#}", error.unwrap_err());
        assert!(error.starts_with("POST http://127.0.0.1:1/"), "{error}");

        // An accepted write whose read-back is lost or cut short is not a success.
        let body = serde_json::json!({
            "key": "logo.svg", "bytes": LOGO.len(), "content_type": "image/svg+xml",
            "sha256": "digest", "unchanged": false,
        })
        .to_string();
        let accepted = format!(
            "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let partial = "HTTP/1.1 200 OK\r\nContent-Length: 16\r\n\r\n<svg".to_owned();
        for (read_back, step) in [(String::new(), "GET http"), (partial, "read http")] {
            let answers = vec![accepted.clone(), read_back];
            let base = crate::test_paths::answers_then_hangs_up(answers).await;
            let _login = crate::test_paths::stored_login(&base);
            let error = upload_to_host(&base, "logo.svg", LOGO, "image/svg+xml", "digest").await;
            let error = format!("{:#}", error.unwrap_err());
            assert!(error.starts_with(step), "{error}");
        }
    }

    /// A working folder that was removed stops the upload before any host.
    #[tokio::test]
    async fn an_upload_needs_its_working_folder() {
        let name = concat!(module_path!(), "::an_upload_needs_its_working_folder");
        if crate::test_paths::run_in_subprocess(name) {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        std::fs::remove_dir(dir.path()).unwrap();
        let hosts = ["http://127.0.0.1:1".to_owned()];
        let sent = upload(&hosts, Path::new("img/logo.svg"), None).await;
        assert_eq!(sent, ExitCode::from(2));
    }

    #[tokio::test]
    async fn preparing_an_absent_video_fails() {
        let dir = tempfile::tempdir().unwrap();
        let action = AssetAction::PrepareVideo {
            input: dir.path().join("absent.mov"),
            output: dir.path().join("out.mp4"),
        };
        assert_eq!(run(action).await, ExitCode::FAILURE);
        assert!(!dir.path().join("out.mp4").exists());
    }
}
