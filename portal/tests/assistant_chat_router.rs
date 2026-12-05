use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use portal::policy::PolicyClient;
use portal::{AppState, SessionData, SessionSource};
use store::application_store::ApplicationStore;
use store::persons::Role;
use tower::ServiceExt;

#[tokio::test]
async fn assistant_chat_routes_require_an_interactive_session() {
    let state = AppState {
        policy: PolicyClient::embedded().unwrap(),
        ..portal::test_support::app_state(ApplicationStore::uninitialized()).await
    };
    let sessions = state.sessions.clone();
    let router = portal::router(state);
    let chat = "/app/chat";
    let anonymous = router
        .clone()
        .oneshot(Request::get(chat).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert!(anonymous.status().is_redirection());
    assert!(anonymous.headers()[header::LOCATION]
        .to_str()
        .unwrap()
        .starts_with("/auth/login"));

    for role in [
        Role::Client,
        Role::Clerk,
        Role::Lawyer,
        Role::Admin,
        Role::Owner,
    ] {
        let mut session = SessionData::fresh("synthetic-chat-viewer", role);
        let bearer = format!("Bearer {}", sessions.encode(&session));
        let response = router
            .clone()
            .oneshot(
                Request::get(chat)
                    .header(header::AUTHORIZATION, bearer)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK, "{role:?}");

        session.source = SessionSource::Ci;
        let response = router
            .clone()
            .oneshot(
                Request::get(chat)
                    .extension(session)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN, "{role:?}");
    }

    let unknown = router
        .oneshot(Request::get("/app/chat/x/y").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(unknown.status(), StatusCode::NOT_FOUND);
    assert!(!unknown.headers().contains_key(header::LOCATION));
}
