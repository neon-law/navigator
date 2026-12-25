//! Shared container-registry helpers.
//!
//! CI (`deploy.yml`) builds and pushes every navigator image to the registry
//! configured by `NAVIGATOR_IMAGE_REGISTRY`, tagged with an immutable release
//! name. Three callers resolve and verify those tags and must
//! do it identically, so the logic lives here once:
//!
//! - `ship` — rolls **prod** onto a published tag.
//! - `deploy` / `up` — pull the published images into the **local KIND**
//!   cluster instead of building them on the host.
//! - `worktree_env --demo` — pulls the full stack into a per-worktree
//!   demo cluster.
//!
//! Authentication and retention are properties of the selected registry.
//!
//! A fork that sets `NAVIGATOR_IMAGE_REGISTRY` to a public registry such as
//! `ghcr.io/<owner>` still resolves tags anonymously: those registries mint a
//! pull token for a public package to anyone who asks.

use anyhow::{bail, Context, Result};

/// Resolve the registry prefix from the environment.
///
/// One variable, where the GAR path needed three — a region, a hub project,
/// and a repository name, any two of which could disagree and produce a
/// syntactically valid reference to somewhere no image had ever been pushed.
pub fn registry_from_env() -> Result<String> {
    registry_from_value(std::env::var("NAVIGATOR_IMAGE_REGISTRY").ok())
}

fn registry_from_value(value: Option<String>) -> Result<String> {
    value
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!("NAVIGATOR_IMAGE_REGISTRY must be set to <host>/<namespace>")
        })
}

/// Full image reference `<registry>/<image>:<tag>`.
#[must_use]
pub fn image_ref(registry: &str, image: &str, tag: &str) -> String {
    format!("{registry}/{image}:{tag}")
}

/// Reject a `--tag` that is not an immutable release tag — rolling `latest`,
/// `buildcache`, or `ci-<sha>` onto a workload is exactly the unauditable
/// deploy we forbid.
pub fn validate_release_tag(tag: &str) -> Result<()> {
    crate::release::parse(tag)
        .map(|_| ())
        .with_context(|| format!("--tag must be an immutable release tag, got `{tag}`"))
}

/// The newest immutable release tag in `tags`.
///
/// Ordering is semver's, so a base version outranks its own prerelease and
/// `26.8.22` is correctly newer than `26.8.22-hotfix.22`. Non-release tags are
/// ignored.
#[must_use]
pub fn pick_latest_release_tag(tags: &[String]) -> Option<String> {
    let latest = crate::release::highest_release(tags)?;
    // Return the tag as the registry spells it rather than the re-rendered
    // version: the string is about to be used as an image reference, and a
    // round-trip through `Version` is a chance to hand back something the
    // registry does not have.
    tags.iter()
        .find(|tag| crate::release::parse(tag).ok().as_ref() == Some(&latest))
        .cloned()
}

/// Resolve the latest published immutable release tag for `<registry>/<image>`.
/// Errors when the package has no release tag yet — a fork whose `main` has
/// never carried a version bump has published nothing.
pub fn resolve_latest_tag(registry: &str, image: &str) -> Result<String> {
    latest_published(registry, image, &fetch_tags(registry, image)?)
}

fn latest_published(registry: &str, image: &str, tags: &[String]) -> Result<String> {
    pick_latest_release_tag(tags).with_context(|| {
        format!("no release tag on {registry}/{image} — has a version bump landed on main yet?")
    })
}

/// Whether `host` is an Artifact Registry Docker host (`<region>-docker.pkg.dev`).
fn is_artifact_registry(host: &str) -> bool {
    host.ends_with("-docker.pkg.dev")
}

/// List an image's tags via the Docker Registry v2 API at
/// `https://<host>/v2/<namespace>/<image>/tags/list`.
///
/// Builds a private current-thread runtime so callers stay sync.
///
/// Authentication depends on the registry. Artifact Registry is private, so the
/// caller's Google access token is sent as the bearer directly. Any other
/// registry (a fork's public `ghcr.io/<owner>`) is asked for an anonymous pull
/// token first, which it mints for a public package to anyone who asks.
pub fn fetch_tags(registry: &str, image: &str) -> Result<Vec<String>> {
    let (host, namespace) = registry.split_once('/').with_context(|| {
        format!("registry `{registry}` is not `<host>/<namespace>` — cannot list tags")
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("build tokio runtime for registry tag resolution")?;
    let repository = format!("{namespace}/{image}");
    runtime.block_on(tags_from_urls(
        registry,
        host,
        &repository,
        &format!("https://{host}/token?scope=repository:{repository}:pull&service={host}"),
        &format!("https://{host}/v2/{repository}/tags/list"),
    ))
}

/// The bearer that reads `repository` on `host`: see [`fetch_tags`].
async fn pull_token(
    client: &reqwest::Client,
    host: &str,
    repository: &str,
    token_url: &str,
) -> Result<String> {
    if is_artifact_registry(host) {
        return super::gcp::auth::adc_token_provider()
            .await
            .context("acquire a Google credential to read the private image registry")?
            .token()
            .await
            .context("mint a Google access token for the image registry");
    }
    client
        .get(token_url)
        .send()
        .await
        .context("request registry pull token")?
        .json::<serde_json::Value>()
        .await
        .context("parse registry token response")?
        .get("token")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
        .with_context(|| format!("{host} returned no pull token for {repository}"))
}

async fn tags_from_urls(
    registry: &str,
    host: &str,
    repository: &str,
    token_url: &str,
    list_url: &str,
) -> Result<Vec<String>> {
    let client = reqwest::Client::new();
    let token = pull_token(&client, host, repository, token_url).await?;
    let resp = client
        .get(list_url)
        .bearer_auth(token)
        .send()
        .await
        .context("request registry tags/list")?;
    if !resp.status().is_success() {
        bail!(
            "tags/list for {repository} returned {} — is the image published, and does the \
             caller hold `roles/artifactregistry.reader` on {registry}? Images there are \
             deleted 7 days after push, so a tag older than a week is gone.",
            resp.status()
        );
    }
    let body: serde_json::Value = resp.json().await.context("parse registry tags/list")?;
    let tags = body
        .get("tags")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();
    Ok(tags)
}

/// Whether `tag` is published for `<registry>/<image>`.
pub fn tag_exists(registry: &str, image: &str, tag: &str) -> Result<bool> {
    Ok(fetch_tags(registry, image)?.contains(&tag.to_owned()))
}

/// Resolve an immutable image tag to the registry's canonical manifest digest.
pub fn tag_digest(registry: &str, image: &str, tag: &str) -> Result<String> {
    let (host, namespace) = registry.split_once('/').with_context(|| {
        format!("registry `{registry}` is not `<host>/<namespace>` — cannot resolve digest")
    })?;
    let repository = format!("{namespace}/{image}");
    let token_url =
        format!("https://{host}/token?scope=repository:{repository}:pull&service={host}");
    let manifest_url = format!("https://{host}/v2/{repository}/manifests/{tag}");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("build tokio runtime for registry digest lookup")?;
    runtime.block_on(tag_digest_from_urls(
        host,
        &repository,
        tag,
        &token_url,
        &manifest_url,
    ))
}

async fn tag_digest_from_urls(
    host: &str,
    repository: &str,
    tag: &str,
    token_url: &str,
    manifest_url: &str,
) -> Result<String> {
    let client = reqwest::Client::new();
    let token = pull_token(&client, host, repository, token_url).await?;
    let response = client
        .get(manifest_url)
        .bearer_auth(token)
        .header(
            reqwest::header::ACCEPT,
            "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.oci.image.manifest.v1+json, application/vnd.docker.distribution.manifest.v2+json",
        )
        .send()
        .await
        .context("request registry image manifest")?;
    if !response.status().is_success() {
        bail!(
            "manifest for {repository}:{tag} returned {}",
            response.status()
        );
    }
    response
        .headers()
        .get("docker-content-digest")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
        .with_context(|| format!("registry returned no canonical digest for {repository}:{tag}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_REGISTRY: &str = "ghcr.io/example/navigator";

    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn an_image_with_no_release_tag_has_no_latest_and_a_bare_host_has_no_tags() {
        let tags = ["latest", "26.11.5", "26.11.6"].map(str::to_owned);
        assert_eq!(
            latest_published(TEST_REGISTRY, "web", &tags).unwrap(),
            "26.11.6"
        );
        let error = latest_published(TEST_REGISTRY, "web", &tags[..1]).unwrap_err();
        assert!(error
            .to_string()
            .contains("no release tag on ghcr.io/example/navigator/web"));
        assert!(tag_exists("bare-host", "web", "26.11.5").is_err());
    }

    #[test]
    fn a_registry_without_a_namespace_is_refused_before_any_request() {
        let latest = resolve_latest_tag("registry.example", "navigator-web")
            .unwrap_err()
            .to_string();
        assert!(latest.contains("is not `<host>/<namespace>`"), "{latest}");
        assert!(latest.contains("cannot list tags"), "{latest}");
        let digest = tag_digest("registry.example", "navigator-web", "26.10.12")
            .unwrap_err()
            .to_string();
        assert!(digest.contains("cannot resolve digest"), "{digest}");
    }

    #[test]
    fn the_registry_comes_from_its_one_environment_variable() {
        std::env::set_var("NAVIGATOR_IMAGE_REGISTRY", TEST_REGISTRY);
        assert_eq!(registry_from_env().unwrap(), TEST_REGISTRY);
        std::env::remove_var("NAVIGATOR_IMAGE_REGISTRY");
        assert!(registry_from_env().is_err());
    }

    #[tokio::test]
    async fn tag_digest_uses_public_pull_token_and_returns_canonical_digest() {
        let server = MockServer::start().await;
        let repository = "team/navigator-web";
        let tag = "26.10.12";
        Mock::given(method("GET"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "pull-token"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/v2/{repository}/manifests/{tag}")))
            .and(header("authorization", "Bearer pull-token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("docker-content-digest", "sha256:canonical")
                    .set_body_string("{}"),
            )
            .mount(&server)
            .await;

        assert_eq!(
            tag_digest_from_urls(
                "registry.example",
                repository,
                tag,
                &format!("{}/token", server.uri()),
                &format!("{}/v2/{repository}/manifests/{tag}", server.uri()),
            )
            .await
            .unwrap(),
            "sha256:canonical"
        );
    }

    #[tokio::test]
    async fn tag_digest_reports_missing_pull_token_and_manifest_digest() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        let repository = "team/navigator-web";
        let tag = "26.10.12";
        let token_error = tag_digest_from_urls(
            "registry.example",
            repository,
            tag,
            &format!("{}/token", server.uri()),
            &format!("{}/v2/{repository}/manifests/{tag}", server.uri()),
        )
        .await
        .unwrap_err();
        assert!(token_error.to_string().contains("returned no pull token"));

        let missing_digest_server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "pull-token"
            })))
            .mount(&missing_digest_server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/v2/{repository}/manifests/{tag}")))
            .respond_with(ResponseTemplate::new(200).set_body_string("{}"))
            .mount(&missing_digest_server)
            .await;
        let digest_error = tag_digest_from_urls(
            "registry.example",
            repository,
            tag,
            &format!("{}/token", missing_digest_server.uri()),
            &format!(
                "{}/v2/{repository}/manifests/{tag}",
                missing_digest_server.uri()
            ),
        )
        .await
        .unwrap_err();
        assert!(digest_error.to_string().contains("no canonical digest"));
    }

    #[tokio::test]
    async fn tag_digest_rejects_an_unpublished_manifest() {
        let server = MockServer::start().await;
        let repository = "team/navigator-web";
        let tag = "26.10.12";
        Mock::given(method("GET"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "token": "pull-token"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/v2/{repository}/manifests/{tag}")))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let error = tag_digest_from_urls(
            "registry.example",
            repository,
            tag,
            &format!("{}/token", server.uri()),
            &format!("{}/v2/{repository}/manifests/{tag}", server.uri()),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("returned 404"));
    }

    #[test]
    fn pick_latest_release_tag_takes_the_newest_and_ignores_non_releases() {
        let tags = vec![
            "latest".to_string(),
            "26.6.10".to_string(),
            "ci-deadbeef".to_string(),
            "26.6.23".to_string(),
            "26.5.31".to_string(),
        ];
        assert_eq!(pick_latest_release_tag(&tags), Some("26.6.23".to_string()));
        // A BASE VERSION OUTRANKS ITS OWN PRERELEASE. This is the assertion that
        // reversed: the retired hand-rolled ordering put `-hotfix.N` above the
        // version it hangs off, so `ops ship` resolving "latest" would roll the
        // hotfix over the release that superseded it. Semver — and therefore
        // Cargo, and therefore every consumer — orders it the other way.
        assert_eq!(
            pick_latest_release_tag(&[
                "26.8.19-hotfix.9".to_string(),
                "26.8.19".to_string(),
                "26.8.19-hotfix.14".to_string(),
            ]),
            Some("26.8.19".to_string())
        );
        // Among prereleases of one base, the larger number wins.
        assert_eq!(
            pick_latest_release_tag(&[
                "26.8.19-hotfix.9".to_string(),
                "26.8.19-hotfix.14".to_string(),
            ]),
            Some("26.8.19-hotfix.14".to_string())
        );
        // Regression: numeric, not lexical, ordering. A plain string `max`
        // would pick `26.6.5` over `26.6.30` ("5" > "3") and `26.6.x` over
        // `26.10.x` ("6" > "1") — both chronologically wrong.
        assert_eq!(
            pick_latest_release_tag(&[
                "26.6.5".to_string(),
                "26.6.30".to_string(),
                "26.10.5".to_string(),
            ]),
            Some("26.10.5".to_string())
        );
        // A later month wins even though its day is smaller.
        assert_eq!(
            pick_latest_release_tag(&["26.6.30".to_string(), "26.7.1".to_string()]),
            Some("26.7.1".to_string())
        );
        assert_eq!(
            pick_latest_release_tag(&["latest".to_string(), "ci-x".to_string()]),
            None
        );
    }

    async fn listed(server: &MockServer) -> Result<Vec<String>> {
        tags_from_urls(
            TEST_REGISTRY,
            "registry.example",
            "team/navigator-web",
            &format!("{}/token", server.uri()),
            &format!("{}/v2/team/navigator-web/tags/list", server.uri()),
        )
        .await
    }

    #[tokio::test]
    async fn tags_are_listed_with_the_public_pull_token() {
        let server = MockServer::start().await;
        assert!(listed(&server).await.is_err(), "no token endpoint yet");
        Mock::given(method("GET"))
            .and(path("/token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"token": "pull-token"})),
            )
            .mount(&server)
            .await;
        let refused = listed(&server).await.unwrap_err().to_string();
        assert!(
            refused.starts_with("tags/list for team/navigator-web returned 404")
                && refused.contains(TEST_REGISTRY),
            "{refused}"
        );
        Mock::given(method("GET"))
            .and(path("/v2/team/navigator-web/tags/list"))
            .and(header("authorization", "Bearer pull-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({"name": "team/navigator-web", "tags": ["26.6.23", 7, "latest"]}),
            ))
            .mount(&server)
            .await;
        assert_eq!(listed(&server).await.unwrap(), ["26.6.23", "latest"]);
    }

    #[tokio::test]
    async fn a_package_without_tags_lists_none_and_a_tokenless_registry_is_named() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert_eq!(
            listed(&server).await.unwrap_err().to_string(),
            "registry.example returned no pull token for team/navigator-web"
        );
        Mock::given(method("GET"))
            .and(path("/token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"token": "pull-token"})),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v2/team/navigator-web/tags/list"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .mount(&server)
            .await;
        assert!(listed(&server).await.unwrap().is_empty());
    }

    #[test]
    fn validate_release_tag_rejects_non_release() {
        assert!(validate_release_tag("26.6.23").is_ok());
        assert!(validate_release_tag("26.8.19-hotfix.14").is_ok());
        assert!(validate_release_tag("latest").is_err());
        assert!(validate_release_tag("buildcache").is_err());
        assert!(validate_release_tag("ci-abc").is_err());
    }

    #[test]
    fn image_ref_composes_the_published_path() {
        let reg = TEST_REGISTRY;
        assert_eq!(
            image_ref(reg, "navigator-web", "26.6.23"),
            format!("{TEST_REGISTRY}/navigator-web:26.6.23")
        );
    }

    #[test]
    fn a_registry_is_a_host_and_a_namespace() {
        let (host, namespace) = TEST_REGISTRY
            .split_once('/')
            .expect("the registry names a host and a namespace");
        assert_eq!(host, "ghcr.io");
        assert_eq!(namespace, "example/navigator");
        assert!(!is_artifact_registry(host));
    }

    #[test]
    fn registry_configuration_is_required() {
        for blank in [None, Some(String::new()), Some("   ".to_string())] {
            assert!(registry_from_value(blank).is_err());
        }
        assert_eq!(
            registry_from_value(Some(TEST_REGISTRY.into())).unwrap(),
            TEST_REGISTRY
        );
        assert_eq!(super::super::ship::images_registry(None), "");
    }

    #[test]
    fn a_malformed_registry_lookup_remains_an_error() {
        let error = tag_exists("not-a-registry", "navigator-web", "26.6.23")
            .expect_err("a malformed registry must not look like an absent tag");
        assert!(
            error.to_string().contains("is not `<host>/<namespace>`"),
            "{error}"
        );
        let digest_error = tag_digest("not-a-registry", "navigator-web", "26.6.23")
            .expect_err("a malformed registry must not look like an absent digest");
        assert!(digest_error.to_string().contains("cannot resolve digest"));
    }

    #[test]
    fn an_unreachable_registry_is_an_error_for_tags_and_digests() {
        let registry = "127.0.0.1:1/example";
        for error in [
            tag_exists(registry, "navigator-web", "26.6.23").unwrap_err(),
            resolve_latest_tag(registry, "navigator-web").unwrap_err(),
            tag_digest(registry, "navigator-web", "26.6.23")
                .map(|_| false)
                .unwrap_err(),
        ] {
            assert_eq!(error.to_string(), "request registry pull token");
        }
    }

    #[tokio::test]
    async fn artifact_registry_is_read_with_the_google_credential_not_a_pull_token() {
        std::env::set_var("DEVX_GCP_FAKE_TOKEN", "1");
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v2/example/images/navigator-web/tags/list"))
            .and(header("authorization", "Bearer unused"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"tags": ["26.10.12", 7]})),
            )
            .mount(&server)
            .await;
        let tags = tags_from_urls(
            "us-docker.pkg.dev/example/images",
            "us-docker.pkg.dev",
            "example/images/navigator-web",
            &format!("{}/token", server.uri()),
            &format!("{}/v2/example/images/navigator-web/tags/list", server.uri()),
        )
        .await
        .unwrap();
        assert_eq!(tags, ["26.10.12"]);
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .all(|request| request.url.path() != "/token"));
    }

    /// A fork overrides the one variable and every image follows.
    #[test]
    fn a_fork_overrides_the_whole_namespace() {
        assert_eq!(
            super::super::ship::images_registry(Some("ghcr.io/acme")),
            "ghcr.io/acme"
        );
    }

    /// An unreadable registry is an error; "not published" would let a caller
    /// overwrite a tag that exists.
    #[test]
    fn an_unreadable_registry_never_reports_a_tag_as_absent() {
        let refused = tag_exists("registry.example", "navigator-web", "26.10.12").unwrap_err();
        assert!(refused.to_string().contains("cannot list tags"));
    }

    /// Each lookup reads the tag list this host's proxy refuses to tunnel to.
    #[test]
    fn a_lookup_that_cannot_reach_the_registry_never_answers() {
        let refused = crate::test_https::refuse_https();
        for error in [
            resolve_latest_tag("registry.example/firm", "navigator-web").unwrap_err(),
            tag_exists("registry.example/firm", "navigator-web", "26.10.12").unwrap_err(),
        ] {
            assert_eq!(error.to_string(), "request registry pull token");
        }
        assert_eq!(refused.lock().unwrap().len(), 2);
    }
}
