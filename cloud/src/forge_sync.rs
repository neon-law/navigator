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
    use crate::test_http::lookup;
    use crate::workspace::{NAVIGATOR_GCP_PROJECT_ID, NAVIGATOR_GITHUB_ORG};
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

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

    /// Each credential is read again before Git runs, and one that lapsed in between stops the copy.
    #[tokio::test]
    async fn a_credential_that_lapses_between_the_reads_stops_before_the_mirror() {
        let refused = crate::test_http::refuse_https();
        let server = MockServer::start().await;
        let head = oid();
        mount_github_main(&server, &head).await;
        let forgejo_answer = || {
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "html_url": "https://forge.example.test/firm-a/acme",
                "name": "acme",
                "private": true,
                "archived": false,
                "owner": {"login": "firm-a"}
            }))
        };
        let sync = |github: GitHubForge, forgejo: ForgejoForge| {
            let head = head.clone();
            async move {
                let url = "https://github.com/an-organization/acme";
                super::fast_forward(&github, &forgejo, "acme", url, &head, &head, true).await
            }
        };

        // Forgejo's rotating identity disappears while it answers the lookup.
        let mount = tempfile::tempdir().unwrap();
        let root = "https://forge.example.test";
        project_identity(mount.path(), root);
        let token = mount.path().join("token");
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/acme"))
            .respond_with(move |_: &wiremock::Request| {
                std::fs::remove_file(&token).unwrap();
                forgejo_answer()
            })
            .up_to_n_times(1)
            .mount(&server)
            .await;
        let rotating = ForgejoForge::projected(root, "firm-a", mount.path().to_path_buf())
            .await
            .unwrap()
            .reading_api_from(&server.uri());
        let lapsed = sync(github(&server), rotating).await;
        assert_eq!(lapsed, SyncResult::Unavailable);

        // GitHub grants two short-lived installation tokens, one per read of main, and no third.
        Mock::given(method("GET"))
            .and(path("/api/v1/repos/firm-a/acme"))
            .respond_with(move |_: &wiremock::Request| forgejo_answer())
            .mount(&server)
            .await;
        let expiring = serde_json::json!({
            "token": "installation-token", "expires_at": chrono::Utc::now().to_rfc3339()
        });
        Mock::given(method("POST"))
            .and(path("/app/installations/67890/access_tokens"))
            .respond_with(ResponseTemplate::new(201).set_body_json(expiring))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        let (_files, key, _) = crate::forge::tests::generate_github_app_keypair();
        let key = String::from_utf8(key).unwrap();
        let app = GitHubForge::from_lookup(lookup(&[
            (NAVIGATOR_GCP_PROJECT_ID, "example-project"),
            (NAVIGATOR_GITHUB_ORG, "an-organization"),
            (crate::forge::NAVIGATOR_GITHUB_APP_ID_ENV, "12345"),
            (crate::forge::NAVIGATOR_GITHUB_INSTALLATION_ID_ENV, "67890"),
            (
                crate::forge::NAVIGATOR_GITHUB_APP_PRIVATE_KEY_ENV,
                key.as_str(),
            ),
            (GITHUB_API_BASE_ENV, server.uri().as_str()),
        ]))
        .unwrap();
        let fixed = ForgejoForge::new(root, "firm-a", "synthetic-token")
            .unwrap()
            .reading_api_from(&server.uri());
        assert_eq!(sync(app, fixed).await, SyncResult::Unavailable);
        let minted = server.received_requests().await.unwrap();
        let minted = minted
            .iter()
            .filter(|r| r.method.as_str() == "POST")
            .count();
        assert_eq!(minted, 3);
        assert!(refused.lock().unwrap().is_empty());
    }

    /// Write a workload identity for `origin` into `directory`, as the operator projects one.
    fn project_identity(directory: &std::path::Path, origin: &str) {
        use base64::Engine as _;
        let issuer = "https://issuer.example.test";
        let binding = serde_json::json!({
            "origin": origin, "issuer": issuer, "subject": "test-sync", "audience": "test-forge"
        });
        std::fs::write(directory.join("binding.json"), binding.to_string()).unwrap();
        let now = chrono::Utc::now().timestamp();
        let claims = serde_json::json!({
            "iat": now, "exp": now + 590, "iss": issuer, "sub": "test-sync", "aud": ["test-forge"]
        });
        let claims = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        std::fs::write(directory.join("token"), format!("fixture.{claims}.fixture")).unwrap();
    }
}
