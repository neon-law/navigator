#[path = "docket_api/document_index.rs"]
mod document_index;

use axum::body::{to_bytes, Body};
use axum::http::{header, Request, StatusCode};
use axum::Router;
use portal::api::ApiState;
use serde_json::{json, Value};
use store::documents::IngestArgs;
use store::persons::{NewPerson, Role};
use store::test_support::{seed_project_on_firm, with_postgres};
use tower::ServiceExt;

fn docket_api(state: &portal::AppState) -> Router {
    portal::api::routes().with_state(ApiState {
        jev: None,
        application_store: state.application_store.clone(),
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
    })
}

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
        let app = docket_api(&state);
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
#[allow(clippy::too_many_lines)]
async fn an_accepted_copy_links_only_the_matching_case_and_keeps_one_docket_entry() {
    with_postgres(async {
        let source = store::test_support::uninitialized_store();
        let project = seed_project_on_firm(&source, None, "Synthetic court filing").await;
        let lawyer = participate_as_lawyer(&source, project.id).await;
        let state = portal::test_support::app_state(source.clone()).await;
        let app = docket_api(&state);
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

        // A second stamped copy of entry 17 cannot displace the first.
        let rival = court_copy(
            &state,
            project.id,
            "filing",
            "2026.12.04_rival-filing.pdf",
            "Case SAMPLE-42 Document 17 Filed 12/04/26 Page 1 of 2",
        )
        .await;
        // A copy already linked under another number is not renumbered by its stamp.
        let renumbered = court_copy(
            &state,
            project.id,
            "filing",
            "2026.12.04_renumbered-filing.pdf",
            "Case SAMPLE-42 Document 19 Filed 12/04/26 Page 1 of 1",
        )
        .await;
        store::cases::ensure_entry(
            &source,
            &store::cases::NewDocketEntry {
                case_id: case.id,
                entry_number: Some("18"),
                kind: store::cases::EntryKind::Other,
                title: "Synthetic order",
                party: None,
                filed_or_served_on: Some("2026-12-04"),
                scheduled_on: None,
                supersedes: None,
                document_asset_id: Some(renumbered),
                notation_id: None,
            },
        )
        .await
        .unwrap();
        // A stored object that no longer matches its recorded revision proves nothing.
        let altered = court_copy(
            &state,
            project.id,
            "filing",
            "2026.12.04_altered-filing.pdf",
            "Case SAMPLE-42 Document 20 Filed 12/04/26 Page 1 of 1",
        )
        .await;
        let stored = store::assets::find_by_id(&source, altered)
            .await
            .unwrap()
            .unwrap();
        state
            .storage
            .put(&stored.storage_key, b"%PDF-altered", "application/pdf")
            .await
            .unwrap();
        for (transaction, copy, reason) in [
            ("rival", json!(rival), "another copy already occupies"),
            ("renumbered", json!(renumbered), "court stamp differs"),
            (
                "altered",
                json!(altered),
                "does not match its stored revision",
            ),
        ] {
            let mut report = body(transaction, case_number);
            report["conformed_document_id"] = copy;
            let (status, result) = project_request(&app, &session, &url, "POST", report).await;
            assert_eq!(status, StatusCode::OK, "{transaction}: {result}");
            assert_eq!(result["docket"]["outcome"], "needs_review", "{result}");
            let named = result["docket"]["reason"].as_str().unwrap();
            assert!(named.contains(reason), "{result}");
        }
        assert_eq!(
            store::cases::docket(&source, case.id).await.unwrap().len(),
            2
        );
    })
    .await;
}

async fn court_copy(
    state: &portal::AppState,
    project: uuid::Uuid,
    kind: &str,
    filename: &str,
    text: &str,
) -> uuid::Uuid {
    file_copy(state, project, kind, filename, &pdf::render(text).unwrap()).await
}

async fn file_copy(
    state: &portal::AppState,
    project: uuid::Uuid,
    kind: &str,
    filename: &str,
    bytes: &[u8],
) -> uuid::Uuid {
    store::documents::ingest_bytes(
        &state.application_store,
        &state.storage,
        &IngestArgs {
            project_id: project,
            source: "upload",
            filename,
            kind,
            content_type: "application/pdf",
            description: None,
            visibility: store::documents::visibility::INTERNAL,
            secondary_storage_key: None,
        },
        bytes,
    )
    .await
    .unwrap()
    .asset_id
}

async fn assert_unverified_copies_stay_under_review(
    app: &Router,
    session: &portal::SessionData,
    url: &str,
    base: &Value,
    wrong_kind: uuid::Uuid,
    wrong_case: uuid::Uuid,
) {
    for (transaction, field, value, reason) in [
        (
            "missing-copy",
            "conformed_document_id",
            Value::Null,
            "pair the stamped copy",
        ),
        (
            "received-order",
            "needs_entered_order",
            json!(true),
            "obtain the entered order",
        ),
        (
            "wrong-court",
            "court",
            json!("Another Synthetic Court"),
            "different court",
        ),
        (
            "wrong-kind",
            "conformed_document_id",
            json!(wrong_kind),
            "not an active filing PDF",
        ),
        (
            "wrong-case",
            "conformed_document_id",
            json!(wrong_case),
            "does not identify the recorded case",
        ),
    ] {
        let mut body = base.clone();
        body["transaction_id"] = json!(transaction);
        body[field] = value;
        let (status, result) = project_request(app, session, url, "POST", body).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["docket"]["outcome"], "needs_review");
        assert!(
            result["docket"]["reason"]
                .as_str()
                .unwrap()
                .contains(reason),
            "{result}"
        );
    }
}

#[tokio::test]
async fn accepted_copy_waits_for_verified_evidence_and_links_an_unnumbered_filing_once() {
    with_postgres(async {
        let source = store::test_support::uninitialized_store();
        let project = seed_project_on_firm(&source, None, "Synthetic unnumbered filing").await;
        let lawyer = participate_as_lawyer(&source, project.id).await;
        let state = portal::test_support::app_state(source.clone()).await;
        let app = docket_api(&state);
        let session = portal::SessionData {
            person_id: Some(lawyer.id),
            ..portal::SessionData::fresh("synthetic-docket-lawyer", Role::Lawyer)
        };
        let case_number = "SAMPLE-52";
        let court = "Synthetic Filing Court";
        let case = store::cases::ensure_case(
            &source,
            &store::cases::NewCase {
                project_id: project.id,
                caption: "Synthetic unnumbered case",
                forum: Some(court),
                jurisdiction: None,
                docket_number: Some(case_number),
                judge: None,
                posture: "unknown",
            },
        )
        .await
        .unwrap();
        let good = court_copy(
            &state,
            project.id,
            "filing",
            "2026.12.04_unnumbered.pdf",
            "Court filing for case SAMPLE-52",
        )
        .await;
        let wrong_kind = court_copy(
            &state,
            project.id,
            "letter",
            "2026.12.04_private.pdf",
            "Private synthetic correspondence for case SAMPLE-52",
        )
        .await;
        let wrong_case = court_copy(
            &state,
            project.id,
            "filing",
            "2026.12.04_unrelated.pdf",
            "Court filing for case OTHER-52",
        )
        .await;

        let url = format!("/app/api/projects/{}/efilings", project.id);
        let base = json!({"status":"accepted","case_number":case_number,"court":court,
            "filed_on":"2026-12-04","conformed_document_id":good});
        assert_unverified_copies_stay_under_review(
            &app, &session, &url, &base, wrong_kind, wrong_case,
        )
        .await;
        assert!(store::cases::docket(&source, case.id)
            .await
            .unwrap()
            .is_empty());

        let mut body = base;
        body["transaction_id"] = json!("verified-unnumbered");
        let (status, result) = project_request(&app, &session, &url, "POST", body.clone()).await;
        assert_eq!(status, StatusCode::OK, "{result}");
        assert_eq!(result["docket"]["outcome"], "linked");
        assert_eq!(result["docket"]["number_pending"], true);
        let (status, replay) = project_request(&app, &session, &url, "POST", body).await;
        assert_eq!(status, StatusCode::OK, "{replay}");
        assert_eq!(replay["docket"]["entry_id"], result["docket"]["entry_id"]);
        let entries = store::cases::docket(&source, case.id).await.unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].entry_number.is_none());
        assert_eq!(entries[0].document_asset_id, Some(good));
    })
    .await;
}

async fn participate_as_client(
    source: &store::application_store::ApplicationStore,
    project_id: uuid::Uuid,
    name: &str,
    email: &str,
) -> store::persons::Person {
    let client = store::persons::create(source, &NewPerson::with_role(name, email, Role::Client))
        .await
        .unwrap();
    store::participation::add_participant(
        source,
        &store::participation::AddParticipantCommand {
            project_id,
            person_id: client.id,
            dri: store::participation::DriRequest::Unchanged,
            actor: store::participation::DriActor::System,
        },
    )
    .await
    .unwrap();
    client
}

fn client_sees(documents: &Value, asset_id: uuid::Uuid) -> bool {
    documents.as_array().is_some_and(|rows| {
        rows.iter()
            .any(|row| row["id"] == json!(asset_id) || row["asset_id"] == json!(asset_id))
    })
}

struct SharedFilingFixture {
    source: store::application_store::ApplicationStore,
    state: portal::AppState,
    app: Router,
    project_id: uuid::Uuid,
    lawyer_session: portal::SessionData,
    client_session: portal::SessionData,
    outsider_session: portal::SessionData,
    case_number: &'static str,
    documents: String,
}

async fn shared_filing_fixture() -> SharedFilingFixture {
    let source = store::test_support::uninitialized_store();
    let project = seed_project_on_firm(&source, None, "Synthetic shared filing").await;
    let other = seed_project_on_firm(&source, None, "Synthetic other matter").await;
    let lawyer = participate_as_lawyer(&source, project.id).await;
    let client =
        participate_as_client(&source, project.id, "Example Client", "client@example.test").await;
    let outsider = participate_as_client(
        &source,
        other.id,
        "Other Client",
        "other-client@example.test",
    )
    .await;
    let state = portal::test_support::app_state(source.clone()).await;
    let app = docket_api(&state);
    let case_number = "SAMPLE-42";
    store::cases::ensure_case(
        &source,
        &store::cases::NewCase {
            project_id: project.id,
            caption: "Synthetic shared case",
            forum: None,
            jurisdiction: None,
            docket_number: Some(case_number),
            judge: None,
            posture: "unknown",
        },
    )
    .await
    .unwrap();
    SharedFilingFixture {
        documents: format!("/app/api/projects/{}/documents", project.id),
        source,
        state,
        app,
        project_id: project.id,
        lawyer_session: portal::SessionData {
            person_id: Some(lawyer.id),
            ..portal::SessionData::fresh("synthetic-docket-lawyer", Role::Lawyer)
        },
        client_session: portal::SessionData {
            person_id: Some(client.id),
            ..portal::SessionData::fresh("synthetic-docket-client", Role::Client)
        },
        outsider_session: portal::SessionData {
            person_id: Some(outsider.id),
            ..portal::SessionData::fresh("synthetic-other-client", Role::Client)
        },
        case_number,
    }
}

async fn asset_visibility(
    source: &store::application_store::ApplicationStore,
    asset_id: uuid::Uuid,
) -> String {
    store::assets::find_by_id(source, asset_id)
        .await
        .unwrap()
        .unwrap()
        .visibility
}

async fn client_document_list(fixture: &SharedFilingFixture) -> Value {
    let (status, listed) = project_request(
        &fixture.app,
        &fixture.client_session,
        &fixture.documents,
        "GET",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{listed}");
    listed
}

async fn assert_verified_copy_is_shared(
    fixture: &SharedFilingFixture,
    verified: uuid::Uuid,
    entry: &Value,
) {
    let (_, before) = project_request(
        &fixture.app,
        &fixture.client_session,
        &fixture.documents,
        "GET",
        Value::Null,
    )
    .await;
    assert!(
        !client_sees(&before, verified),
        "an unlinked court copy stays off the client list: {before}"
    );
    let (status, linked) = docket(
        &fixture.app,
        &fixture.lawyer_session,
        fixture.project_id,
        "POST",
        entry.clone(),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{linked}");
    assert_eq!(
        asset_visibility(&fixture.source, verified).await,
        store::documents::visibility::CLIENT
    );
    let visible = client_document_list(fixture).await;
    assert!(
        client_sees(&visible, verified),
        "the assigned client opens the verified filed copy: {visible}"
    );
    let (status, hidden) = project_request(
        &fixture.app,
        &fixture.outsider_session,
        &fixture.documents,
        "GET",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{hidden}");
}

async fn assert_lawyer_withhold_survives_replay(
    fixture: &SharedFilingFixture,
    verified: uuid::Uuid,
    entry: Value,
) {
    let withheld = format!(
        "/app/api/projects/{}/documents/{verified}",
        fixture.project_id
    );
    let (status, restricted) = project_request(
        &fixture.app,
        &fixture.lawyer_session,
        &withheld,
        "PATCH",
        json!({"visibility": "internal"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{restricted}");
    let (status, replay) = docket(
        &fixture.app,
        &fixture.lawyer_session,
        fixture.project_id,
        "POST",
        entry,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{replay}");
    assert_eq!(replay["client_sharing"]["reason"], "already_linked");
    assert_eq!(
        asset_visibility(&fixture.source, verified).await,
        store::documents::visibility::INTERNAL
    );
    let after = client_document_list(fixture).await;
    assert!(
        !client_sees(&after, verified),
        "a restricted filing stays withheld, including from the client list: {after}"
    );
}

async fn assert_unverified_copy_stays_internal(
    fixture: &SharedFilingFixture,
    unverified: uuid::Uuid,
) {
    let mismatch = json!({
        "docket_number": fixture.case_number,
        "entry_number": "18",
        "kind": "motion",
        "title": "Synthetic unverified motion",
        "filed_or_served_on": "2026-12-04",
        "document_id": unverified,
    });
    let (status, pending) = docket(
        &fixture.app,
        &fixture.lawyer_session,
        fixture.project_id,
        "POST",
        mismatch,
    )
    .await;
    assert!(status.is_success(), "{pending}");
    assert_eq!(
        asset_visibility(&fixture.source, unverified).await,
        store::documents::visibility::INTERNAL
    );
    let leftover = client_document_list(fixture).await;
    assert!(
        !client_sees(&leftover, unverified),
        "an unverified upload stays internal: {leftover}"
    );
}

async fn assert_accepted_efiling_is_shared(fixture: &SharedFilingFixture) {
    let accepted = court_copy(
        &fixture.state,
        fixture.project_id,
        "filing",
        "2026.12.05_accepted-filing.pdf",
        "Case SAMPLE-42 Document 19 Filed 12/05/26 Page 1 of 1",
    )
    .await;
    let url = format!("/app/api/projects/{}/efilings", fixture.project_id);
    let (status, result) = project_request(
        &fixture.app,
        &fixture.lawyer_session,
        &url,
        "POST",
        json!({
            "transaction_id": "accepted-internal",
            "status": "accepted",
            "case_number": fixture.case_number,
            "court": "Synthetic Court",
            "filed_on": "2026-12-05",
            "conformed_document_id": accepted,
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{result}");
    assert_eq!(result["docket"]["outcome"], "linked");
    assert_eq!(
        asset_visibility(&fixture.source, accepted).await,
        store::documents::visibility::CLIENT
    );
    let listed = client_document_list(fixture).await;
    assert!(
        client_sees(&listed, accepted),
        "an accepted e-filing copy reaches the assigned client: {listed}"
    );
}

#[tokio::test]
async fn a_verified_court_copy_is_shared_with_the_assigned_client_by_default() {
    with_postgres(async {
        let fixture = shared_filing_fixture().await;
        let verified = court_copy(
            &fixture.state,
            fixture.project_id,
            "filing",
            "2026.12.04_verified-filing.pdf",
            "Case SAMPLE-42 Document 17 Filed 12/04/26 Page 1 of 1",
        )
        .await;
        let unverified = court_copy(
            &fixture.state,
            fixture.project_id,
            "filing",
            "2026.12.04_unverified-filing.pdf",
            "Court filing for case OTHER-42",
        )
        .await;
        let entry = json!({
            "docket_number": fixture.case_number,
            "entry_number": "17",
            "kind": "motion",
            "title": "Synthetic verified motion",
            "filed_or_served_on": "2026-12-04",
            "document_id": verified,
        });
        assert_verified_copy_is_shared(&fixture, verified, &entry).await;
        assert_lawyer_withhold_survives_replay(&fixture, verified, entry).await;
        assert_unverified_copy_stays_internal(&fixture, unverified).await;
        assert_accepted_efiling_is_shared(&fixture).await;
    })
    .await;
}

/// A synthetic scan: one page holding a JPEG, with `overlay` as its only text.
fn scanned_page(overlay: &str) -> Vec<u8> {
    let drawn = format!("q 612 0 0 792 0 0 cm /Im0 Do Q {overlay}");
    format!(
        "%PDF-1.7\n\
         1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n\
         2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n\
         3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> /XObject << /Im0 6 0 R >> >> >>\nendobj\n\
         4 0 obj\n<< /Length {} >>\nstream\n{drawn}\nendstream\nendobj\n\
         5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>\nendobj\n\
         6 0 obj\n<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 \
         /ColorSpace /DeviceGray /Filter /DCTDecode /Length 4 >>\nstream\nzzzz\nendstream\nendobj\n\
         trailer\n<< /Root 1 0 R /Size 7 >>\n%%EOF\n",
        drawn.len()
    )
    .into_bytes()
}

fn overlay(stamp: &str) -> String {
    format!("BT /F1 10 Tf 60 780 Td ({stamp}) Tj ET")
}

/// The stamp of entry `number`, drawn in pieces up the side of the page.
fn sideways_overlay(number: u32) -> String {
    format!(
        "BT /F1 10 Tf 0 1 -1 0 20 60 Tm (Case SAMPLE-42) Tj 0 1 -1 0 20 200 Tm (Doc {number}) Tj \
         0 1 -1 0 20 280 Tm (Filed 12/04/26) Tj ET"
    )
}

/// A stamp drawn over a scan is captured and verified, and every linked copy
/// that stays internal says why.
#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn a_scanned_court_copy_is_shared_only_on_its_own_stamp_and_says_why_not() {
    with_postgres(async {
        let fixture = shared_filing_fixture().await;
        let mut altered =
            scanned_page(&overlay("Case SAMPLE-42 Doc 36 Filed 12/04/26 Page 1 of 1"));
        altered.extend_from_slice(b"<< /OpenAction 1 0 R >>\n%%EOF\n");
        let cases = [
            (
                30,
                "filing",
                scanned_page(&overlay("Case SAMPLE-42 Doc 30 Filed 12/04/26 Page 1 of 1")),
                Some("30"),
                "shared",
                Value::Null,
            ),
            (
                31,
                "filing",
                scanned_page(&sideways_overlay(31)),
                Some("31"),
                "shared",
                Value::Null,
            ),
            (
                32,
                "filing",
                scanned_page(&overlay("Case OTHER-42 Doc 32 Filed 12/04/26 Page 1 of 1")),
                Some("32"),
                "withheld",
                json!("stamp_mismatch"),
            ),
            (
                33,
                "filing",
                scanned_page(&overlay("Case SAMPLE-42 Doc 99 Filed 12/04/26 Page 1 of 1")),
                Some("99"),
                "withheld",
                json!("stamp_mismatch"),
            ),
            (
                34,
                "filing",
                scanned_page(""),
                None,
                "withheld",
                json!("no_stamp_found"),
            ),
            (
                35,
                "letter",
                scanned_page(&overlay("Case SAMPLE-42 Doc 35 Filed 12/04/26 Page 1 of 1")),
                Some("35"),
                "withheld",
                json!("ineligible_document"),
            ),
            (
                36,
                "filing",
                altered,
                None,
                "withheld",
                json!("ineligible_document"),
            ),
        ];
        for (number, kind, bytes, stamped, outcome, reason) in cases {
            let document = file_copy(
                &fixture.state,
                fixture.project_id,
                kind,
                &format!("2026.12.04_scan-{number}.pdf"),
                &bytes,
            )
            .await;
            let entry = json!({
                "docket_number": fixture.case_number,
                "entry_number": number.to_string(),
                "kind": "motion",
                "title": format!("Synthetic scan {number}"),
                "filed_or_served_on": "2026-12-04",
            });
            let (status, pending) = docket(
                &fixture.app,
                &fixture.lawyer_session,
                fixture.project_id,
                "POST",
                entry,
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{pending}");
            assert!(pending.get("client_sharing").is_none(), "{pending}");
            let link = format!(
                "/app/api/projects/{}/docket/{}/link-document",
                fixture.project_id,
                pending["id"].as_str().unwrap()
            );
            let body = json!({ "document_id": document });
            let (status, linked) = project_request(
                &fixture.app,
                &fixture.lawyer_session,
                &link,
                "POST",
                body.clone(),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{linked}");
            assert_eq!(linked["stamp_entry_number"].as_str(), stamped, "{linked}");
            assert_eq!(linked["client_sharing"]["outcome"], outcome, "{linked}");
            assert_eq!(linked["client_sharing"]["reason"], reason, "{linked}");
            let visibility = asset_visibility(&fixture.source, document).await;
            assert_eq!(
                visibility == "client",
                outcome == "shared",
                "{number}: {visibility}"
            );

            if number == 30 {
                assert_eq!(linked["stamp_case_number"], "SAMPLE-42");
                assert_eq!(linked["stamp_filed_on"], "12/04/26");
                let (_, again) =
                    project_request(&fixture.app, &fixture.lawyer_session, &link, "POST", body)
                        .await;
                assert_eq!(
                    again["client_sharing"]["outcome"], "already_shared",
                    "{again}"
                );
            }
        }
    })
    .await;
}

#[tokio::test]
async fn retitling_a_numbered_entry_makes_its_clean_document_name_match() {
    with_postgres(async {
        let fixture = shared_filing_fixture().await;
        let project = fixture.project_id;
        let asset = store::documents::ingest_bytes(
            &fixture.source,
            &fixture.state.storage,
            &IngestArgs {
                project_id: project,
                source: "upload",
                filename: "DKT 0012 - Order on motion.pdf",
                kind: "pleading",
                content_type: "application/pdf",
                description: None,
                visibility: store::documents::visibility::INTERNAL,
                secondary_storage_key: None,
            },
            &pdf::render("Synthetic order").unwrap(),
        )
        .await
        .unwrap();
        let lawyer = &fixture.lawyer_session;
        let document = format!("{}/{}", fixture.documents, asset.asset_id);
        for change in [
            json!({"slug": "DKT 0012 - Order on motion.pdf"}),
            json!({"folder": "Docket Filings"}),
        ] {
            let (status, body) =
                project_request(&fixture.app, lawyer, &document, "PATCH", change).await;
            assert_eq!(status, StatusCode::OK, "{body}");
        }
        let entry = json!({
            "docket_number": fixture.case_number, "entry_number": "12", "kind": "order",
            "title": "Order on [10] motion. (Filed on 12/10/2026)", "document_id": asset.asset_id,
        });
        let (status, row) = docket(&fixture.app, lawyer, project, "POST", entry).await;
        assert_eq!(status, StatusCode::CREATED, "{row}");
        assert_eq!(name_matches(&fixture).await, json!(false));

        let uri = format!(
            "/app/api/projects/{project}/docket/{}",
            row["id"].as_str().unwrap()
        );
        let title = json!({"title": " Order on motion "});
        for (session, expected) in [
            (&fixture.client_session, StatusCode::FORBIDDEN),
            (lawyer, StatusCode::OK),
        ] {
            let (status, body) =
                project_request(&fixture.app, session, &uri, "PATCH", title.clone()).await;
            assert_eq!(status, expected, "{body}");
        }
        assert_eq!(name_matches(&fixture).await, json!(true));

        let (_, read) = docket(&fixture.app, lawyer, project, "GET", Value::Null).await;
        assert_eq!(read["entries"][0]["title"], "Order on motion");
        assert_eq!(read["entries"][0]["entry_number"], "12");
        assert_eq!(
            read["entries"][0]["document_asset_id"],
            json!(asset.asset_id)
        );
    })
    .await;
}

#[tokio::test]
async fn a_retitle_needs_a_title_a_court_number_and_an_entry_on_the_project() {
    with_postgres(async {
        let fixture = shared_filing_fixture().await;
        let project = fixture.project_id;
        let lawyer = &fixture.lawyer_session;
        let mut entry = json!({
            "docket_number": fixture.case_number, "number_pending": true,
            "kind": "notice", "title": "Synthetic pending notice",
        });
        let (_, pending) = docket(&fixture.app, lawyer, project, "POST", entry.clone()).await;
        entry["number_pending"] = json!(false);
        entry["entry_number"] = json!("7");
        let (_, numbered) = docket(&fixture.app, lawyer, project, "POST", entry).await;
        let absent = json!(uuid::Uuid::now_v7());
        for (id, title, expected) in [
            (&pending["id"], "Clean notice", StatusCode::BAD_REQUEST),
            (&numbered["id"], "  ", StatusCode::BAD_REQUEST),
            (&absent, "Clean notice", StatusCode::NOT_FOUND),
        ] {
            let uri = format!(
                "/app/api/projects/{project}/docket/{}",
                id.as_str().unwrap()
            );
            let (status, body) =
                project_request(&fixture.app, lawyer, &uri, "PATCH", json!({"title": title})).await;
            assert_eq!(status, expected, "{body}");
        }
    })
    .await;
}

/// Whether the fixture's one document carries its Docket Entry's DKT name.
async fn name_matches(fixture: &SharedFilingFixture) -> Value {
    let (status, rows) = project_request(
        &fixture.app,
        &fixture.lawyer_session,
        &format!("{}/integrity", fixture.documents),
        "GET",
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{rows}");
    rows["assets"][0]["docket_name_matches"].clone()
}
