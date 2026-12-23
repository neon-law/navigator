//! Fast-forward an existing private mirror's main, subject to both observed revisions.
use crate::{forge::GitHubForge, ForgejoForge};
use git2::Oid;
mod transport;
use serde::{Deserialize, Serialize};
use transport::{synchronize, Access};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncResult {
    Advanced,
    Diverged,
    ChangedDuringSync,
    Unavailable,
}

/// Both provider clients must independently attest their private repository, and
/// the Project's recorded source must identify one of those exact repositories.
pub async fn fast_forward(
    github: &GitHubForge,
    forgejo: &ForgejoForge,
    code: &str,
    github_url: &str,
    github_head: &str,
    forgejo_head: &str,
    github_primary: bool,
) -> SyncResult {
    let (Ok(gh), Ok(fj)) = (Oid::from_str(github_head), Oid::from_str(forgejo_head)) else {
        return SyncResult::Unavailable;
    };
    let Ok(Some(current)) = github.private_main_sha(code, github_url).await else {
        return SyncResult::Unavailable;
    };
    if current != github_head {
        return SyncResult::ChangedDuringSync;
    }
    let Ok(Some(verified)) = forgejo.lookup(code, true).await else {
        return SyncResult::Unavailable;
    };
    let Ok((url, password)) = forgejo.git_access(code).await else {
        return SyncResult::Unavailable;
    };
    if url.strip_suffix(".git") != Some(verified.url.trim_end_matches('/'))
        || !url.starts_with("https://")
    {
        return SyncResult::Unavailable;
    }
    let Ok(password_gh) = github.authorization_token().await else {
        return SyncResult::Unavailable;
    };
    let github = Access {
        url: github.canonical_git_url(code),
        user: "x-access-token".into(),
        password: password_gh,
    };
    // Forgejo authenticates the token in the HTTPS password field. Its owner
    // is resolved by Forgejo, including for repository-specific tokens.
    let forgejo = Access {
        url,
        user: "x-access-token".into(),
        password,
    };
    tokio::task::spawn_blocking(move || {
        if github_primary {
            synchronize(&github, &forgejo, gh, fj)
        } else {
            synchronize(&forgejo, &github, fj, gh)
        }
    })
    .await
    .ok()
    .and_then(Result::ok)
    .unwrap_or(SyncResult::Unavailable)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod fast_forward_tests {
    use super::SyncResult;
    use crate::forge::{GitHubForge, GITHUB_API_BASE_ENV, NAVIGATOR_GITHUB_TOKEN_ENV};
    use crate::forgejo_forge::ForgejoForge;
    use crate::workspace::{NAVIGATOR_GCP_PROJECT_ID, NAVIGATOR_GITHUB_ORG};
    use std::collections::HashMap;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn oid() -> String {
        "a".repeat(40)
    }

    fn github(server: &MockServer) -> GitHubForge {
        GitHubForge::from_lookup(lookup(&[
            (NAVIGATOR_GCP_PROJECT_ID, "example-project"),
            (NAVIGATOR_GITHUB_ORG, "an-organization"),
            (NAVIGATOR_GITHUB_TOKEN_ENV, "test-token"),
            (GITHUB_API_BASE_ENV, server.uri().as_str()),
        ]))
        .expect("configured GitHub forge")
    }

    fn forgejo(server: &MockServer) -> ForgejoForge {
        ForgejoForge::new(server.uri().as_str(), "firm-a", "synthetic-token")
            .expect("loopback Forgejo client")
    }

    async fn mount_github_main(server: &MockServer, sha: &str) {
        Mock::given(method("GET"))
            .and(path("/repos/an-organization/acme"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "html_url": "https://github.com/an-organization/acme",
                "name": "acme",
                "private": true,
                "archived": false
            })))
            .mount(server)
            .await;
        Mock::given(method("GET"))
            .and(path("/repos/an-organization/acme/git/ref/heads/main"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"object": {"sha": sha}})),
            )
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn a_malformed_revision_never_reaches_either_forge() {
        let server = MockServer::start().await;
        let result = super::fast_forward(
            &github(&server),
            &forgejo(&server),
            "acme",
            "https://github.com/an-organization/acme",
            "not-a-revision",
            "also-not",
            true,
        )
        .await;
        assert_eq!(result, SyncResult::Unavailable);
        assert!(server
            .received_requests()
            .await
            .expect("requests")
            .is_empty());
    }

    #[tokio::test]
    async fn a_missing_or_foreign_github_main_is_unavailable() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/an-organization/acme"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let head = oid();
        let missing = super::fast_forward(
            &github(&server),
            &forgejo(&server),
            "acme",
            "https://github.com/an-organization/acme",
            &head,
            &head,
            true,
        )
        .await;
        assert_eq!(missing, SyncResult::Unavailable);

        let foreign = super::fast_forward(
            &github(&server),
            &forgejo(&server),
            "acme",
            "https://example.test/an-organization/acme",
            &head,
            &head,
            false,
        )
        .await;
        assert_eq!(foreign, SyncResult::Unavailable);
    }

    #[tokio::test]
    async fn a_moved_github_main_stops_before_the_mirror() {
        let server = MockServer::start().await;
        mount_github_main(&server, &"b".repeat(40)).await;
        let result = super::fast_forward(
            &github(&server),
            &forgejo(&server),
            "acme",
            "https://github.com/an-organization/acme",
            &oid(),
            &oid(),
            true,
        )
        .await;
        assert_eq!(result, SyncResult::ChangedDuringSync);
    }

    #[tokio::test]
    async fn a_missing_mirror_is_unavailable() {
        let server = MockServer::start().await;
        let head = oid();
        mount_github_main(&server, &head).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/acme"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let missing = super::fast_forward(
            &github(&server),
            &forgejo(&server),
            "acme",
            "git@github.com:an-organization/acme",
            &head,
            &head,
            false,
        )
        .await;
        assert_eq!(missing, SyncResult::Unavailable);
    }

    #[tokio::test]
    async fn a_plaintext_mirror_url_is_unavailable() {
        let server = MockServer::start().await;
        let head = oid();
        mount_github_main(&server, &head).await;
        let root = server.uri();
        let owner = "firm-a";
        let code = "acme";
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/repos/{owner}/{code}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "html_url": format!("{root}/{owner}/{code}"),
                "name": code,
                "private": true,
                "archived": false,
                "owner": {"login": owner}
            })))
            .mount(&server)
            .await;
        let plain = super::fast_forward(
            &github(&server),
            &forgejo(&server),
            code,
            "ssh://git@ssh.github.com:443/an-organization/acme",
            &head,
            &head,
            true,
        )
        .await;
        assert_eq!(plain, SyncResult::Unavailable);
    }

    /// The primary is always read first, and an unreachable primary leaves the mirror untouched.
    #[tokio::test]
    async fn an_unreachable_primary_is_read_first_and_leaves_the_mirror_untouched() {
        let refused = crate::test_http::refuse_https();
        let server = MockServer::start().await;
        let head = oid();
        mount_github_main(&server, &head).await;
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/acme"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "html_url": "https://forge.example.test/firm-a/acme",
                "name": "acme",
                "private": true,
                "archived": false,
                "owner": {"login": "firm-a"}
            })))
            .mount(&server)
            .await;
        let forgejo = ForgejoForge::new("https://forge.example.test", "firm-a", "synthetic-token")
            .expect("configured Forgejo client")
            .reading_api_from(&server.uri());
        for (github_primary, host) in [(true, "github.com:443"), (false, "forge.example.test:443")]
        {
            refused.lock().unwrap().clear();
            let result = super::fast_forward(
                &github(&server),
                &forgejo,
                "acme",
                "https://github.com/an-organization/acme",
                &head,
                &head,
                github_primary,
            )
            .await;
            assert_eq!(result, SyncResult::Unavailable);
            assert_eq!(*refused.lock().unwrap(), [host]);
        }
    }
}
