//! The Vesta invitation uses browser Basic authentication for both page and intake.

use super::{submit, AppState, MAX_BODY_BYTES};
use axum::{
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Router,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use std::sync::Arc;
use views::brand::{BrandKey, VESTA_PLAN_PATH};

#[derive(Deserialize)]
struct Invitation {
    audience: String,
    fee_dollars: u32,
    password: String,
}

/// Mount the invitation only when its deployment secret supplies the offer.
pub fn private_estate_plan_router(
    state: &AppState,
    invitation: Option<&str>,
    content: impl FnOnce(&str, u32) -> webapp::marketing_page::PageContent,
) -> Router {
    let invitation = invitation
        .and_then(|raw| serde_json::from_str::<Invitation>(raw).ok())
        .filter(|offer| {
            !offer.password.is_empty() && !offer.audience.trim().is_empty() && offer.fee_dollars > 0
        });
    let Some(offer) = invitation else {
        return Router::new().route(
            VESTA_PLAN_PATH,
            get(|| async { StatusCode::NOT_FOUND }).post(|| async { StatusCode::NOT_FOUND }),
        );
    };
    let intake = Router::new()
        .route(VESTA_PLAN_PATH, post(submit))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .with_state(state.clone());
    let page = crate::dioxus_app::marketing_page_router(
        VESTA_PLAN_PATH,
        content(&offer.audience, offer.fee_dollars),
        state.sessions.clone(),
        crate::secure_cookies(state),
    );
    protect(page.merge(intake), &offer.password).layer(from_fn_with_state(
        state.rate_limit.clone(),
        crate::rate_limit::enforce,
    ))
}

fn protect(router: Router, password: &str) -> Router {
    let credential: Arc<str> = STANDARD.encode(format!("vesta:{password}")).into();
    router.layer(from_fn_with_state(credential, authenticate))
}

async fn authenticate(State(expected): State<Arc<str>>, mut req: Request, next: Next) -> Response {
    let authorized = req
        .headers_mut()
        .remove(header::AUTHORIZATION)
        .and_then(|value| {
            let (scheme, token) = value.to_str().ok()?.split_once(' ')?;
            Some(
                scheme.eq_ignore_ascii_case("basic")
                    && crate::csrf::constant_time_eq(expected.as_bytes(), token.as_bytes()),
            )
        });
    let mut response = if req.extensions().get::<BrandKey>() != Some(&BrandKey::Vesta) {
        StatusCode::NOT_FOUND.into_response()
    } else if authorized == Some(true) {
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
