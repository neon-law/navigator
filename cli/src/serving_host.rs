//! Which deployment host serves a Project's workspace and API.
//!
//! A deployment serves its workspace (`/app`), API, and CLI sign-in on one
//! host, its `CANONICAL_HOST`; every Brand's `www` host on the same deployment
//! serves only client pages. A Project's `project.host` may name either. The
//! deployment itself says which host serves it: `GET /version` on any of its
//! hosts reports `canonical_host` and `staging`. This module asks, confirms the
//! canonical host reports itself and the same environment, and records the
//! answer in the credentials file, where [`credentials::base_url`] applies it.
//! Nothing here names a host: a production Brand host can only resolve to the
//! host its own deployment names, and never across environments.

use std::{collections::BTreeMap, future::Future, time::Duration};

use anyhow::{ensure, Context, Result};
use serde_json::Value;

use crate::credentials::{self, ServedBy};

/// How long a recorded answer stands before the deployment is asked again.
const FRESH_FOR_SECS: i64 = 24 * 60 * 60;

/// Each `/version` read waits this long; an unreachable host keeps its own base.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

tokio::task_local! {
    static PREVIEW_BASES: BTreeMap<String, String>;
}

/// Resolve the deployments for a preview without refreshing the on-disk cache.
pub(crate) async fn read_only<T>(
    hosts: impl IntoIterator<Item = String>,
    preview: impl Future<Output = T>,
) -> T {
    let mut bases = BTreeMap::new();
    for host in hosts {
        let origin = credentials::origin(&host);
        if cfg!(test) && !origin.starts_with("http://") || bases.contains_key(&origin) {
            continue;
        }
        let base = serving_base(&origin)
            .await
            .ok()
            .flatten()
            .unwrap_or_else(|| origin.clone());
        bases.insert(origin, base);
    }
    PREVIEW_BASES.scope(bases, preview).await
}

pub(crate) fn preview_base(origin: &str) -> Option<String> {
    PREVIEW_BASES
        .try_with(|bases| {
            bases
                .get(origin)
                .cloned()
                .unwrap_or_else(|| origin.to_owned())
        })
        .ok()
}

/// Learn which host serves `host` before a request to it goes out, once per
/// process. Only a host with no session under its own name, while sessions
/// are stored, can resolve to one, so any other caller asks the deployment
/// nothing. Callers may be synchronous code inside a runtime, so the read runs
/// on its own thread and runtime.
pub(crate) fn learn_before_request(host: &str, creds: &credentials::Credentials) {
    let origin = credentials::origin(host);
    if !creds.hosts.is_empty()
        && creds.get(&origin).is_none()
        && PREVIEW_BASES.try_with(|_| ()).is_err()
    {
        learn_once(&origin);
    }
}

fn learn_once(origin: &str) {
    static ASKED: std::sync::Mutex<std::collections::BTreeSet<String>> =
        std::sync::Mutex::new(std::collections::BTreeSet::new());
    if !ASKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(origin.to_owned())
    {
        return;
    }
    std::thread::scope(|scope| {
        scope.spawn(|| {
            if let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                runtime.block_on(learn([origin]));
            }
        });
    });
}

/// Record the serving host of each host not read within a day. Best effort:
/// a host that cannot be read, or that names no canonical host, keeps its own
/// base, and the command that follows reports any failure itself.
pub async fn learn<I, S>(hosts: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let origins: Vec<_> = hosts
        .into_iter()
        .map(|host| credentials::origin(host.as_ref()))
        .collect();
    learn_origins(origins).await;
}

async fn learn_origins(origins: Vec<String>) {
    let Some(path) = credentials::served_by_path() else {
        return;
    };
    let Ok(mut creds) = credentials::load(&path) else {
        return;
    };
    let now = chrono::Utc::now().timestamp();
    let mut changed = false;
    for origin in origins {
        // A unit test asks only its own loopback doubles.
        if cfg!(test) && !origin.starts_with("http://") {
            continue;
        }
        if creds
            .served_by
            .get(&origin)
            .is_some_and(|served| now - served.checked_at < FRESH_FOR_SECS)
        {
            continue;
        }
        match serving_base(&origin).await {
            Ok(Some(base)) => {
                creds.served_by.insert(
                    origin,
                    ServedBy {
                        base,
                        checked_at: now,
                    },
                );
                changed = true;
            }
            Ok(None) => {}
            Err(error) => eprintln!("navigator: {origin} keeps its own host: {error:#}"),
        }
    }
    if changed {
        let _ = credentials::save(&path, &creds);
    }
}

/// The canonical base of the deployment serving `origin`, as it reports it.
/// `None` when the deployment names no canonical host or cannot be read.
///
/// # Errors
/// The canonical host does not report itself as canonical, or reports a
/// different environment (staging against production) than `origin`.
pub async fn serving_base(origin: &str) -> Result<Option<String>> {
    let Ok(asked) = version(origin).await else {
        return Ok(None);
    };
    let Some(canonical) = asked["canonical_host"].as_str() else {
        return Ok(None);
    };
    let scheme = url::Url::parse(origin)
        .context("parse the host")?
        .scheme()
        .to_owned();
    let base = credentials::origin(&format!("{scheme}://{canonical}"));
    if base == origin {
        return Ok(Some(base));
    }
    let named = version(&base)
        .await
        .with_context(|| format!("read {base}/version"))?;
    ensure!(
        named["canonical_host"].as_str() == Some(canonical),
        "{base} does not report itself as its deployment's canonical host"
    );
    ensure!(
        asked["staging"].is_boolean() && asked["staging"] == named["staging"],
        "{base} is in a different environment"
    );
    Ok(Some(base))
}

/// The canonical host of the deployment serving `origin`, for an error that
/// names where to go instead.
pub async fn canonical_host(origin: &str) -> Option<String> {
    let asked = version(origin).await.ok()?;
    asked["canonical_host"].as_str().map(str::to_owned)
}

async fn version(base: &str) -> Result<Value> {
    Ok(crate::remote::authenticated_client_builder(base)?
        .timeout(READ_TIMEOUT)
        .build()?
        .get(format!("{base}/version"))
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn deployment(canonical: Option<&str>, staging: bool) -> MockServer {
        let server = MockServer::start().await;
        reports(&server, canonical, staging).await;
        server
    }

    async fn reports(server: &MockServer, canonical: Option<&str>, staging: bool) {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/version"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"canonical_host": canonical, "staging": staging})),
            )
            .mount(server)
            .await;
    }

    fn authority(server: &MockServer) -> String {
        server.uri().trim_start_matches("http://").to_owned()
    }

    #[tokio::test]
    async fn preview_resolves_the_serving_host_without_changing_credentials() -> Result<()> {
        let firm = MockServer::start().await;
        reports(&firm, Some(&authority(&firm)), false).await;
        let brand = deployment(Some(&authority(&firm)), false).await;
        let _login = crate::projects::test_login::signed_in(&firm.uri()).await;
        let path = credentials::default_credentials_path();
        let before = std::fs::read(&path)?;
        read_only([brand.uri()], async {
            let (base, _) = crate::remote::resolve(Some(&brand.uri()))?;
            assert_eq!(base, firm.uri());
            assert_eq!(std::fs::read(&path)?, before);
            Ok::<(), anyhow::Error>(())
        })
        .await?;
        assert_eq!(credentials::base_url(&brand.uri()), brand.uri());
        assert_eq!(std::fs::read(path)?, before);
        Ok(())
    }

    /// A Brand host resolves to the canonical host its deployment names, and
    /// the canonical host to itself; the answer is recorded and applied.
    #[tokio::test]
    async fn a_brand_host_learns_its_deployments_canonical_host() {
        let firm = MockServer::start().await;
        reports(&firm, Some(&authority(&firm)), false).await;
        let brand = deployment(Some(&authority(&firm)), false).await;
        assert_eq!(serving_base(&brand.uri()).await.unwrap(), Some(firm.uri()));
        assert_eq!(serving_base(&firm.uri()).await.unwrap(), Some(firm.uri()));

        let _login = crate::projects::test_login::signed_in(&firm.uri()).await;
        learn([brand.uri()]).await;
        assert_eq!(credentials::base_url(&brand.uri()), firm.uri());
        assert_eq!(credentials::origin(&brand.uri()), brand.uri());
    }

    /// A host whose deployment names no canonical host, or cannot be read,
    /// keeps its own base.
    #[tokio::test]
    async fn an_unnamed_or_unreachable_deployment_keeps_the_host() {
        let quiet = deployment(None, false).await;
        assert_eq!(serving_base(&quiet.uri()).await.unwrap(), None);
        let missing = MockServer::start().await;
        assert_eq!(serving_base(&missing.uri()).await.unwrap(), None);
        let _login = crate::projects::test_login::signed_in(&quiet.uri()).await;
        learn([quiet.uri(), missing.uri()]).await;
        assert_eq!(credentials::base_url(&quiet.uri()), quiet.uri());
        assert_eq!(credentials::base_url(&missing.uri()), missing.uri());
    }

    /// Staging and production never resolve to each other: a staging Brand
    /// host whose deployment names a production host (or the reverse) keeps
    /// its own base, as does one whose named host does not claim itself.
    #[tokio::test]
    async fn a_host_never_resolves_across_environments() {
        for (brand_staging, firm_staging) in [(true, false), (false, true)] {
            let firm = MockServer::start().await;
            reports(&firm, Some(&authority(&firm)), firm_staging).await;
            let brand = deployment(Some(&authority(&firm)), brand_staging).await;
            let error = serving_base(&brand.uri()).await.unwrap_err();
            assert!(
                error.to_string().contains("different environment"),
                "{error:#}"
            );

            let _login = crate::projects::test_login::signed_in(&firm.uri()).await;
            learn([brand.uri()]).await;
            assert_eq!(credentials::base_url(&brand.uri()), brand.uri());
        }
        let firm = deployment(Some("elsewhere.example.test"), false).await;
        let brand = deployment(Some(&authority(&firm)), false).await;
        let error = serving_base(&brand.uri()).await.unwrap_err();
        assert!(error.to_string().contains("canonical host"), "{error:#}");
    }

    /// A credentials file nothing can parse is left alone and asks nothing.
    #[tokio::test]
    async fn an_unreadable_credentials_file_asks_no_host() {
        let brand = deployment(None, false).await;
        let login = crate::projects::test_login::signed_in(&brand.uri()).await;
        let path = credentials::served_by_path().unwrap();
        std::fs::write(&path, "not json").unwrap();
        learn([brand.uri()]).await;
        assert!(brand.received_requests().await.unwrap().is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), b"not json");
        drop(login);
    }

    /// A recorded answer stands for a day without asking again.
    #[tokio::test]
    async fn a_fresh_answer_is_not_asked_again() {
        let firm = MockServer::start().await;
        reports(&firm, Some(&authority(&firm)), false).await;
        let brand = deployment(Some(&authority(&firm)), false).await;
        let _login = crate::projects::test_login::signed_in(&firm.uri()).await;
        learn([brand.uri()]).await;
        brand.reset().await;
        learn([brand.uri()]).await;
        assert!(brand.received_requests().await.unwrap().is_empty());
        assert_eq!(credentials::base_url(&brand.uri()), firm.uri());
    }

    /// The canonical host an error names comes from the deployment.
    #[tokio::test]
    async fn the_canonical_host_comes_from_the_deployment() {
        let brand = deployment(Some("www.firm.example.test"), false).await;
        assert_eq!(
            canonical_host(&brand.uri()).await.as_deref(),
            Some("www.firm.example.test")
        );
        let missing = MockServer::start().await;
        assert_eq!(canonical_host(&missing.uri()).await, None);
    }

    #[tokio::test]
    async fn an_unreadable_store_and_a_lost_canonical_host_change_nothing() {
        let brand = deployment(Some("127.0.0.1:1"), false).await;
        let error = serving_base(&brand.uri()).await.unwrap_err();
        assert!(error
            .to_string()
            .starts_with("read http://127.0.0.1:1/version"));
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("navigator.json");
        std::fs::write(&store, "not json").unwrap();
        let _store =
            crate::test_paths::Override::new(&crate::test_paths::CREDENTIALS, store.clone());
        learn([brand.uri()]).await;
        assert_eq!(std::fs::read_to_string(&store).unwrap(), "not json");
    }
}
