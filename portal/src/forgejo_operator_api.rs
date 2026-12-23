//! Mint the caller's own short-lived Forgejo Git credential.
//!
//! The operator exchange (`navigator forgejo login`) signs in to Navigator
//! once and asks this door for every Forgejo host the work needs. The caller
//! receives a credential only for their own Forgejo account — the account
//! their email resolves to — scoped to repository read and write, replacing
//! the one managed token a previous mint left. A scoped (CI) session is
//! refused, exactly like the SSH-key doors: the exchange is an operator's
//! browser flow, never a job's.

use axum::{
    extract::{rejection::JsonRejection, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use cloud::forgejo_operator::{ForgejoOperator, OperatorMintError};
use uuid::Uuid;

use crate::api::{ApiState, AuthedSession};

/// How long the CLI may treat a minted credential as push-ready. It matches
/// the projected ten-minute workload grants the deployment runs on.
pub const GIT_CREDENTIAL_TTL_SECONDS: i64 = 10 * 60;

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitCredentialRequest {
    /// The Forgejo origin the credential must work on. It must match the
    /// deployment's configured Forgejo root.
    forge: String,
}

fn refused(status: StatusCode, code: &str, reason: impl AsRef<str>) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": code, "reason": reason.as_ref() })),
    )
        .into_response()
}

/// The deployment's Forgejo origin must be exactly the one the request names:
/// the credential minted only works there, so a mismatch would mint a
/// useless secret and leak that an account exists.
fn matches_origin(configured: &str, supplied: &str) -> bool {
    match (
        project_scaffold::forgejo_release::validate_origin(configured),
        project_scaffold::forgejo_release::validate_origin(supplied),
    ) {
        (Ok(trusted), Ok(requested)) => trusted == requested,
        _ => false,
    }
}

/// The credential gate a session must pass before any mint: an unscoped
/// session with a linked Person. Extracted as a pure function so the tests
/// exercise it without a router.
fn admits(session: &crate::session::SessionData) -> Result<Uuid, Response> {
    if session.scope.is_some() {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "scope_violation",
            "a scoped session cannot mint a Forgejo Git credential",
        ));
    }
    let Some(person_id) = session.person_id else {
        return Err(refused(
            StatusCode::FORBIDDEN,
            "no_person",
            "the session has no linked Person",
        ));
    };
    Ok(person_id)
}

/// `POST /app/api/forgejo/git-credential` — mint the caller's own Forgejo
/// Git credential for the deployment's forge.
pub(crate) async fn git_credential(
    State(state): State<ApiState>,
    AuthedSession(session): AuthedSession,
    body: Result<Json<GitCredentialRequest>, JsonRejection>,
) -> Response {
    let person_id = match admits(&session) {
        Ok(person_id) => person_id,
        Err(response) => return response,
    };
    let Json(body) = match body {
        Ok(body) => body,
        Err(error) => return error.into_response(),
    };
    let Some(root) = crate::forgejo_push_pipeline::forgejo_root_url_from_env() else {
        return refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "forgejo_unconfigured",
            "Set NAVIGATOR_FORGEJO_ROOT_URL to this deployment's Forgejo origin.",
        );
    };
    if !matches_origin(&root, &body.forge) {
        return refused(
            StatusCode::UNPROCESSABLE_ENTITY,
            "forgejo_origin_mismatch",
            "The requested Forgejo must match this Navigator site's configured Forgejo origin.",
        );
    }
    let operator = match ForgejoOperator::from_env().await {
        Ok(Some(operator)) => operator,
        Ok(None) => {
            return refused(
                StatusCode::SERVICE_UNAVAILABLE,
                "forgejo_operator_unconfigured",
                "Set NAVIGATOR_FORGEJO_OPERATOR_LOGIN and mount the operator-git projection \
                 under NAVIGATOR_FORGEJO_IDENTITY_DIR.",
            )
        }
        Err(error) => return mint_failure(&error),
    };
    let person = match store::persons::find_by_id(&state.application_store, person_id).await {
        Ok(Some(person)) => person,
        Ok(None) => {
            return refused(
                StatusCode::FORBIDDEN,
                "no_person",
                "the session's Person no longer exists",
            )
        }
        Err(error) => {
            tracing::warn!(%error, person_id = %person_id, "the Person read failed");
            return refused(
                StatusCode::INTERNAL_SERVER_ERROR,
                "person_read_failed",
                "the Person could not be read",
            );
        }
    };
    match operator.mint_git_credential(&person.email).await {
        Ok((login, token)) => Json(serde_json::json!({
            "login": login,
            "password": token,
            "ttl_seconds": GIT_CREDENTIAL_TTL_SECONDS,
        }))
        .into_response(),
        Err(error) => mint_failure(&error),
    }
}

fn mint_failure(error: &OperatorMintError) -> Response {
    match error {
        OperatorMintError::InvalidConfig(_) => refused(
            StatusCode::SERVICE_UNAVAILABLE,
            "forgejo_operator_unconfigured",
            "The operator-minting identity is misconfigured; check the deployment.",
        ),
        OperatorMintError::NoAccount => refused(
            StatusCode::NOT_FOUND,
            "no_forgejo_account",
            "No Forgejo account carries this Person's email yet; sign in to Forgejo once.",
        ),
        OperatorMintError::AmbiguousAccount => refused(
            StatusCode::CONFLICT,
            "ambiguous_forgejo_account",
            "More than one Forgejo account carries this email; a site administrator \
             must resolve the accounts first.",
        ),
        OperatorMintError::WrongIdentity | OperatorMintError::Authentication => {
            tracing::warn!(%error, "the operator-minting credential was refused");
            refused(
                StatusCode::BAD_GATEWAY,
                "forgejo_mint_refused",
                "Forgejo refused the operator-minting credential.",
            )
        }
        OperatorMintError::Request { .. }
        | OperatorMintError::Api { .. }
        | OperatorMintError::Response { .. }
        | OperatorMintError::TooManyPages { .. } => {
            tracing::warn!(%error, "the Forgejo operator mint failed");
            refused(
                StatusCode::BAD_GATEWAY,
                "forgejo_mint_failed",
                "The Forgejo credential mint failed; retry the exchange.",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SeedScope, SessionData, SessionScope};
    use store::persons::Role;

    const FORGE: &str = "https://forge.example.test";

    fn session(role: Role, scoped: bool) -> SessionData {
        let mut session = SessionData::fresh("synthetic-session", role);
        if scoped {
            session.scope = Some(SessionScope::Seed(SeedScope {
                endpoint: "/app/api/seed".into(),
                models: Vec::new(),
                project_code: "acme".into(),
                dry_run_only: false,
            }));
        } else {
            session.person_id = Some(uuid::Uuid::nil());
        }
        session
    }

    #[test]
    fn a_scoped_session_is_refused_before_any_read() {
        let error = admits(&session(Role::Owner, true)).unwrap_err();
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn a_session_without_a_linked_person_is_refused() {
        let mut unlinked = session(Role::Owner, false);
        unlinked.person_id = None;
        let error = admits(&unlinked).unwrap_err();
        assert_eq!(error.status(), StatusCode::FORBIDDEN);
    }

    #[test]
    fn an_unscoped_session_with_a_person_is_admitted() {
        assert!(admits(&session(Role::Owner, false)).is_ok());
    }

    #[test]
    fn the_deployment_origin_must_be_exact() {
        assert!(matches_origin(FORGE, FORGE));
        assert!(matches_origin(FORGE, "https://forge.example.test/"));
        assert!(!matches_origin(FORGE, "https://forge.example.test/api"));
        assert!(!matches_origin(FORGE, "http://forge.example.test"));
    }

    #[test]
    fn each_mint_failure_maps_to_its_status_and_code() {
        for (error, status) in [
            (
                OperatorMintError::InvalidConfig("synthetic"),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (OperatorMintError::NoAccount, StatusCode::NOT_FOUND),
            (OperatorMintError::AmbiguousAccount, StatusCode::CONFLICT),
            (OperatorMintError::WrongIdentity, StatusCode::BAD_GATEWAY),
            (OperatorMintError::Authentication, StatusCode::BAD_GATEWAY),
            (
                OperatorMintError::Api {
                    action: "listing users",
                    status: 500,
                },
                StatusCode::BAD_GATEWAY,
            ),
            (
                OperatorMintError::TooManyPages {
                    action: "listing tokens",
                },
                StatusCode::BAD_GATEWAY,
            ),
        ] {
            assert_eq!(mint_failure(&error).status(), status, "{error}");
        }
    }

    /// The door refuses a scoped session first, then an unconfigured or foreign forge, before any mint.
    #[tokio::test]
    async fn the_door_refuses_before_minting() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let state = crate::expense_forms::tests::api_state(db).await;
            let call = |session: SessionData, forge: &str| {
                git_credential(
                    State(state.clone()),
                    AuthedSession(session),
                    Ok(Json(GitCredentialRequest {
                        forge: forge.into(),
                    })),
                )
            };
            let scoped = call(session(Role::Owner, true), FORGE).await;
            assert_eq!(scoped.status(), StatusCode::FORBIDDEN);
            let foreign = call(
                session(Role::Owner, false),
                "https://elsewhere.example.test",
            )
            .await;
            assert!(
                matches!(
                    foreign.status(),
                    StatusCode::SERVICE_UNAVAILABLE | StatusCode::UNPROCESSABLE_ENTITY
                ),
                "{}",
                foreign.status()
            );
        })
        .await;
    }

    fn write_operator_projection(root: &std::path::Path, forge: &str) {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let projection = root.join(cloud::forgejo_operator::OPERATOR_DUTY);
        std::fs::create_dir_all(&projection).unwrap();
        let issuer = "https://issuer.example.test";
        std::fs::write(
            projection.join("binding.json"),
            serde_json::json!({"origin": forge, "issuer": issuer, "subject": "test-web", "audience": "test-operator"})
                .to_string(),
        )
        .unwrap();
        let now = chrono::Utc::now().timestamp();
        let claims = serde_json::json!({"iat": now, "exp": now + 590, "iss": issuer, "sub": "test-web", "aud": ["test-operator"]});
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        std::fs::write(
            projection.join("token"),
            format!("fixture.{payload}.fixture"),
        )
        .unwrap();
    }

    /// Each configuration gap after the session gate names itself, and a
    /// configured operator reaches the Person read and then the mint.
    /// Nextest runs each test in its own process, so the environment is this
    /// test's alone.
    #[tokio::test]
    async fn the_door_names_each_configuration_gap_before_the_mint() {
        use cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
        use cloud::forgejo_operator::{
            NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV, NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV,
        };
        // A closed loopback port: the mint fails without leaving the host.
        const LOCAL_FORGE: &str = "https://127.0.0.1:9";
        store::test_support::with_native_application_fixture(|db, _| async move {
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let call = |session: SessionData, forge: &str| {
                git_credential(
                    State(state.clone()),
                    AuthedSession(session),
                    Ok(Json(GitCredentialRequest {
                        forge: forge.into(),
                    })),
                )
            };
            let code = |response: Response| async move {
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
                (
                    status,
                    value["error"].as_str().unwrap_or_default().to_owned(),
                )
            };
            std::env::set_var(NAVIGATOR_FORGEJO_ROOT_URL_ENV, LOCAL_FORGE);
            std::env::remove_var(NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV);
            assert_eq!(
                code(call(session(Role::Owner, false), FORGE).await).await,
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "forgejo_origin_mismatch".to_owned()
                )
            );
            assert_eq!(
                code(call(session(Role::Owner, false), LOCAL_FORGE).await).await,
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "forgejo_operator_unconfigured".to_owned()
                )
            );

            let identity = tempfile::tempdir().unwrap();
            std::env::set_var(NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV, "navigator-operator");
            std::env::set_var(
                NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV,
                identity.path().display().to_string(),
            );
            assert_eq!(
                code(call(session(Role::Owner, false), LOCAL_FORGE).await).await,
                (
                    StatusCode::SERVICE_UNAVAILABLE,
                    "forgejo_operator_unconfigured".to_owned()
                ),
                "an empty projection directory is a misconfiguration"
            );

            write_operator_projection(identity.path(), LOCAL_FORGE);
            let mut unknown = session(Role::Owner, false);
            unknown.person_id = Some(Uuid::now_v7());
            assert_eq!(
                code(call(unknown, LOCAL_FORGE).await).await,
                (StatusCode::FORBIDDEN, "no_person".to_owned())
            );

            let person = store::persons::create(
                &db,
                &store::persons::NewPerson::with_role(
                    "Synthetic operator",
                    "synthetic-operator@example.test",
                    Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            let mut known = session(Role::Lawyer, false);
            known.person_id = Some(person.id);
            assert_eq!(
                code(call(known, LOCAL_FORGE).await).await,
                (StatusCode::BAD_GATEWAY, "forgejo_mint_failed".to_owned())
            );
        })
        .await;
    }

    async fn mint(
        state: &ApiState,
        session: SessionData,
        body: &str,
    ) -> (StatusCode, serde_json::Value) {
        use axum::extract::FromRequest as _;
        let request = axum::http::Request::post("/app/api/forgejo/git-credential")
            .header("content-type", "application/json")
            .body(axum::body::Body::from(body.to_owned()))
            .unwrap();
        let body = Json::from_request(request, &()).await;
        let response = git_credential(State(state.clone()), AuthedSession(session), body).await;
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or_default())
    }

    /// Only a readable request from a person who still exists reaches the
    /// forge, and the credential it returns is that person's own.
    #[tokio::test]
    async fn a_git_credential_is_minted_for_the_callers_own_forge_account() {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        use wiremock::{matchers, Mock, MockServer, ResponseTemplate};
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let forge = MockServer::start().await;
            let identity = tempfile::tempdir().unwrap();
            let duty = identity.path().join(cloud::forgejo_operator::OPERATOR_DUTY);
            std::fs::create_dir_all(&duty).unwrap();
            let now = crate::session::now_unix_secs();
            let claims = serde_json::json!({
                "iss": "fixture", "sub": "fixture-workload", "aud": "forge-test",
                "iat": now, "exp": now + 600
            });
            let projected = URL_SAFE_NO_PAD.encode(claims.to_string());
            std::fs::write(duty.join("token"), format!("fixture.{projected}.fixture")).unwrap();
            let binding = serde_json::json!({
                "origin": forge.uri(), "issuer": "fixture", "subject": "fixture-workload",
                "audience": "forge-test"
            });
            std::fs::write(duty.join("binding.json"), binding.to_string()).unwrap();
            // Nextest runs each test in its own process.
            std::env::set_var(
                cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
                forge.uri(),
            );
            std::env::set_var(
                cloud::forgejo_operator::NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV,
                "synthetic-operator",
            );
            std::env::set_var(
                cloud::forgejo_operator::NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV,
                identity.path(),
            );
            let person = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Sample Client", "forge-person@example.test"),
            )
            .await
            .unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let caller = |id| {
                let mut session = SessionData::fresh("synthetic-session", Role::Client);
                session.person_id = Some(id);
                session
            };
            let body = serde_json::json!({ "forge": forge.uri() }).to_string();

            let (status, _) = mint(&state, caller(person.id), "{").await;
            assert_eq!(status, StatusCode::BAD_REQUEST);
            let (status, _) = mint(&state, caller(uuid::Uuid::now_v7()), &body).await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            store::test_support::hide_table(&pg, "person").await;
            let (status, _) = mint(&state, caller(person.id), &body).await;
            store::test_support::restore_table(&pg, "person").await;
            assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
            assert!(forge.received_requests().await.unwrap().is_empty());

            Mock::given(matchers::method("GET"))
                .and(matchers::path("/api/v1/admin/users"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                    {"login": "another", "email": "another@example.test"},
                    {"login": "forge-person", "email": "forge-person@example.test"}
                ])))
                .mount(&forge)
                .await;
            Mock::given(matchers::method("DELETE"))
                .respond_with(ResponseTemplate::new(404))
                .mount(&forge)
                .await;
            Mock::given(matchers::method("GET"))
                .and(matchers::path_regex("/tokens$"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                .mount(&forge)
                .await;
            Mock::given(matchers::method("POST"))
                .and(matchers::path("/api/v1/admin/users/forge-person/tokens"))
                .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({
                    "id": 1, "name": "navigator:git", "sha1": "synthetic"
                })))
                .expect(1)
                .mount(&forge)
                .await;
            let (status, credential) = mint(&state, caller(person.id), &body).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(credential["login"], "forge-person");
            assert_eq!(credential["ttl_seconds"], GIT_CREDENTIAL_TTL_SECONDS);
        })
        .await;
    }
}
