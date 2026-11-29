use axum::{
    extract::{Query, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use serde::Deserialize;
use store::application_store::ApplicationStore;
use uuid::Uuid;

#[derive(Deserialize)]
pub(crate) struct Filter {
    term: String,
    firm: Option<Uuid>,
}

pub(crate) async fn search(
    State(db): State<ApplicationStore>,
    session: Option<Extension<crate::session::SessionData>>,
    Query(filter): Query<Filter>,
) -> Response {
    let Some(Extension(session)) =
        session.filter(|s| s.role.is_lawyer_tier() && s.viewing_as_dri.is_none())
    else {
        return crate::admin::not_found_response();
    };
    let term = filter.term.trim();
    if !(2..=128).contains(&term.chars().count()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(projects) =
        store::access::visible_projects_as_lawyer(&db, session.person_id, session.role).await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let ids = projects
        .iter()
        .filter(|p| filter.firm.is_none() || p.firm_id == filter.firm)
        .map(|p| p.id)
        .collect::<Vec<_>>();
    let Ok(pg) = store::postgres::PostgresDb::from_env().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Ok(rows) = store::workspace_search::search(&pg, &ids, term).await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let links = rows
        .into_iter()
        .map(|(kind, code, title)| {
            let href = match kind.as_str() {
                "Contact" => format!(
                    "/app/contacts?project={}&term={}",
                    crate::admin::encode_query_value(&code),
                    crate::admin::encode_query_value(&title)
                ),
                "Deadline" => format!("/app/projects/{code}/deadlines"),
                _ => format!("/app/projects/{code}"),
            };
            serde_json::json!({"label":format!("{title} · {kind} · {code}"),"href":href})
        })
        .collect::<Vec<_>>();
    ([(header::CACHE_CONTROL, "private, no-store")], Json(links)).into_response()
}
