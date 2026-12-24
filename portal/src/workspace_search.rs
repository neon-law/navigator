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
    let Some(Extension(session)) = session.filter(|s| s.role.is_lawyer_tier()) else {
        return crate::admin::not_found_response();
    };
    let term = filter.term.trim();
    if !(2..=128).contains(&term.chars().count()) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let Ok(mut projects) =
        store::access::visible_projects_as_lawyer(&db, session.person_id, session.role).await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    store::access::filter_workspace_projects(&mut projects, filter.firm);
    let ids: Vec<_> = projects.iter().map(|p| p.id).collect();
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Search answers a lawyer about their own matters only, links each kind
    /// to its page, and reports a store that cannot answer.
    #[tokio::test]
    async fn search_links_the_lawyers_own_records_and_names_a_lost_store() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Searched matter",
                "search-lawyer@example.test",
            )
            .await;
            let new = crate::item_drawer::drawer_tests::new_deadline(
                project.id,
                ("court", "firm"),
                "2031-03-10T14:00:00Z",
            );
            store::project_deadlines::create(&db, &new).await.unwrap();
            let new = store::persons::NewPerson::new("Sample Contact", "found@example.test");
            let contact = store::persons::create(&db, &new).await.unwrap().id;
            store::projects::add_participation(&db, project.id, contact, "client")
                .await
                .unwrap();
            let find = |session: &crate::session::SessionData, term: &str| {
                let filter = Filter {
                    term: term.into(),
                    firm: None,
                };
                search(
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Query(filter),
                )
            };
            let text = async |response: Response| {
                let body = axum::body::to_bytes(response.into_body(), 65_536).await;
                String::from_utf8(body.unwrap().to_vec()).unwrap()
            };
            let client = crate::session::SessionData::fresh("x", store::persons::Role::Client);
            assert_eq!(
                find(&client, "Sample").await.status(),
                StatusCode::NOT_FOUND
            );
            for term in [" a ", &"a".repeat(129)] {
                let refused = find(&session, term).await;
                assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
            }
            let deadlines = text(find(&session, "Synthetic item").await).await;
            assert!(deadlines.contains(&format!("/app/projects/{}/deadlines", project.code)));
            let contacts = text(find(&session, "Sample Contact").await).await;
            assert!(contacts.contains(&format!("/app/contacts?project={}", project.code)));
            let mut stranger = session.clone();
            stranger.person_id = Some(Uuid::now_v7());
            assert_eq!(text(find(&stranger, "Synthetic item").await).await, "[]");
            for table in ["project_list", "project_deadlines"] {
                store::test_support::hide_table(&pg, table).await;
                let lost = find(&session, "Synthetic item").await;
                store::test_support::restore_table(&pg, table).await;
                assert_eq!(lost.status(), StatusCode::SERVICE_UNAVAILABLE);
            }
            let away = Box::pin(async {
                let lost = find(&session, "Synthetic item").await;
                lost.status() == StatusCode::SERVICE_UNAVAILABLE
            });
            assert!(store::faulty_postgres::refused_while_unavailable(&pg, away).await);
            let matter = text(find(&session, "Searched matter").await).await;
            assert!(matter.contains(&format!(r#""href":"/app/projects/{}""#, project.code)));
            let relayed = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                Box::pin(async {
                    let lost = find(&session, "Synthetic item").await;
                    lost.status() == StatusCode::SERVICE_UNAVAILABLE
                })
            })
            .await;
            assert!(relayed[0]);
        })
        .await;
    }
}
