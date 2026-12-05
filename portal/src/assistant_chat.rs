//! Interactive entry points for Assistant Chat.
use axum::{
    routing::{get, post},
    Router,
};

pub(crate) fn routes(state: &crate::AppState) -> Router {
    crate::gated(
        state,
        Router::new()
            .route("/app/chat", get(placeholder).post(placeholder))
            .route("/app/chat/{id}", get(placeholder))
            .route("/app/chat/{id}/turns", post(placeholder)),
    )
}

async fn placeholder() -> &'static str {
    "chat"
}
