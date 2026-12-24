//! Publish an exact release to this deployment's Forgejo under an Owner session.

use std::{borrow::Cow, path::PathBuf};

use axum::{
    extract::rejection::JsonRejection,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use cloud::forgejo_organization::{projected_credential, FORGEJO_IDENTITY_DIR};
use project_scaffold::forgejo_release::{
    release_version, validate_origin, Mirrored, Registry, ReleaseCredential,
};
use serde::Deserialize;
use serde_json::json;

use crate::api::AuthedSession;

const PUBLISHER_DUTY: &str = "release-publisher";
const PROVISIONING: &str = "Configure the release-publisher audience in NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES for navigator-web, grant it package write access in the public navigator organization, and roll the web deployment to mount its binding and token.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MirrorRequest {
    forge: String,
    version: String,
}

struct Publisher {
    directory: PathBuf,
    origin: String,
}

#[derive(Debug)]
struct PublisherUnavailable;

impl std::fmt::Display for PublisherUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the release-publisher token or binding is missing or invalid")
    }
}

impl std::error::Error for PublisherUnavailable {}

impl ReleaseCredential for Publisher {
    async fn read(&self) -> anyhow::Result<Cow<'_, str>> {
        projected_credential(&self.directory, &self.origin)
            .await
            .map(Cow::Owned)
            .map_err(|_| PublisherUnavailable.into())
    }
}

fn matches_origin(configured: &str, supplied: &str) -> bool {
    validate_origin(configured)
        .is_ok_and(|trusted| validate_origin(supplied).is_ok_and(|requested| trusted == requested))
}

fn refused(status: StatusCode, error: &'static str, reason: impl AsRef<str>) -> Response {
    (
        status,
        Json(json!({ "error": error, "reason": reason.as_ref() })),
    )
        .into_response()
}

pub(crate) async fn mirror(
    AuthedSession(session): AuthedSession,
    body: Result<Json<MirrorRequest>, JsonRejection>,
) -> Response {
    if !session.role.is_owner() || session.scope.is_some() {
        return refused(
            StatusCode::FORBIDDEN,
            "owner_required",
            "An unscoped Navigator Owner session is required.",
        );
    }
    let Json(body) = match body {
        Ok(body) => body,
        Err(error) => return error.into_response(),
    };
    if let Err(error) = release_version(&body.version) {
        return refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_release",
            error.to_string(),
        );
    }
    let Some(origin) = crate::forgejo_push_pipeline::forgejo_root_url_from_env() else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "forgejo_unconfigured",
            "Set NAVIGATOR_FORGEJO_ROOT_URL to this deployment's Forgejo origin.",
        );
    };
    if !matches_origin(&origin, &body.forge) {
        return refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "forgejo_origin_mismatch",
            "The requested Forgejo must match this Navigator site's configured Forgejo origin.",
        );
    }
    let directory = std::env::var_os(FORGEJO_IDENTITY_DIR)
        .map(PathBuf::from)
        .unwrap_or_default()
        .join(PUBLISHER_DUTY);
    let publisher = Publisher {
        directory,
        origin: origin.clone(),
    };
    publish(Registry::with_publisher(&origin, publisher), &body.version).await
}

/// Mirror `version` into the deployment's registry and say what happened.
async fn publish(registry: anyhow::Result<Registry<Publisher>>, version: &str) -> Response {
    let Ok(registry) = registry else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "forgejo_publisher_unavailable",
            "The release registry client could not be initialized.",
        );
    };
    match registry.ensure(version).await {
        Ok(outcome) => Json(json!({"uploaded": outcome == Mirrored::Uploaded})).into_response(),
        Err(error) if error.is::<PublisherUnavailable>() => refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "forgejo_publisher_unconfigured",
            format!("The release-publisher projection is missing or invalid under NAVIGATOR_FORGEJO_IDENTITY_DIR. {PROVISIONING}"),
        ),
        Err(error) => refused(
            StatusCode::BAD_GATEWAY,
            "forgejo_publication_failed",
            if error.is::<reqwest::Error>() {
                "The release source or Forgejo registry request failed. Retry publication.".to_owned()
            } else {
                error.to_string()
            },
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::Request, routing::post, Extension, Router};
    use project_scaffold::forgejo_release::MIRROR_PATH;
    use store::persons::Role;
    use tower::ServiceExt as _;

    #[tokio::test]
    async fn a_registry_client_that_cannot_start_publishes_nothing() {
        let answer = publish(Err(anyhow::anyhow!("synthetic")), "26.12.20").await;
        assert_eq!(answer.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(answer.into_body(), 1024)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("forgejo_publisher_unavailable"));
    }

    #[test]
    fn an_unavailable_publisher_names_the_missing_token_or_binding() {
        assert!(PublisherUnavailable
            .to_string()
            .contains("token or binding"));
    }

    #[tokio::test]
    async fn release_publication_demands_an_unscoped_owner_before_processing_the_request() {
        for (role, expected) in [
            (Role::Owner, StatusCode::UNPROCESSABLE_ENTITY),
            (Role::Admin, StatusCode::FORBIDDEN),
            (Role::Lawyer, StatusCode::FORBIDDEN),
        ] {
            let session = crate::session::SessionData::fresh("synthetic-session", role);
            let result = Router::new()
                .route(MIRROR_PATH, post(mirror))
                .layer(Extension(session))
                .oneshot(
                    Request::post(MIRROR_PATH)
                        .header("content-type", "application/json")
                        .body(Body::from(
                            r#"{"forge":"https://forge.example.test","version":"latest"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(result.status(), expected);
            if expected == StatusCode::FORBIDDEN {
                let body = axum::body::to_bytes(result.into_body(), 1024)
                    .await
                    .unwrap();
                assert!(String::from_utf8_lossy(&body).contains("Owner"));
            }
        }
    }

    #[test]
    fn release_publication_uses_only_the_deployment_origin() {
        let configured = "https://forge.example.test";
        assert!(matches_origin(configured, "https://forge.example.test/"));
        assert!(!matches_origin(configured, "https://other.example.test"));
        assert!(!matches_origin(
            configured,
            "https://forge.example.test/api"
        ));
    }

    async fn publish_as_owner(body: String) -> (StatusCode, String) {
        let session = crate::session::SessionData::fresh("synthetic-session", Role::Owner);
        let response = Router::new()
            .route(MIRROR_PATH, post(mirror))
            .layer(Extension(session))
            .oneshot(
                Request::post(MIRROR_PATH)
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn an_owner_publication_follows_the_configured_forgejo_and_its_registry() {
        use wiremock::{matchers::any, Mock, MockServer, ResponseTemplate};
        let env = cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
        std::env::remove_var(env);
        std::env::remove_var(FORGEJO_IDENTITY_DIR);
        let server = MockServer::start().await;
        let request = |forge: &str| format!(r#"{{"forge":"{forge}","version":"26.12.20"}}"#);

        let (status, body) = publish_as_owner(request(&server.uri())).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(body.contains("forgejo_unconfigured"), "{body}");
        let (status, _) = publish_as_owner("{\"forge\":".into()).await;
        assert!(status.is_client_error());

        std::env::set_var(env, format!("{}/", server.uri()));
        let (status, body) = publish_as_owner(request("https://other.example.test")).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        assert!(body.contains("forgejo_origin_mismatch"), "{body}");

        // The registry lacks the release and no publisher projection is mounted.
        let (status, body) = publish_as_owner(request(&server.uri())).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert!(body.contains("forgejo_publisher_unconfigured"), "{body}");

        let failing = Mock::given(any())
            .respond_with(ResponseTemplate::new(500))
            .mount_as_scoped(&server)
            .await;
        let (status, body) = publish_as_owner(request(&server.uri())).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
        assert!(body.contains("forgejo_publication_failed"), "{body}");
        drop(failing);

        // Nothing listens at the configured origin.
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", closed.local_addr().unwrap());
        drop(closed);
        std::env::set_var(env, &origin);
        let (status, body) = publish_as_owner(request(&origin)).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
        assert!(body.contains("Retry publication"), "{body}");
        std::env::set_var(env, server.uri());

        Mock::given(any())
            .respond_with(ResponseTemplate::new(200))
            .mount(&server)
            .await;
        let (status, body) = publish_as_owner(request(&server.uri())).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert!(body.contains(r#""uploaded":false"#), "{body}");
        std::env::remove_var(env);
    }
}
