//! HTTP helpers for the surface leg of `navigator project setup`.
//!
//! Opening a Project records its identity. The setup command then creates or
//! adopts the documents-bucket prefix, the Drive ingest folder, and the
//! source repository that identity names. Matter-open already runs the same
//! pass best-effort; setup is the operator retry when Drive or the forge is
//! down, or when a legacy row never received one.
//!
//! This is an HTTP client, not a database client: it authenticates like every
//! other `navigator site` command, through `crate::remote::resolve`, and does
//! its work through `GET /app/api/projects` (to resolve the given code to a
//! matter id, the same way `navigator project close` does) and
//! `POST /app/api/project-surfaces/{id}` (the door `model::project_surfaces`
//! sits behind). It never opens a `ApplicationStore` connection of its own — even
//! against a local deployment, the site's own admin-tier check and the
//! server's Drive/forge credentials are what run the reconcile, not this
//! process.

use anyhow::{anyhow, Context, Result};
use uuid::Uuid;

use model::project_surfaces::{ProjectHandles, ProjectSurfaces};

/// One entry from `GET /app/api/projects` — only the two fields this command
/// needs to turn a human-typed code into the id the reconcile door takes.
#[derive(Debug, serde::Deserialize)]
pub struct VisibleProject {
    pub id: Uuid,
    pub code: String,
    #[serde(default)]
    pub firm_id: Option<Uuid>,
    #[serde(default)]
    pub brand: Option<String>,
    /// The live lifecycle status (`pitch`, `open`, `closed`, ...), when the
    /// project list reports one.
    #[serde(default)]
    pub status: Option<String>,
}

/// The first line of a response body, for a one-line error.
fn first_line(body: &str) -> &str {
    body.lines().next().unwrap_or_default().trim()
}

/// Resolve a Project code or UUID to its id through `GET /app/api/projects`, the same
/// door `navigator project close` reads. The reconcile door itself
/// takes an id, not a code, because a Project code is not guaranteed unique
/// across the id space at the route layer the way it is at the store layer.
pub async fn list_visible_projects(base: &str, token: &str) -> Result<Vec<VisibleProject>> {
    let client = crate::remote::authenticated_client_builder(base)?.build()?;
    let body = crate::remote::fetch_project_list(&client, base, token).await?;
    serde_json::from_str(&body).context("parse GET /app/api/projects")
}

pub async fn resolve_project_id(base: &str, token: &str, project_code: &str) -> Result<Uuid> {
    Ok(resolve_visible_project(base, token, project_code).await?.id)
}

pub(super) async fn resolve_visible_project(
    base: &str,
    token: &str,
    project_code: &str,
) -> Result<VisibleProject> {
    let projects = list_visible_projects(base, token).await?;
    // Never interpolate the CLI's own project-code argument into a message:
    // it is read out of the same clap `Commands` enum a `Secrets` variant
    // lives on, which CodeQL's cleartext-logging query treats as tainted —
    // see `stderr_does_not_echo_the_cli_project_argument` below.
    let project_id = Uuid::parse_str(project_code).ok();
    let mut matching = projects
        .into_iter()
        .filter(|project| project.code == project_code || Some(project.id) == project_id);
    let Some(project) = matching.next() else {
        let error = match crate::login::fetch_whoami(base, token).await {
            Ok(identity) => anyhow!(
                "signed in as {}; this matter is not visible to that account",
                identity.label()
            ),
            Err(_) => anyhow!("no visible matter with that code"),
        };
        return Err(error);
    };
    anyhow::ensure!(
        matching.next().is_none(),
        "more than one visible matter has that code"
    );
    Ok(project)
}

#[derive(serde::Deserialize)]
pub(super) struct ProjectTeam {
    pub team: String,
    pub missing_member: bool,
}

pub(super) async fn project_team(
    site: &str,
    token: &str,
    id: Uuid,
    apply: bool,
) -> Result<Option<ProjectTeam>> {
    let request = crate::remote::authenticated_client_builder(site)?
        .timeout(std::time::Duration::from_secs(60))
        .build()?
        .request(
            if apply {
                reqwest::Method::POST
            } else {
                reqwest::Method::GET
            },
            format!("{site}/app/api/project-forgejo-team/{id}"),
        )
        .bearer_auth(token);
    let response = crate::remote::send(request).await?;
    let status = response.status();
    if matches!(
        status,
        reqwest::StatusCode::NO_CONTENT | reqwest::StatusCode::NOT_FOUND
    ) {
        return Ok(None);
    }
    let body = response.text().await?;
    anyhow::ensure!(
        status.is_success(),
        "{}",
        crate::remote::server_error(status, &body)
    );
    Ok(Some(serde_json::from_str(&body)?))
}

/// Create or adopt the Project's three handles through the admin-tier
/// reconcile door, `POST /app/api/project-surfaces/{id}`.
pub async fn post_reconcile(base: &str, token: &str, project_id: Uuid) -> Result<ProjectSurfaces> {
    post_reconcile_classified(base, token, project_id)
        .await
        .map_err(|failure| match failure {
            ReconcileDoorError::Unavailable(reason) => {
                anyhow!("surfaces reconcile failed: 422 Unprocessable Entity: {reason}")
            }
            ReconcileDoorError::Failed(message) => anyhow!("{message}"),
        })
}

/// Why a reconcile-door call returned no [`ProjectSurfaces`]. The
/// classification is by the door's typed `error` field — never by matching
/// message text — so a fleet-wide sweep can report an unconfigured Firm as
/// its own expected outcome instead of a fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReconcileDoorError {
    /// The deployment's Forgejo is missing a coordinate for the Project's
    /// Firm; the message names every missing piece (the Forgejo root URL,
    /// the Firm's projected Forgejo identity).
    Unavailable(String),
    /// Any other fault — the transport, the tier, the store.
    Failed(String),
}

/// [`post_reconcile`] with the door's errors left classified: a `422
/// forgejo_unavailable` becomes [`ReconcileDoorError::Unavailable`] with the
/// door's own sentence, everything else [`ReconcileDoorError::Failed`].
pub async fn post_reconcile_classified(
    base: &str,
    token: &str,
    project_id: Uuid,
) -> Result<ProjectSurfaces, ReconcileDoorError> {
    let url = format!("{base}/app/api/project-surfaces/{project_id}");
    let response = crate::remote::send(reqwest::Client::new().post(&url).bearer_auth(token))
        .await
        .map_err(|error| ReconcileDoorError::Failed(format!("POST {url}: {error:#}")))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if status == reqwest::StatusCode::UNPROCESSABLE_ENTITY {
        if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&body) {
            if parsed["error"] == "forgejo_unavailable" {
                return Err(ReconcileDoorError::Unavailable(
                    parsed["message"].as_str().unwrap_or_default().to_string(),
                ));
            }
        }
    }
    if !status.is_success() {
        return Err(ReconcileDoorError::Failed(format!(
            "surfaces reconcile failed: {status}: {}",
            first_line(&body)
        )));
    }
    serde_json::from_str(&body).map_err(|error| {
        ReconcileDoorError::Failed(format!(
            "parse POST /app/api/project-surfaces/{{id}}: {error}"
        ))
    })
}

/// Read one Project's nonsecret manifest coordinates through the authenticated
/// Project surface door. The CLI never reads provider credentials.
pub async fn get_handles(base: &str, token: &str, project_id: Uuid) -> Result<ProjectHandles> {
    let url = format!("{base}/app/api/project-surfaces/{project_id}");
    let request = reqwest::Client::new().get(&url).bearer_auth(token);
    let response = crate::remote::send_within_rate_limit(request, "GET project-surfaces")
        .await?
        .with_context(|| format!("GET {url}"))?;
    let status = response.status();
    let body = response.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(anyhow!(
            "project coordinates read failed: {status}: {}",
            first_line(&body)
        ));
    }
    serde_json::from_str(&body).context("parse GET /app/api/project-surfaces/{id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::project_surfaces::SurfaceStatus;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn stderr_does_not_echo_the_cli_project_argument() {
        let src = include_str!("surfaces.rs");
        let production = src
            .split("#[cfg(test)]")
            .next()
            .expect("production source precedes the test module");
        assert!(
            !production.contains("{project_code}"),
            "echoing the CLI project argument trips CodeQL cleartext-logging because Command also carries Secrets"
        );
    }

    #[tokio::test]
    async fn resolve_project_id_matches_the_visible_project_by_code() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .and(header("authorization", "Bearer a-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": "11111111-1111-1111-1111-111111111111", "code": "beta"},
                {"id": "22222222-2222-2222-2222-222222222222", "code": "acme"},
            ])))
            .mount(&server)
            .await;

        let id = resolve_project_id(&server.uri(), "a-token", "acme")
            .await
            .expect("acme is in the visible list");

        assert_eq!(id.to_string(), "22222222-2222-2222-2222-222222222222");
        let by_uuid = resolve_project_id(&server.uri(), "a-token", &id.to_string())
            .await
            .expect("the UUID names the same visible Project");
        assert_eq!(by_uuid, id);
    }

    /// The one place a caller might expect the CLI's own argument to be quoted
    /// back — and deliberately isn't, per `stderr_does_not_echo_the_cli_project_argument`.
    #[tokio::test]
    async fn resolve_project_id_fails_closed_on_an_unlisted_code() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;

        let error = resolve_project_id(&server.uri(), "a-token", "acme")
            .await
            .expect_err("an absent code is an error");

        assert!(format!("{error:#}").contains("no visible matter"));
    }

    #[tokio::test]
    async fn a_hidden_project_reports_the_identity_of_the_bearer_used() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .and(header("authorization", "Bearer original-session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/auth/cli/whoami"))
            .and(header("authorization", "Bearer original-session"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "email": "client@example.com", "role": "client", "exp": 4_102_444_800_i64,
            })))
            .expect(1)
            .mount(&server)
            .await;

        let error = resolve_project_id(&server.uri(), "original-session", "hidden-project")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("signed in as client@example.com (client)"),
            "{error}"
        );
        assert!(error.contains("not visible to that account"), "{error}");
        assert!(!error.contains("original-session"), "{error}");
        assert!(!error.contains("hidden-project"), "{error}");
    }

    #[tokio::test]
    async fn post_reconcile_sends_an_explicit_empty_body_and_parses_response() {
        let server = MockServer::start().await;
        let id = Uuid::new_v4();
        Mock::given(method("POST"))
            .and(path(format!("/app/api/project-surfaces/{id}")))
            .and(header("authorization", "Bearer a-token"))
            .and(header("content-length", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "code": "acme",
                "documents_prefix": "projects/acme/documents",
                "drive_folder_id": "folder-1",
                "drive_status": "created",
                "repository_url": "https://forge.example/acme",
                "repository_status": "present",
            })))
            .with_priority(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/project-surfaces/{id}")))
            .respond_with(ResponseTemplate::new(411).set_body_string("Content-Length required"))
            .with_priority(10)
            .mount(&server)
            .await;

        let surfaces = post_reconcile(&server.uri(), "a-token", id)
            .await
            .expect("the door answers");

        assert_eq!(surfaces.code, "acme");
        assert_eq!(surfaces.drive_status, SurfaceStatus::Created);
        assert_eq!(surfaces.repository_status, SurfaceStatus::Present);
    }

    /// The reason the body is quoted rather than discarded: this door is
    /// admin-tier, so the overwhelmingly likely refusal is a caller who is
    /// merely lawyer-tier, and a bare `403 Forbidden` leaves them guessing.
    #[tokio::test]
    async fn post_reconcile_quotes_the_hosts_own_refusal() {
        let server = MockServer::start().await;
        let id = Uuid::new_v4();
        Mock::given(method("POST"))
            .and(path(format!("/app/api/project-surfaces/{id}")))
            .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
                "error": "forbidden",
                "message": "This endpoint requires the admin tier."
            })))
            .mount(&server)
            .await;

        let error = post_reconcile(&server.uri(), "a-token", id)
            .await
            .expect_err("a refusal is an error");
        let rendered = format!("{error:#}");

        assert!(rendered.contains("403"), "{rendered}");
        assert!(rendered.contains("admin tier"), "{rendered}");
    }

    #[tokio::test]
    async fn the_reconcile_door_classifies_an_unconfigured_forgejo_apart_from_faults() {
        let server = MockServer::start().await;
        let id = Uuid::nil();
        let route = format!("/app/api/project-surfaces/{id}");
        let reply = |status: u16, body: &str| {
            Mock::given(method("POST"))
                .and(path(route.clone()))
                .respond_with(ResponseTemplate::new(status).set_body_string(body.to_owned()))
        };
        let scoped = reply(
            422,
            r#"{"error":"forgejo_unavailable","message":"the Firm has no Forgejo identity"}"#,
        )
        .mount_as_scoped(&server)
        .await;
        assert_eq!(
            post_reconcile_classified(&server.uri(), "token", id)
                .await
                .unwrap_err(),
            ReconcileDoorError::Unavailable("the Firm has no Forgejo identity".into())
        );
        let error = post_reconcile(&server.uri(), "token", id)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("422 Unprocessable Entity: the Firm"),
            "{error}"
        );
        drop(scoped);
        for (status, body, expected) in [
            (
                422,
                r#"{"error":"other"}"#,
                "surfaces reconcile failed: 422",
            ),
            (500, "store down\nmore", "surfaces reconcile failed: 500"),
            (200, "not json", "parse POST"),
        ] {
            let scoped = reply(status, body).mount_as_scoped(&server).await;
            let error = post_reconcile(&server.uri(), "token", id)
                .await
                .unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
            drop(scoped);
        }
    }

    #[tokio::test]
    async fn a_project_team_read_is_absent_on_no_content_and_refused_on_error() {
        let server = MockServer::start().await;
        let id = Uuid::nil();
        let route = format!("/app/api/project-forgejo-team/{id}");
        Mock::given(method("GET"))
            .and(path(route.clone()))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(500).set_body_string("team sync failed"))
            .mount(&server)
            .await;
        assert!(project_team(&server.uri(), "token", id, false)
            .await
            .unwrap()
            .is_none());
        assert!(project_team(&server.uri(), "token", id, true)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn an_unreachable_or_unreadable_surface_door_is_named() {
        let id = Uuid::from_u128(1);
        let down = "http://127.0.0.1:1";
        let failed = |error| match error {
            ReconcileDoorError::Failed(reason) | ReconcileDoorError::Unavailable(reason) => reason,
        };
        let reason = failed(
            post_reconcile_classified(down, "synthetic", id)
                .await
                .unwrap_err(),
        );
        assert!(reason.contains("/app/api/project-surfaces/"), "{reason}");
        let error = get_handles(down, "synthetic", id).await.err().unwrap();
        assert!(
            error.to_string().starts_with("GET http://127.0.0.1:1/"),
            "{error}"
        );

        let server = MockServer::start().await;
        Mock::given(path(format!("/app/api/project-surfaces/{id}")))
            .respond_with(ResponseTemplate::new(422).set_body_string("not json"))
            .mount(&server)
            .await;
        let answered = post_reconcile_classified(&server.uri(), "synthetic", id).await;
        let reason = failed(answered.unwrap_err());
        assert!(reason.contains("422"), "{reason}");
        assert!(get_handles(&server.uri(), "synthetic", id).await.is_err());
    }
}
