//! `navigator forgejo release mirror`: copy one published `navigator`
//! release into the Forgejo installation's own package registry.
//!
//! Generated Forgejo workflows install the release `navigator.yaml` pins from
//! `<forgejo>/api/packages/navigator/generic/navigator/<version>/`, so a
//! runner's egress is the Forgejo origin and the Navigator host and never a
//! rotating GitHub address (ENG-1234). This module downloads the Linux
//! archive and its `.sha256` from the GitHub Release, verifies the digest,
//! and uploads both. The runner controller calls [`ensure`] for every version
//! a waiting job pins, so a release is mirrored before its first job runs.

mod credential;
pub use credential::Credential;
pub(crate) use credential::{cached_git_credential, git_credential_expiry, git_credential_token};

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use reqwest::StatusCode;
use sha2::{Digest, Sha256};

use project_scaffold::{FORGEJO_RELEASE_OWNER, FORGEJO_RELEASE_PACKAGE, RELEASE_DOWNLOAD_BASE};

/// What [`ensure`] found or did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mirrored {
    /// Both files were already in the registry.
    Present,
    /// The release was downloaded, verified, and uploaded.
    Uploaded,
}

/// An exact release tag: `YY.M.D` with an optional pre-release suffix, the
/// same shape the generated install step accepts.
pub fn release_version(version: &str) -> Result<()> {
    let (core, pre) = version.split_once('-').unwrap_or((version, ""));
    let core_ok = {
        let parts: Vec<_> = core.split('.').collect();
        parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let pre_ok = !version.contains('-')
        || (!pre.is_empty()
            && pre.split('.').all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            }));
    ensure!(
        core_ok && pre_ok,
        "release version must be an exact tag such as 26.11.5 or 26.11.5-rc.1"
    );
    Ok(())
}

/// The two files a Linux runner installs for `version`.
fn asset_names(version: &str) -> (String, String) {
    let archive = format!("navigator-{version}-linux.tar.gz");
    let digest = format!("{archive}.sha256");
    (archive, digest)
}

/// The hex digest a `sha256sum`-format line names for `archive`.
fn expected_digest(sha_file: &str, archive: &str) -> Result<String> {
    let line = sha_file
        .lines()
        .find(|line| !line.trim().is_empty())
        .context("the release digest file is empty")?;
    let mut fields = line.split_whitespace();
    let digest = fields.next().unwrap_or_default().to_ascii_lowercase();
    let named = fields.next().map(|name| name.trim_start_matches('*'));
    ensure!(
        digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "the release digest file does not hold a SHA-256"
    );
    ensure!(
        named == Some(archive),
        "the release digest file names a different archive"
    );
    Ok(digest)
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "{byte:02x}");
        out
    })
}

/// The Forgejo side of the mirror: the package registry and the one public
/// organization that owns the package.
pub struct Registry {
    client: reqwest::Client,
    origin: String,
    token: Credential,
    source: String,
    bootstrap_owner: bool,
}

impl Registry {
    /// `origin` is the Forgejo root URL; `token` an operator token allowed to
    /// write the `navigator` organization's packages.
    pub fn new(origin: &str, token: String) -> Result<Self> {
        Self::with_credential(origin, token.into())
    }

    pub fn with_credential(origin: &str, token: Credential) -> Result<Self> {
        credential::validate_origin(origin)?;
        Ok(Self {
            client: reqwest::Client::builder()
                .timeout(Duration::from_mins(5))
                .build()?,
            origin: origin.trim_end_matches('/').to_owned(),
            token,
            source: RELEASE_DOWNLOAD_BASE.to_owned(),
            bootstrap_owner: true,
        })
    }

    /// Use the staging publisher's projection. The release organization
    /// is provisioned separately, so the publisher only needs package write access.
    pub fn with_publisher(origin: &str, token: Credential) -> Result<Self> {
        Ok(Self {
            bootstrap_owner: false,
            ..Self::with_credential(origin, token)?
        })
    }

    /// Whether a runner can read both release files from the registry.
    pub async fn is_available(&self, version: &str) -> Result<bool> {
        release_version(version)?;
        let (archive, digest) = asset_names(version);
        Ok(self.has(version, &archive).await? && self.has(version, &digest).await?)
    }

    /// Verify the staging archive as a runner reads it, against the upstream release checksum.
    pub(crate) async fn verify_archive(&self, version: &str) -> Result<String> {
        release_version(version)?;
        let (archive, checksum) = asset_names(version);
        let upstream = self.download(version, &checksum).await?;
        let expected = expected_digest(std::str::from_utf8(&upstream)?, &archive)?;
        let staged = self
            .client
            .get(self.package_url(version, &checksum))
            .send()
            .await?
            .error_for_status()
            .context("read the staging release checksum")?
            .text()
            .await?;
        ensure!(
            expected_digest(&staged, &archive)? == expected,
            "the staging release checksum differs from the published checksum"
        );
        let mut staged = self
            .client
            .get(self.package_url(version, &archive))
            .send()
            .await?
            .error_for_status()
            .context("read the staging release archive")?;
        let mut actual = Sha256::new();
        while let Some(chunk) = staged.chunk().await? {
            actual.update(chunk);
        }
        ensure!(
            hex(&actual.finalize()) == expected,
            "the staging archive differs from the published checksum"
        );
        Ok(expected)
    }

    #[cfg(test)]
    fn with_source(mut self, source: &str) -> Self {
        self.source = source.trim_end_matches('/').to_owned();
        self
    }

    fn package_url(&self, version: &str, file: &str) -> String {
        format!(
            "{}/api/packages/{FORGEJO_RELEASE_OWNER}/generic/{FORGEJO_RELEASE_PACKAGE}/{version}/{file}",
            self.origin
        )
    }

    /// Whether the registry already serves `file`. Read anonymously with
    /// `GET` (the package routes answer no `HEAD`): the organization is
    /// public, so this is exactly what a runner sees.
    async fn has(&self, version: &str, file: &str) -> Result<bool> {
        let response = self
            .client
            .get(self.package_url(version, file))
            .send()
            .await
            .context("read the Forgejo package registry")?;
        match response.status() {
            status if status.is_success() => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            status => bail!("the Forgejo package registry answered {status}"),
        }
    }

    /// Create the public owning organization when it does not exist yet.
    /// An installation that closes regular organization creation still lets
    /// a site administrator create one.
    async fn ensure_owner(&self) -> Result<()> {
        let lookup = self
            .client
            .get(format!(
                "{}/api/v1/orgs/{FORGEJO_RELEASE_OWNER}",
                self.origin
            ))
            .bearer_auth(self.token.read()?)
            .send()
            .await?;
        if lookup.status().is_success() {
            return Ok(());
        }
        ensure!(
            lookup.status() == StatusCode::NOT_FOUND,
            "the release organization cannot be read ({})",
            lookup.status()
        );
        let created = self
            .client
            .post(format!("{}/api/v1/orgs", self.origin))
            .bearer_auth(self.token.read()?)
            .json(&serde_json::json!({
                "username": FORGEJO_RELEASE_OWNER,
                "visibility": "public",
                "description": "Mirrored navigator releases for Forgejo Actions runners",
            }))
            .send()
            .await?;
        ensure!(
            created.status() == StatusCode::CREATED || created.status() == StatusCode::CONFLICT,
            "creating the public `{FORGEJO_RELEASE_OWNER}` organization was refused ({})",
            created.status()
        );
        Ok(())
    }

    async fn download(&self, version: &str, file: &str) -> Result<Vec<u8>> {
        let response = self
            .client
            .get(format!("{}/{version}/{file}", self.source))
            .send()
            .await
            .with_context(|| format!("download {file}"))?;
        ensure!(
            response.status().is_success(),
            "release {version} has no {file} ({})",
            response.status()
        );
        Ok(response.bytes().await?.to_vec())
    }

    async fn upload(&self, version: &str, file: &str, bytes: Vec<u8>) -> Result<()> {
        let expected = Sha256::digest(&bytes);
        let url = self.package_url(version, file);
        let response = self
            .client
            .put(&url)
            .bearer_auth(
                self.token
                    .read()
                    .context("release publisher identity unavailable")?,
            )
            .body(bytes)
            .send()
            .await
            .with_context(|| format!("upload {file}"))?;
        if response.status() == StatusCode::CONFLICT {
            let mut existing = self.client.get(url).send().await?.error_for_status()?;
            let mut actual = Sha256::new();
            while let Some(chunk) = existing.chunk().await? {
                actual.update(chunk);
            }
            ensure!(
                actual.finalize() == expected,
                "the Forgejo registry already contains different bytes for {file}"
            );
            return Ok(());
        }
        ensure!(
            response.status() == StatusCode::CREATED,
            "the package registry refused the publisher for {file} ({})",
            response.status()
        );
        Ok(())
    }

    /// Verify an existing mirror before allowing runners to use it.
    pub async fn ensure_verified(&self, version: &str) -> Result<()> {
        match self.ensure(version).await? {
            Mirrored::Present => drop(self.verify_archive(version).await?),
            Mirrored::Uploaded => ensure!(
                self.is_available(version).await?,
                "the published archive and checksum are unavailable to runners"
            ),
        }
        Ok(())
    }

    /// Mirror `version` when the registry does not already serve both files.
    pub async fn ensure(&self, version: &str) -> Result<Mirrored> {
        if self.is_available(version).await? {
            return Ok(Mirrored::Present);
        }
        if !self.bootstrap_owner {
            drop(
                self.token
                    .read()
                    .context("release publisher identity unavailable")?,
            );
        }
        let (archive, digest_file) = asset_names(version);
        let digest_bytes = self.download(version, &digest_file).await?;
        let expected = expected_digest(&String::from_utf8_lossy(&digest_bytes), &archive)?;
        let archive_bytes = self.download(version, &archive).await?;
        let actual = hex(&Sha256::digest(&archive_bytes));
        ensure!(
            actual == expected,
            "release {version}'s archive does not match its published SHA-256; nothing was uploaded"
        );
        if self.bootstrap_owner {
            self.ensure_owner().await?;
        }
        // The archive first: a runner that finds the digest file finds the
        // archive it names.
        self.upload(version, &archive, archive_bytes).await?;
        self.upload(version, &digest_file, digest_bytes).await?;
        Ok(Mirrored::Uploaded)
    }
}

/// `navigator forgejo release mirror --url <forgejo> --version <tag>`.
pub fn run(url: &str, version: &str) -> Result<()> {
    mirror(
        &Registry::with_credential(url, Credential::operator(url))?,
        version,
    )
}

fn mirror(registry: &Registry, version: &str) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // The operator named the version; echoing a value parsed from the
    // command line trips CodeQL's cleartext-logging rule, so it is not repeated.
    match runtime.block_on(registry.ensure(version))? {
        Mirrored::Present => println!("The release is already mirrored"),
        Mirrored::Uploaded => println!("The release was mirrored and its SHA-256 verified"),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_bytes, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const VERSION: &str = "26.11.5";
    const ARCHIVE: &[u8] = b"synthetic archive bytes";

    fn digest_line() -> String {
        format!(
            "{}  navigator-{VERSION}-linux.tar.gz\n",
            hex(&Sha256::digest(ARCHIVE))
        )
    }

    fn package(file: &str) -> String {
        format!("/api/packages/navigator/generic/navigator/{VERSION}/{file}")
    }

    /// `CodeQL` treats every value parsed from the command line as a secret
    /// (`rust/cleartext-logging`); the verb's report must not print one.
    #[test]
    fn the_mirror_report_does_not_echo_the_version_flag() {
        let source = include_str!("forgejo_release.rs");
        let run = &source[source.find("pub fn run(").unwrap()..];
        let run = &run[..run.find("\n}\n").unwrap()];
        for line in run.lines().filter(|line| line.contains("println!")) {
            assert!(!line.contains("{version}"), "{line}");
        }
    }

    #[test]
    fn only_exact_release_tags_are_mirrored() {
        for good in ["26.11.5", "26.11.5-rc.1", "1.2.3-alpha-2"] {
            assert!(release_version(good).is_ok(), "{good}");
        }
        for bad in [
            "latest",
            "26.11",
            "26.11.5-",
            "../26.11.5",
            "26.11.5/x",
            "v26.11.5",
        ] {
            assert!(release_version(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_digest_file_must_name_the_archive_it_covers() {
        let archive = "navigator-26.11.5-linux.tar.gz";
        assert!(expected_digest(&digest_line(), archive).is_ok());
        assert!(expected_digest(&digest_line(), "navigator-26.11.5-macos.tar.gz").is_err());
        assert!(expected_digest("short  navigator-26.11.5-linux.tar.gz", archive).is_err());
    }

    #[tokio::test]
    async fn staging_archive_requires_the_published_digest_and_matching_bytes() {
        for (digest, bytes, valid) in [
            (digest_line(), ARCHIVE, true),
            (digest_line(), b"different bytes".as_slice(), false),
            (
                format!("{}  navigator-{VERSION}-linux.tar.gz\n", "0".repeat(64)),
                ARCHIVE,
                false,
            ),
        ] {
            let upstream = MockServer::start().await;
            let staging = MockServer::start().await;
            let (archive, checksum) = asset_names(VERSION);
            Mock::given(method("GET"))
                .and(path(format!("/{VERSION}/{checksum}")))
                .respond_with(ResponseTemplate::new(200).set_body_string(digest_line()))
                .mount(&upstream)
                .await;
            Mock::given(method("GET"))
                .and(path(package(&checksum)))
                .respond_with(ResponseTemplate::new(200).set_body_string(digest))
                .mount(&staging)
                .await;
            Mock::given(method("GET"))
                .and(path(package(&archive)))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
                .mount(&staging)
                .await;
            let registry = Registry::new(&staging.uri(), "synthetic".into())
                .unwrap()
                .with_source(&upstream.uri());
            let result = registry.verify_archive(VERSION).await;
            if valid {
                assert_eq!(result.unwrap(), hex(&Sha256::digest(ARCHIVE)));
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[tokio::test]
    async fn the_standing_publisher_refuses_a_corrupt_archive_even_when_both_files_exist() {
        let staging = MockServer::start().await;
        let upstream = MockServer::start().await;
        let (archive, checksum) = asset_names(VERSION);
        Mock::given(method("GET"))
            .and(path(format!("/{VERSION}/{checksum}")))
            .respond_with(ResponseTemplate::new(200).set_body_string(digest_line()))
            .mount(&upstream)
            .await;
        Mock::given(method("GET"))
            .and(path(package(&checksum)))
            .respond_with(ResponseTemplate::new(200).set_body_string(digest_line()))
            .mount(&staging)
            .await;
        Mock::given(method("GET"))
            .and(path(package(&archive)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"corrupt".as_slice()))
            .mount(&staging)
            .await;
        let registry = Registry::with_publisher(&staging.uri(), "publisher".to_owned().into())
            .unwrap()
            .with_source(&upstream.uri());
        let error = registry.ensure_verified(VERSION).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("archive differs from the published checksum"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn a_present_release_is_not_downloaded_again() {
        let forgejo = MockServer::start().await;
        Mock::given(method("GET"))
            .and(wiremock::matchers::path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(200))
            .expect(2)
            .mount(&forgejo)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(201))
            .expect(0)
            .mount(&forgejo)
            .await;
        let registry = Registry::new(&forgejo.uri(), "operator".into())
            .unwrap()
            .with_source("https://github.invalid/");
        assert_eq!(registry.ensure(VERSION).await.unwrap(), Mirrored::Present);
    }

    #[tokio::test]
    async fn a_missing_release_is_verified_then_uploaded_with_the_selected_publisher() {
        for bootstrap_owner in [true, false] {
            let forgejo = MockServer::start().await;
            let github = MockServer::start().await;
            let (archive, digest) = asset_names(VERSION);
            let bytes = digest_line();
            Mock::given(method("GET"))
                .and(wiremock::matchers::path_regex("^/api/packages/"))
                .respond_with(ResponseTemplate::new(404))
                .mount(&forgejo)
                .await;
            for (file, content) in [(&archive, ARCHIVE), (&digest, bytes.as_bytes())] {
                Mock::given(method("GET"))
                    .and(path(format!("/{VERSION}/{file}")))
                    .respond_with(ResponseTemplate::new(200).set_body_bytes(content))
                    .mount(&github)
                    .await;
                let auth = if bootstrap_owner {
                    "Bearer operator"
                } else {
                    "Bearer publisher"
                };
                Mock::given(method("PUT"))
                    .and(path(package(file)))
                    .and(header("authorization", auth))
                    .and(body_bytes(content))
                    .respond_with(ResponseTemplate::new(201))
                    .expect(1)
                    .mount(&forgejo)
                    .await;
            }
            Mock::given(method("GET"))
                .and(path("/api/v1/orgs/navigator"))
                .respond_with(ResponseTemplate::new(if bootstrap_owner {
                    200
                } else {
                    403
                }))
                .expect(u64::from(bootstrap_owner))
                .mount(&forgejo)
                .await;

            let registry = if bootstrap_owner {
                Registry::new(&forgejo.uri(), "operator".into())
            } else {
                Registry::with_publisher(&forgejo.uri(), "publisher".into())
            }
            .unwrap()
            .with_source(&github.uri());
            assert_eq!(registry.ensure(VERSION).await.unwrap(), Mirrored::Uploaded);
            let uploads: Vec<_> = forgejo
                .received_requests()
                .await
                .unwrap()
                .into_iter()
                .filter(|request| request.method.as_str() == "PUT")
                .map(|request| request.url.path().to_owned())
                .collect();
            assert_eq!(uploads, [package(&archive), package(&digest)]);
        }
    }

    #[tokio::test]
    async fn an_upload_conflict_requires_matching_anonymous_readback() {
        let forgejo = MockServer::start().await;
        let file = asset_names(VERSION).0;
        Mock::given(method("PUT"))
            .and(path(package(&file)))
            .respond_with(ResponseTemplate::new(409))
            .expect(2)
            .mount(&forgejo)
            .await;
        Mock::given(method("GET"))
            .and(path(package(&file)))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(ARCHIVE))
            .expect(2)
            .mount(&forgejo)
            .await;
        let registry = Registry::new(&forgejo.uri(), "operator".into()).unwrap();
        registry
            .upload(VERSION, &file, ARCHIVE.to_vec())
            .await
            .unwrap();
        assert!(registry.upload(VERSION, &file, vec![0]).await.is_err());
        assert!(forgejo
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| {
                request.method != "GET" || !request.headers.contains_key("authorization")
            }));
    }

    #[tokio::test]
    async fn a_tampered_archive_uploads_nothing() {
        let forgejo = MockServer::start().await;
        let github = MockServer::start().await;
        Mock::given(method("GET"))
            .and(wiremock::matchers::path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&forgejo)
            .await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/{VERSION}/navigator-{VERSION}-linux.tar.gz.sha256"
            )))
            .respond_with(ResponseTemplate::new(200).set_body_string(digest_line()))
            .mount(&github)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/{VERSION}/navigator-{VERSION}-linux.tar.gz")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"other bytes".to_vec()))
            .mount(&github)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(201))
            .expect(0)
            .mount(&forgejo)
            .await;
        let registry = Registry::new(&forgejo.uri(), "operator".into())
            .unwrap()
            .with_source(&github.uri());
        assert!(registry.ensure(VERSION).await.is_err());
    }

    #[test]
    fn credentials_and_cleartext_origins_are_refused() {
        for origin in [
            "http://forge.example.test",
            "https://user:secret@forge.example.test",
            "https://forge.example.test?token=secret",
        ] {
            assert!(
                Registry::new(origin, "operator".into()).is_err(),
                "{origin}"
            );
        }
    }

    #[test]
    fn the_mirror_verb_reports_a_present_release_and_a_refused_registry() {
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let (present, refused) = server_runtime.block_on(async {
            let present = MockServer::start().await;
            Mock::given(method("GET"))
                .and(wiremock::matchers::path_regex("^/api/packages/"))
                .respond_with(ResponseTemplate::new(200))
                .mount(&present)
                .await;
            let refused = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(ResponseTemplate::new(500))
                .mount(&refused)
                .await;
            (present, refused)
        });
        let registry = |server: &MockServer| {
            Registry::new(&server.uri(), "operator".into())
                .unwrap()
                .with_source("https://github.invalid/")
        };
        mirror(&registry(&present), VERSION).unwrap();
        assert!(mirror(&registry(&refused), VERSION).is_err());
        drop(server_runtime);
    }
}
