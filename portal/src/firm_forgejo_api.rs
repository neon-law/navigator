//! `POST /app/api/firms/{id}/forgejo-organization` — create or reconcile an
//! existing Firm's organization on the installation's Forgejo.
//!
//! The installation lets only a site administrator create organizations. This
//! door lets a Firm's Admin (or Owner) ask Navigator to do it with its own
//! provisioning identity, so no person holds site administration. The forge
//! work and the record are [`store::firms::forgejo_organization::provision`];
//! this module only authorizes, opens PostgreSQL, and maps the outcome.
//!
//! `GET /app/api/firm-libraries` lists a signed-in Person's Firm Library locations
//! and the rules repository bindings their Firm memberships let them read.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use cloud::forgejo_organization::OrganizationError;
use store::firm_capability::FirmCapability;
use store::firms::forgejo_organization::{self as organization, ProvisionError};
use uuid::Uuid;

use crate::api::{AdminSession, ApiError, ApiState, AuthedSession};

fn refused(status: StatusCode, error: &'static str, message: Option<&str>) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": error, "message": message })),
    )
        .into_response()
}

fn provision_error(error: &ProvisionError, firm_id: Uuid) -> Response {
    let (status, code) = match error {
        ProvisionError::NotFound => (StatusCode::NOT_FOUND, "not_found"),
        ProvisionError::Unavailable(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "forgejo_provisioning_unconfigured",
        ),
        ProvisionError::Organization(OrganizationError::NotPermitted) => {
            (StatusCode::BAD_GATEWAY, "forgejo_provisioner_not_permitted")
        }
        ProvisionError::Organization(OrganizationError::NameUnavailable { .. })
        | ProvisionError::RecordedElsewhere => {
            (StatusCode::CONFLICT, "forgejo_organization_unavailable")
        }
        ProvisionError::Organization(OrganizationError::ProjectTeam { .. }) => {
            (StatusCode::CONFLICT, "forgejo_project_team_invalid")
        }
        ProvisionError::Organization(_) => (StatusCode::BAD_GATEWAY, "forgejo_unavailable"),
        ProvisionError::Db(_) | ProvisionError::Postgres(_) => {
            (StatusCode::INTERNAL_SERVER_ERROR, "store_error")
        }
    };
    tracing::warn!(
        event = "firm_forgejo_organization_refused",
        outcome = code,
        firm_id = %firm_id,
        %error
    );
    // Store faults stay in the log; every other message names a setting, a
    // forge status, or the organization, never a credential.
    let message = (status != StatusCode::INTERNAL_SERVER_ERROR).then(|| error.to_string());
    refused(status, code, message.as_deref())
}

#[derive(serde::Deserialize)]
pub(crate) struct ProvisionOptions {
    #[serde(default)]
    library: bool,
    /// The organization's selected-repository read team to record as the
    /// Firm's Project team.
    #[serde(default)]
    project_team: Option<i64>,
}

/// Create or reconcile the Firm's Forgejo organization and record it.
pub(crate) async fn provision(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
    Query(options): Query<ProvisionOptions>,
) -> Result<Response, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    let allowed = FirmCapability::ManageMembership
        .resolve(
            &state.application_store,
            session.role,
            session.person_id,
            firm_id,
        )
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    if !allowed.is_allowed() {
        return Err(ApiError::NotFound);
    }
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return Ok(refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "forgejo_organization_requires_postgresql",
            None,
        ));
    };
    let kms = crate::integrations::runtime_kms_from_env().await;
    let lookup = |key: &str| std::env::var(key).ok();
    Ok(
        match organization::provision(
            &state.application_store,
            &pg,
            firm_id,
            options.library,
            options.project_team,
            kms.as_ref(),
            lookup,
        )
        .await
        {
            Ok((reconciled, recorded, library_main)) => {
                tracing::info!(
                    event = "firm_forgejo_organization_reconciled",
                    firm_id = %firm_id,
                    created = reconciled.created,
                    owner_added = reconciled.owner_added
                );
                let mut report = serde_json::json!({
                    "firm_id": recorded.firm_id,
                    "organization": recorded.organization,
                    "forgejo_id": recorded.forgejo_id,
                    "owner_login": recorded.owner_login,
                    "project_team_id": recorded.project_team_id,
                    "created": reconciled.created,
                    "made_private": reconciled.made_private,
                    "owner_added": reconciled.owner_added,
                    "provisioned_at": recorded.provisioned_at,
                    "reconciled_at": recorded.reconciled_at,
                });
                if let Some(main) = library_main {
                    report["library_main"] = main.into();
                }
                Json(report).into_response()
            }
            Err(error) => provision_error(&error, firm_id),
        },
    )
}

/// `GET /app/api/firm-libraries` — every Firm the caller belongs to, with
/// the clone URL of its Firm Library on this deployment's Forgejo
/// ([`store::firm_library::locations_for_person`]).
pub(crate) async fn libraries(AuthedSession(session): AuthedSession) -> Result<Response, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    let person_id = session.person_id.ok_or(ApiError::NotFound)?;
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return Ok(refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "firm_libraries_require_postgresql",
            None,
        ));
    };
    let root = crate::forgejo_push_pipeline::forgejo_root_url_from_env();
    let locations = store::firm_library::locations_for_person(&pg, person_id, root.as_deref())
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    Ok(Json(locations).into_response())
}

#[cfg(test)]
mod tests {
    use axum::{
        body::Body,
        http::{header, Request, StatusCode},
    };
    use store::persons::Role;
    use tower::ServiceExt;
    use uuid::Uuid;

    use crate::session::{now_unix_secs, SessionSource, SessionStore};

    fn bearer(person_id: Uuid, role: Role) -> String {
        let token =
            SessionStore::new(crate::test_support::TEST_SESSION_KEY).encode(&crate::SessionData {
                sub: "synthetic-forgejo-actor".into(),
                email: None,
                person_id: Some(person_id),
                exp: now_unix_secs() + 60,
                role,
                csrf_token: "synthetic-csrf".into(),
                source: SessionSource::Cli,
                provider: None,
                authenticated_at_micros: chrono::Utc::now().timestamp_micros(),
                email_verified: false,
                scope: None,
            });
        format!("Bearer {token}")
    }

    async fn send(app: &axum::Router, method: &str, uri: &str, auth: &str) -> (StatusCode, String) {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .header(header::AUTHORIZATION, auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).into_owned())
    }

    #[tokio::test]
    async fn the_library_opt_in_uses_the_existing_firm_authorization() {
        store::test_support::with_postgres(async {
            let db = store::test_support::uninitialized_store();
            let lawyer = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Synthetic Lawyer",
                    "library-lawyer@example.test",
                    Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            let admin = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Synthetic Admin",
                    "library-admin@example.test",
                    Role::Admin,
                ),
            )
            .await
            .unwrap();
            let app = crate::router(crate::test_support::app_state(db).await);
            let route = format!(
                "/app/api/firms/{}/forgejo-organization?library=true",
                Uuid::now_v7()
            );
            assert_eq!(
                send(&app, "POST", &route, "").await.0,
                StatusCode::UNAUTHORIZED
            );
            assert_eq!(
                send(&app, "POST", &route, &bearer(lawyer.id, lawyer.role))
                    .await
                    .0,
                StatusCode::FORBIDDEN
            );
            assert_eq!(
                send(&app, "POST", &route, &bearer(admin.id, admin.role))
                    .await
                    .0,
                StatusCode::NOT_FOUND
            );
        })
        .await;
    }

    #[tokio::test]
    async fn any_signed_in_person_reaches_the_firm_libraries_door() {
        store::test_support::with_postgres(async {
            let db = store::test_support::uninitialized_store();
            let person = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Synthetic Client", "library-client@example.test"),
            )
            .await
            .unwrap();
            let app = crate::router(crate::test_support::app_state(db).await);
            let route = "/app/api/firm-libraries";
            assert_eq!(
                send(&app, "GET", route, "").await.0,
                StatusCode::UNAUTHORIZED
            );
            let (status, body) = send(&app, "GET", route, &bearer(person.id, person.role)).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        })
        .await;
    }
}
