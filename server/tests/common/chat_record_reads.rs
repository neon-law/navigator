use std::sync::Arc;

use mcp::principal::AssistantChatScope;
use mcp::tools::{dispatch_single, ToolError};
use mcp::{McpState, Principal};
use serde_json::{json, Value};
use store::documents::{source, visibility, DocumentIdentity, IngestArgs};
use uuid::Uuid;

use super::{build_fixture, create_read_test_hearing, Fixture};

async fn file_text(fx: &Fixture, filename: &str, visibility: &str, text: &str) -> Uuid {
    let store::assets::Filed::Revision(document) = store::assets::file_revision(
        &fx.application_store,
        &fx.storage,
        &IngestArgs {
            project_id: fx.project_id,
            source: source::UPLOAD,
            filename,
            kind: "memo",
            content_type: "text/plain",
            description: Some("Synthetic research"),
            secondary_storage_key: None,
            visibility,
        },
        &DocumentIdentity {
            slug: Some(filename),
            ..Default::default()
        },
        text.as_bytes(),
    )
    .await
    .unwrap() else {
        panic!("expected a new document revision");
    };
    document.asset_id
}

async fn search(state: &McpState, principal: &Principal, kind: &str, query: &str) -> Vec<Value> {
    dispatch_single(
        state,
        Some(principal),
        "search_project_records",
        &json!({"kind": kind, "query": query}),
        true,
        false,
    )
    .await
    .unwrap()["structuredContent"]["records"]
        .as_array()
        .unwrap()
        .clone()
}

async fn read(
    state: &McpState,
    principal: &Principal,
    project_id: Uuid,
    document_id: Uuid,
) -> Result<Value, ToolError> {
    dispatch_single(
        state,
        Some(principal),
        "read_project_document",
        &json!({"project_id": project_id, "document_id": document_id}),
        true,
        false,
    )
    .await
}

#[tokio::test]
async fn assistant_chat_searches_and_reads_only_records_visible_to_its_owner() {
    store::test_support::with_postgres(async {
        let fx = build_fixture().await;
        let db = &fx.application_store;
        let project = store::projects::find_by_id(db, fx.project_id)
            .await
            .unwrap()
            .unwrap();

        let principal = |email: &str| Principal {
            firm_id: project.firm_id,
            assistant_chat: Some(AssistantChatScope {
                project_id: Some(project.id),
            }),
            ..Principal::new(email)
        };
        let lawyer = principal("lawyer@example.com");
        let client = principal("client@example.com");
        let outsider = principal("outsider@example.com");
        let lawyer_id = store::persons::find_by_email_ci(db, &lawyer.email)
            .await
            .unwrap()
            .unwrap()
            .id;
        let mut state = McpState::new(db.clone(), Arc::new(workflows::InMemoryRuntime::new()));
        state.storage = Some(fx.storage.clone());

        let note = store::communications::log_note(
            db,
            &store::communications::NewNote {
                project_id: project.id,
                author_person_id: Some(lawyer_id),
                subject: Some("Research note".into()),
                body: "Synthetic text".into(),
            },
        )
        .await
        .unwrap();
        let notes = search(&state, &lawyer, "notes", "  RESEARCH  ").await;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["record"]["id"], note.id.to_string());
        assert!(search(&state, &client, "notes", "").await.is_empty());

        let start = chrono::Utc::now() + chrono::Days::new(7);
        let shared =
            create_read_test_hearing(&fx, "Shared hearing", lawyer_id, Some(1), start).await;
        create_read_test_hearing(&fx, "Internal hearing", lawyer_id, None, start).await;
        assert_eq!(
            search(&state, &lawyer, "deadlines", "hearing").await.len(),
            2
        );
        let client_deadlines = search(&state, &client, "deadlines", "hearing").await;
        assert_eq!(client_deadlines.len(), 1);
        assert_eq!(client_deadlines[0]["record"]["id"], shared.id.to_string());

        let previous = file_text(&fx, "shared.txt", visibility::CLIENT, "Earlier revision").await;
        let excerpt = "é".repeat(12_000);
        let current = file_text(
            &fx,
            "shared.txt",
            visibility::CLIENT,
            &format!("{excerpt}x"),
        )
        .await;
        let internal = file_text(
            &fx,
            "internal.txt",
            visibility::INTERNAL,
            "Internal revision",
        )
        .await;

        assert_eq!(
            search(&state, &lawyer, "documents", "research").await.len(),
            2
        );
        assert!(search(&state, &outsider, "documents", "").await.is_empty());
        let files = search(&state, &client, "documents", "research").await;
        assert_eq!(files.len(), 1);
        assert_eq!(files[0]["record"]["id"], current.to_string());

        let result = read(&state, &client, project.id, current).await.unwrap();
        assert_eq!(result["structuredContent"]["text"], excerpt);
        assert_eq!(result["structuredContent"]["truncated"], true);
        for (actor, id) in [
            (&client, internal),
            (&client, previous),
            (&outsider, current),
        ] {
            assert!(matches!(
                read(&state, actor, project.id, id).await,
                Err(ToolError::NotFound(_))
            ));
        }

        let narrowed = Principal {
            assistant_chat: Some(AssistantChatScope {
                project_id: Some(Uuid::new_v4()),
            }),
            ..lawyer
        };
        assert!(search(&state, &narrowed, "documents", "").await.is_empty());
        assert!(matches!(
            read(&state, &narrowed, project.id, current).await,
            Err(ToolError::NotFound(_))
        ));
    })
    .await;
}
