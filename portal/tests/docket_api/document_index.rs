//! The document index over the API: a client reads and searches only what is
//! shared, and search answers only when the Firm has chosen a model.
use super::{docket_api, participate_as_lawyer, project_request};
use axum::{http::StatusCode, Extension};
use serde_json::{json, Value};
use std::sync::Arc;
use store::document_index::{self as index, Filter, Passage, Reading};
use store::firm_assumptions::{self as keys, NewFirmAssumption};
use store::persons::{NewPerson, Role};
use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, with_postgres};
use workflows::document_models::DocumentModels;

async fn file(
    state: &portal::AppState,
    project: uuid::Uuid,
    filename: &'static str,
    visibility: &'static str,
) {
    store::documents::ingest_bytes(
        &state.application_store,
        &state.storage,
        &store::documents::IngestArgs {
            project_id: project,
            source: "upload",
            filename,
            kind: "unclassified",
            content_type: "text/plain",
            description: None,
            visibility,
            secondary_storage_key: None,
        },
        filename.as_bytes(),
    )
    .await
    .unwrap();
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn each_caller_reads_and_searches_the_index_through_their_own_lens() {
    with_postgres(async {
        let source = store::test_support::uninitialized_store();
        let (firm, owner) = seed_firm_with_new_brand(&source, "synthetic").await;
        let project = seed_project_on_firm(&source, Some(firm), "Synthetic index")
            .await
            .id;
        let lawyer = participate_as_lawyer(&source, project).await;
        let client = store::persons::create(
            &source,
            &NewPerson::with_role("Example Client", "index-client@example.test", Role::Client),
        )
        .await
        .unwrap();
        store::participation::add_participant(
            &source,
            &store::participation::AddParticipantCommand {
                project_id: project,
                person_id: client.id,
                dri: store::participation::DriRequest::Unchanged,
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        let state = portal::test_support::app_state(source.clone()).await;
        file(&state, project, "shared.txt", "client").await;
        file(&state, project, "private.txt", "internal").await;

        let model = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                json!({"predictions": [{"embeddings": {"values": [1.0, 0.0], "statistics": {"token_count": 3, "truncated": false}}}]}),
            ))
            .mount(&model)
            .await;
        let models = DocumentModels::new(
            "synthetic",
            Arc::new(cloud::StaticTokenSource::new("token")),
            Some(model.uri()),
        )
        .unwrap();
        let app = docket_api(&state).layer(Extension(models));
        let session = |person: uuid::Uuid, role| portal::SessionData {
            person_id: Some(person),
            ..portal::SessionData::fresh("synthetic-index", role)
        };
        let lawyer = session(lawyer.id, Role::Lawyer);
        let client = session(client.id, Role::Client);
        let stranger = session(owner, Role::Lawyer);
        let base = format!("/app/api/projects/{project}/document-index");
        let question = json!({"question": "What is shared?"});
        let ask = |who: portal::SessionData, path: &'static str, method: &'static str, body: Value| {
            let (app, uri) = (app.clone(), format!("{base}{path}"));
            async move { project_request(&app, &who, &uri, method, body).await }
        };

        // No model chosen: the index still reads, and search says why it does not.
        let (status, body) = ask(lawyer.clone(), "/search", "POST", question.clone()).await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["error"], "semantic_search_off");

        let pg = store::postgres::PostgresDb::from_env().await.unwrap();
        for (key, value) in [
            (keys::DOCUMENT_MODEL_LOCATION, json!("us-west4")),
            (keys::DOCUMENT_EMBEDDING_MODEL, json!("embed-test")),
            (keys::DOCUMENT_EMBEDDING_DIMENSIONS, json!(2)),
        ] {
            let choice = NewFirmAssumption {
                key: key.into(),
                value,
                reason: None,
            };
            keys::set(&pg, firm, owner, &choice).await.unwrap();
        }
        // A chosen model is out of reach until the deployment names a cloud project.
        std::env::remove_var(workflows::email_summary_config::GCP_PROJECT_ENV);
        let uri = format!("{base}/search");
        let (status, body) =
            project_request(&docket_api(&state), &lawyer, &uri, "POST", question.clone()).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], "models_unavailable");
        let chosen = index::models(&pg, project).await.unwrap();
        for request in index::requested(&pg, 10).await.unwrap() {
            let subject = index::subject(&pg, &request).await.unwrap().unwrap();
            let index::Source::File(file) = subject.source else {
                panic!("both rows are uploaded files");
            };
            let words = file.filename;
            let reading = Reading {
                has_text: true,
                summary: words.clone(),
                key_fields: json!({}),
                summarizer_version: chosen.summarizer_version(),
                passages: vec![Passage {
                    page: Some(1),
                    start: 0,
                    end: i32::try_from(words.len()).unwrap(),
                    text: words,
                    embedding: Some(vec![1.0, 0.0]),
                }],
                ..Reading::default()
            };
            assert!(index::complete(&pg, &request, &reading, chosen.embedding.as_ref()).await.unwrap());
        }

        let names = |rows: &Value, key: &str| {
            let mut names: Vec<String> = rows
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row[key].as_str().unwrap().to_owned())
                .collect();
            names.sort();
            names
        };
        for (who, expected) in [
            (&lawyer, vec!["private.txt", "shared.txt"]),
            (&client, vec!["shared.txt"]),
        ] {
            let (status, body) = ask(who.clone(), "", "GET", json!({})).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(names(&body["documents"], "summary"), expected);
            let hybrid = json!({"question": "What is shared?", "words": "shared.txt or private.txt"});
            for search in [question.clone(), hybrid] {
                let (status, body) = ask(who.clone(), "/search", "POST", search).await;
                assert_eq!(status, StatusCode::OK);
                assert_eq!(names(&body["hits"], "excerpt"), expected);
            }
        }
        for (path, method, body) in [
            ("", "GET", json!({})),
            ("/search", "POST", question.clone()),
            ("/refresh", "POST", json!({})),
        ] {
            let (status, _) = ask(stranger.clone(), path, method, body).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
        }
        let (status, _) = ask(lawyer.clone(), "/search", "POST", json!({"question": " "})).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // A dry run names every document and leaves the requests alone.
        let (status, body) =
            ask(lawyer.clone(), "/refresh", "POST", json!({"all": true, "dry_run": true})).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["documents"].as_array().unwrap().len(), 2);
        assert!(index::requested(&pg, 10).await.unwrap().is_empty());
        let (status, _) = ask(lawyer.clone(), "/refresh", "POST", json!({"all": true})).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        assert_eq!(index::requested(&pg, 10).await.unwrap().len(), 2);
        let (status, _) = ask(client.clone(), "/refresh", "POST", json!({})).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        assert_eq!(
            index::list(&pg, project, false, &Filter::default())
                .await
                .unwrap()
                .iter()
                .filter(|row| row.stale)
                .count(),
            2
        );
        model.reset().await;
        let (status, body) = ask(lawyer, "/search", "POST", question).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert_eq!(body["error"], "embedding_failed");
    })
    .await;
}
