use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::Router;
use portal::api::ApiState;
use serde_json::{json, Value};
use store::documents::IngestArgs;
use store::persons::{NewPerson, Role};
use store::test_support::{seed_project_on_firm, with_postgres};
use tower::ServiceExt;

async fn docket(
    app: &Router,
    session: &portal::SessionData,
    project: uuid::Uuid,
    method: &str,
    body: Value,
) -> (StatusCode, Value) {
    let uri = format!("/app/api/projects/{project}/docket");
    project_request(app, session, &uri, method, body).await
}

async fn project_request(
    app: &Router,
    session: &portal::SessionData,
    uri: &str,
    method: &str,
    body: Value,
) -> (StatusCode, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .extension(session.clone())
                .body(Body::from(body.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

async fn participate_as_lawyer(
    source: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
) -> store::persons::Person {
    let lawyer = store::persons::create(
        source,
        &NewPerson::with_role("Example Lawyer", "docket@example.test", Role::Lawyer),
    )
    .await
    .unwrap();
    store::participation::add_participant(
        source,
        &store::participation::AddParticipantCommand {
            project_id,
            person_id: lawyer.id,
            dri: store::participation::DriRequest::Unchanged,
            actor: store::participation::DriActor::System,
        },
    )
    .await
    .unwrap();
    lawyer
}

#[tokio::test]
async fn replaying_a_numbered_docket_entry_links_its_first_filed_copy() {
    with_postgres(async {
        let source = store::test_support::uninitialized_store();
        let project = seed_project_on_firm(&source, None, "Synthetic docket project").await;
        let lawyer = participate_as_lawyer(&source, project.id).await;
        let state = portal::test_support::app_state(source.clone()).await;
        let app = portal::api::routes().with_state(ApiState {
            jev: None,
            application_store: source.clone(),
            email: state.email.clone(),
            bootstrap_owner_email: state.bootstrap_owner_email.clone(),
            bootstrap_company: "Synthetic Firm".into(),
            questionnaire_runtime: state.questionnaire_runtime.clone(),
            storage: state.storage.clone(),
            workflow_runtime: state.workflow_runtime.clone(),
            assets_storage: state.assets_storage.clone(),
            forms_registry: state.forms_registry.clone(),
            signature_provider: state.signature_provider.clone(),
            contract_reviewer: state.contract_reviewer.clone(),
            integration_providers: state.integration_providers.clone(),
            billing_provider: state.billing_provider.clone(),
            canonical_base_url: None,
        });
        let session = portal::SessionData {
            person_id: Some(lawyer.id),
            ..portal::SessionData::fresh("synthetic-docket-lawyer", Role::Lawyer)
        };
        let entry = json!({
            "docket_number": "SAMPLE-001",
            "entry_number": "12-1",
            "kind": "notice",
            "title": "Synthetic attached notice",
            "filed_or_served_on": "2026-12-10",
        });
        let (status, pending) = docket(&app, &session, project.id, "POST", entry.clone()).await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(pending["document_asset_id"].is_null());
        let bytes = pdf::render("Synthetic attached notice").unwrap();
        let asset = store::documents::ingest_bytes(
            &source,
            &state.storage,
            &IngestArgs {
                project_id: project.id,
                source: "upload",
                filename: "2026.12.10_synthetic-notice.pdf",
                kind: "filing",
                content_type: "application/pdf",
                description: None,
                visibility: store::documents::visibility::INTERNAL,
                secondary_storage_key: None,
            },
            &bytes,
        )
        .await
        .unwrap();
        let mut linked = entry;
        linked["document_id"] = json!(asset.asset_id);
        for _ in 0..2 {
            let (status, row) = docket(&app, &session, project.id, "POST", linked.clone()).await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(row["id"], pending["id"]);
            assert_eq!(row["document_asset_id"], json!(asset.asset_id));
        }
        let mut pending_number = linked;
        pending_number
            .as_object_mut()
            .unwrap()
            .remove("entry_number");
        pending_number["title"] = json!("Synthetic notice with a pending entry number");
        pending_number["number_pending"] = json!(true);
        let (status, unnumbered) =
            docket(&app, &session, project.id, "POST", pending_number.clone()).await;
        assert_eq!(status, StatusCode::CREATED);
        assert!(unnumbered["entry_number"].is_null());
        pending_number
            .as_object_mut()
            .unwrap()
            .remove("number_pending");
        pending_number["entry_number"] = json!("14-1");
        for _ in 0..2 {
            let (status, row) =
                docket(&app, &session, project.id, "POST", pending_number.clone()).await;
            assert!(status.is_success());
            assert_eq!(row["id"], unnumbered["id"]);
            assert_eq!(row["entry_number"], "14-1");
            assert_eq!(row["document_asset_id"], json!(asset.asset_id));
        }
        let (_, readback) = docket(&app, &session, project.id, "GET", Value::Null).await;
        assert_eq!(readback["entries"].as_array().unwrap().len(), 2);
        assert_eq!(
            readback["entries"][0]["document_asset_id"],
            json!(asset.asset_id)
        );
    })
    .await;
}

#[tokio::test]
async fn an_accepted_copy_links_only_the_matching_case_and_keeps_one_docket_entry() {
    with_postgres(async {
        let source = store::test_support::uninitialized_store();
        let project = seed_project_on_firm(&source, None, "Synthetic court filing").await;
        let lawyer = participate_as_lawyer(&source, project.id).await;
        let state = portal::test_support::app_state(source.clone()).await;
        let app = portal::api::routes().with_state(ApiState {
            jev: None,
            application_store: source.clone(),
            email: state.email.clone(),
            bootstrap_owner_email: state.bootstrap_owner_email.clone(),
            bootstrap_company: "Synthetic Firm".into(),
            questionnaire_runtime: state.questionnaire_runtime.clone(),
            storage: state.storage.clone(),
            workflow_runtime: state.workflow_runtime.clone(),
            assets_storage: state.assets_storage.clone(),
            forms_registry: state.forms_registry.clone(),
            signature_provider: state.signature_provider.clone(),
            contract_reviewer: state.contract_reviewer.clone(),
            integration_providers: state.integration_providers.clone(),
            billing_provider: state.billing_provider.clone(),
            canonical_base_url: None,
        });
        let session = portal::SessionData {
            person_id: Some(lawyer.id),
            ..portal::SessionData::fresh("synthetic-docket-lawyer", Role::Lawyer)
        };
        let case_number = "SAMPLE-42";
        let case = store::cases::ensure_case(
            &source,
            &store::cases::NewCase {
                project_id: project.id,
                caption: "Synthetic case",
                forum: None,
                jurisdiction: None,
                docket_number: Some(case_number),
                judge: None,
                posture: "unknown",
            },
        )
        .await
        .unwrap();

        let bytes = pdf::render("Case SAMPLE-42 Document 17 Filed 12/04/26 Page 1 of 1").unwrap();
        let conformed = store::documents::ingest_bytes(
            &source,
            &state.storage,
            &IngestArgs {
                project_id: project.id,
                source: "upload",
                filename: "2026.12.04_synthetic-filing.pdf",
                kind: "filing",
                content_type: "application/pdf",
                description: None,
                visibility: store::documents::visibility::CLIENT,
                secondary_storage_key: None,
            },
            &bytes,
        )
        .await
        .unwrap();
        let body = |transaction_id: &str, case_number: &str| {
            json!({
                "transaction_id": transaction_id,
                "status": "accepted",
                "case_number": case_number,
                "court": "Synthetic Court",
                "filed_on": "2026-12-04",
                "conformed_document_id": conformed.asset_id,
            })
        };
        let url = format!("/app/api/projects/{}/efilings", project.id);
        let (status, result) =
            project_request(&app, &session, &url, "POST", body("bad", "OTHER-42")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["docket"]["outcome"], "needs_review");
        let (status, result) =
            project_request(&app, &session, &url, "POST", body("same", case_number)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(result["docket"]["outcome"], "linked");
        assert_eq!(result["docket"]["number_pending"], false);
        let (_, replay) =
            project_request(&app, &session, &url, "POST", body("same", case_number)).await;
        assert_eq!(replay["docket"]["entry_id"], result["docket"]["entry_id"]);
        let entries = store::cases::docket(&source, case.id).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].entry_number.as_deref(), Some("17"));
        assert_eq!(entries[0].document_asset_id, Some(conformed.asset_id));
        assert_eq!(entries[0].stamp_case_number.as_deref(), Some(case_number));
    })
    .await;
}
