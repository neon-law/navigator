//! The Vesta invitation uses browser Basic authentication for both page and intake.

use super::{submit, AppState, MAX_BODY_BYTES};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::post,
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::sync::Arc;
use views::brand::BrandKey;

/// Mount a Vesta invitation page and its intake behind HTTP Basic
/// authentication with the username `vesta`.
///
/// The route is always mounted. Without a password, every credential is
/// refused, so the page fails closed instead of disappearing.
pub fn private_estate_plan_router(
    state: &AppState,
    path: &str,
    password: Option<&str>,
    content: webapp::marketing_page::PageContent,
) -> Router {
    let password = password.filter(|password| !password.is_empty());
    if password.is_none() {
        tracing::warn!(
            path,
            "Vesta invitation has no password; refusing every credential"
        );
    }
    let intake = Router::new()
        .route(path, post(submit))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state.clone());
    let page = crate::dioxus_app::marketing_page_router(
        path,
        content,
        state.sessions.clone(),
        crate::secure_cookies(state),
    );
    let credential: Option<Arc<str>> =
        password.map(|password| STANDARD.encode(format!("vesta:{password}")).into());
    page.merge(intake)
        .layer(from_fn_with_state(credential, authenticate))
        .layer(from_fn_with_state(
            state.rate_limit.clone(),
            crate::rate_limit::enforce,
        ))
}

async fn authenticate(
    State(expected): State<Option<Arc<str>>>,
    mut req: Request,
    next: Next,
) -> Response {
    let presented = req.headers_mut().remove(header::AUTHORIZATION);
    let authorized = expected.zip(presented).is_some_and(|(expected, value)| {
        value
            .to_str()
            .ok()
            .and_then(|value| value.split_once(' '))
            .is_some_and(|(scheme, token)| {
                scheme.eq_ignore_ascii_case("basic")
                    && crate::csrf::constant_time_eq(expected.as_bytes(), token.as_bytes())
            })
    });
    let mut response = if req.extensions().get::<BrandKey>() != Some(&BrandKey::Vesta) {
        StatusCode::NOT_FOUND.into_response()
    } else if authorized {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            [(
                header::WWW_AUTHENTICATE,
                "Basic realm=\"Vesta Estate Planning\", charset=\"UTF-8\"",
            )],
        )
            .into_response()
    };
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    headers.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    headers.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    response
}
