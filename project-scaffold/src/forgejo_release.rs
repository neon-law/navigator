//! Read and mirror the immutable release that generated Forgejo jobs install.

use std::{borrow::Cow, future::Future, time::Duration};

use anyhow::{bail, ensure, Context, Result};
use reqwest::StatusCode;
use sha2::{Digest, Sha256};

use crate::{FORGEJO_RELEASE_OWNER, FORGEJO_RELEASE_PACKAGE, RELEASE_DOWNLOAD_BASE};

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

/// An identity that supplies a current Forgejo credential for each request.
pub trait ReleaseCredential: Sync {
    fn read(&self) -> impl Future<Output = Result<Cow<'_, str>>> + Send;
}

impl ReleaseCredential for String {
    fn read(&self) -> impl Future<Output = Result<Cow<'_, str>>> + Send {
        std::future::ready(Ok(Cow::Borrowed(self.as_str())))
    }
}

/// Git OAuth cannot read the release organization. An authenticated site can publish instead.
#[derive(Debug)]
pub struct OrganizationUnreadable;

impl std::fmt::Display for OrganizationUnreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the Git credential cannot read the Forgejo release organization")
    }
}

impl std::error::Error for OrganizationUnreadable {}

pub const MIRROR_PATH: &str = "/app/api/forgejo/releases/mirror";

/// The door that mints a person's own short-lived Forgejo Git credential.
/// The operator exchange asks it once per forge host the work needs.
pub const GIT_CREDENTIAL_PATH: &str = "/app/api/forgejo/git-credential";

/// The Forgejo package registry and its dedicated public release organization.
/// The Forgejo package registry and its dedicated public release organization.
pub struct Registry<C> {
    client: reqwest::Client,
    origin: String,
    token: C,
    source: String,
    bootstrap_owner: bool,
}

impl<C: ReleaseCredential> Registry<C> {
    /// `origin` is the Forgejo root URL; `token` an operator token allowed to
    /// write the `navigator` organization's packages.
    pub fn new(origin: &str, token: String) -> Result<Self>
    where
        C: From<String>,
    {
        Self::with_credential(origin, token.into())
    }

    pub fn with_credential(origin: &str, token: C) -> Result<Self> {
        validate_origin(origin)?;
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
    pub fn with_publisher(origin: &str, token: C) -> Result<Self> {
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
    pub async fn verify_archive(&self, version: &str) -> Result<String> {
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
    async fn owner_exists(&self) -> Result<bool> {
        let lookup = self
            .client
            .get(format!(
                "{}/api/v1/orgs/{FORGEJO_RELEASE_OWNER}",
                self.origin
            ))
            .bearer_auth(self.token.read().await.context(OrganizationUnreadable)?)
            .send()
            .await?;
        match lookup.status() {
            status if status.is_success() => Ok(true),
            StatusCode::NOT_FOUND => Ok(false),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(OrganizationUnreadable.into()),
            status => bail!("the release organization cannot be read ({status})"),
        }
    }

    async fn create_owner(&self) -> Result<()> {
        let created = self
            .client
            .post(format!("{}/api/v1/orgs", self.origin))
            .bearer_auth(self.token.read().await?)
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
                    .await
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
                    .await
                    .context("release publisher identity unavailable")?,
            );
        }
        let create_owner = self.bootstrap_owner && !self.owner_exists().await?;
        let (archive, digest_file) = asset_names(version);
        let digest_bytes = self.download(version, &digest_file).await?;
        let expected = expected_digest(&String::from_utf8_lossy(&digest_bytes), &archive)?;
        let archive_bytes = self.download(version, &archive).await?;
        let actual = hex(&Sha256::digest(&archive_bytes));
        ensure!(
            actual == expected,
            "release {version}'s archive does not match its published SHA-256; nothing was uploaded"
        );
        if create_owner {
            self.create_owner().await?;
        }
        // The archive first: a runner that finds the digest file finds the
        // archive it names.
        self.upload(version, &archive, archive_bytes).await?;
        self.upload(version, &digest_file, digest_bytes).await?;
        Ok(Mirrored::Uploaded)
    }
}

pub fn validate_origin(origin: &str) -> Result<url::Url> {
    let url = url::Url::parse(origin).context("parse Forgejo origin")?;
    let loopback = match url.host() {
        Some(url::Host::Domain("localhost")) => true,
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    ensure!(
        url.has_host()
            && (url.scheme() == "https" || (url.scheme() == "http" && loopback))
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none(),
        "Forgejo requires an HTTPS origin (HTTP only on loopback)"
    );
    Ok(url)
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

    type Registry = super::Registry<String>;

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
        let registry = Registry::with_publisher(&staging.uri(), "publisher".to_owned())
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
    async fn the_owner_lookup_separates_a_refused_credential_from_a_broken_forge() {
        for (status, refused) in [(401, true), (403, true), (500, false)] {
            let forgejo = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/api/v1/orgs/navigator"))
                .respond_with(ResponseTemplate::new(status))
                .mount(&forgejo)
                .await;
            let registry = Registry::new(&forgejo.uri(), "operator".into()).unwrap();
            let error = registry.owner_exists().await.unwrap_err();
            assert_eq!(error.is::<OrganizationUnreadable>(), refused, "{status}");
            if refused {
                assert_eq!(
                    error.to_string(),
                    "the Git credential cannot read the Forgejo release organization"
                );
            } else {
                assert!(error.to_string().contains("cannot be read (500"), "{error}");
            }
        }
    }

    #[tokio::test]
    async fn creating_the_owner_accepts_created_or_existing_and_refuses_the_rest() {
        for (status, accepted) in [(201, true), (409, true), (422, false)] {
            let forgejo = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/v1/orgs"))
                .and(header("authorization", "Bearer operator"))
                .respond_with(ResponseTemplate::new(status))
                .expect(1)
                .mount(&forgejo)
                .await;
            let registry = Registry::new(&forgejo.uri(), "operator".into()).unwrap();
            assert_eq!(registry.create_owner().await.is_ok(), accepted, "{status}");
        }
    }

    #[tokio::test]
    async fn a_verified_mirror_bootstraps_the_owner_and_rereads_what_it_uploaded() {
        let forgejo = MockServer::start().await;
        let github = MockServer::start().await;
        let (archive, digest) = asset_names(VERSION);
        let bytes = digest_line();
        Mock::given(method("GET"))
            .and(wiremock::matchers::path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&forgejo)
            .await;
        Mock::given(method("GET"))
            .and(wiremock::matchers::path_regex("^/api/packages/"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&forgejo)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/orgs/navigator"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&forgejo)
            .await;
        Mock::given(method("POST"))
            .and(path("/api/v1/orgs"))
            .respond_with(ResponseTemplate::new(201))
            .expect(1)
            .mount(&forgejo)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(201))
            .expect(2)
            .mount(&forgejo)
            .await;
        for (file, content) in [(&archive, ARCHIVE), (&digest, bytes.as_bytes())] {
            Mock::given(method("GET"))
                .and(path(format!("/{VERSION}/{file}")))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(content))
                .mount(&github)
                .await;
        }
        let registry = Registry::new(&forgejo.uri(), "operator".into())
            .unwrap()
            .with_source(&github.uri());
        registry.ensure_verified(VERSION).await.unwrap();
    }

    #[tokio::test]
    async fn a_missing_download_and_a_refused_upload_name_their_status() {
        let forgejo = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&forgejo)
            .await;
        Mock::given(method("PUT"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&forgejo)
            .await;
        let registry = Registry::new(&forgejo.uri(), "operator".into())
            .unwrap()
            .with_source(&forgejo.uri());
        let missing = registry.download(VERSION, "absent.txt").await.unwrap_err();
        assert!(
            missing
                .to_string()
                .starts_with("release 26.11.5 has no absent.txt (404"),
            "{missing}"
        );
        let refused = registry
            .upload(VERSION, "absent.txt", vec![1])
            .await
            .unwrap_err();
        assert!(
            refused
                .to_string()
                .starts_with("the package registry refused the publisher for absent.txt (500"),
            "{refused}"
        );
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

    /// The digest is served, and the connection drops at the step under test.
    #[tokio::test]
    async fn a_dropped_connection_names_the_file_it_was_moving() {
        async fn dropping() -> String {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let origin = format!("http://{}", listener.local_addr().unwrap());
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    drop(stream);
                }
            });
            origin
        }
        let gone = dropping().await;
        let registry = Registry::new(&gone, "operator".into())
            .unwrap()
            .with_source(&gone);
        let error = registry.download(VERSION, "sample.txt").await.unwrap_err();
        assert_eq!(error.to_string(), "download sample.txt");
        let error = registry
            .upload(VERSION, "sample.txt", b"bytes".to_vec())
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "upload sample.txt");
    }

    #[test]
    fn credentials_and_cleartext_origins_are_refused() {
        assert!(validate_origin("http://[::1]:3000").is_ok());
        assert!(validate_origin("http://[2001:db8::1]:3000").is_err());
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
}
