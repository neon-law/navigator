//! Exercise the authenticated Navigator route against a local `DocuSign` HTTP server.
use super::{json, Fixture};
use axum::http::StatusCode;
use portal::signature::{
    CompletedDocuments, DocuSignSignatureProvider, RecipientView, SendMode, SignatureError,
    SignatureManifest, SignatureProvider, SignatureRequestId,
};
use serde_json::json;
use std::sync::Arc;
use store::{application_store::ApplicationStore, persons::Role};
use uuid::Uuid;
use wiremock::{
    matchers::{body_json, header, method, path},
    Mock, MockServer, ResponseTemplate,
};

/// Stand in for the Firm's credential resolver. The resolved adapter uses real HTTP.
struct FixtureConnection(DocuSignSignatureProvider);

#[async_trait::async_trait]
impl SignatureProvider for FixtureConnection {
    async fn for_project(
        &self,
        _: &ApplicationStore,
        _: Uuid,
    ) -> Result<Option<DocuSignSignatureProvider>, SignatureError> {
        Ok(Some(self.0.clone()))
    }
    async fn for_firm(
        &self,
        _: &ApplicationStore,
        _: Uuid,
    ) -> Result<Option<DocuSignSignatureProvider>, SignatureError> {
        Ok(Some(self.0.clone()))
    }
    async fn send_for_signature(
        &self,
        _: Uuid,
        _: &[u8],
        _: &SignatureManifest,
        _: SendMode,
    ) -> Result<SignatureRequestId, SignatureError> {
        panic!("a lookup must not prepare or send")
    }
    async fn dispatch_prepared(&self, _: &SignatureRequestId) -> Result<(), SignatureError> {
        panic!("a lookup must not dispatch a draft")
    }
    async fn create_recipient_view(
        &self,
        _: &SignatureRequestId,
        _: &RecipientView,
    ) -> Result<String, SignatureError> {
        panic!("a lookup must not start a signing ceremony")
    }
    async fn create_sender_view(
        &self,
        _: &SignatureRequestId,
        _: &str,
    ) -> Result<String, SignatureError> {
        panic!("a lookup must not start a sender session")
    }
    async fn fetch_completed_documents(
        &self,
        _: &SignatureRequestId,
    ) -> Result<CompletedDocuments, SignatureError> {
        panic!("a lookup must not file documents")
    }
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // one fixture walks the delivered, voided, and participant outcomes
async fn reads_a_delivered_then_voided_envelope_only_on_the_signers_project() {
    let http = MockServer::start().await;
    let account = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    let provider = DocuSignSignatureProvider::new(
        http.uri(),
        account.to_string(),
        "local-test",
        "firm@example.com",
        "Test Firm",
    );
    let Some(fx) = Fixture::new(Some(Arc::new(FixtureConnection(provider)))).await else {
        return;
    };
    let route = format!("/app/api/projects/{}/envelopes/{envelope}", fx.project);
    assert_eq!(
        fx.get(&route, Some(Role::Lawyer), Some(fx.lawyer))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(http.received_requests().await.unwrap().is_empty());
    fx.participate().await;
    let pool = fx.pg.pool();
    let firm = Uuid::now_v7();
    let signer = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO firm(id,name,slug,status) VALUES($1,'Test Firm','test-firm','active')",
    )
    .bind(firm)
    .execute(pool)
    .await
    .unwrap();
    fx.assign_project_firm(firm).await;
    sqlx::query("INSERT INTO person(id,name,email,role) VALUES($1,'Test Signer','client@example.com','client')").bind(signer).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation,is_client_dri) VALUES($1,$2,'client',true)").bind(signer).bind(fx.project).execute(pool).await.unwrap();

    let base = format!("/v2.1/accounts/{account}/envelopes/{envelope}");
    let documents = json!([{"name":"synthetic-onboarding__letter.pdf"}]);
    Mock::given(method("GET"))
        .and(path(base.clone()))
        .and(header("authorization", "Bearer local-test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "envelopeId": envelope, "status": "delivered", "envelopeDocuments": documents
        })))
        .with_priority(1)
        .up_to_n_times(1)
        .expect(1)
        .mount(&http)
        .await;
    for (suffix, body) in [
        (
            "",
            json!({"envelopeId":envelope,"status":"voided","voidedDateTime":"2026-01-02T04:05:06Z",
            "voidedReason":"Withdrawn by sender","envelopeDocuments":documents}),
        ),
        (
            "/recipients",
            json!({"signers":[{"name":"Test Signer","email":"client@example.com","status":"completed","routingOrder":"1"}]}),
        ),
        ("/custom_fields", json!({"textCustomFields":[]})),
        ("/documents", json!({"envelopeDocuments":documents})),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{base}{suffix}")))
            .and(header("authorization", "Bearer local-test"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(if suffix.is_empty() { 3 } else { 4 })
            .mount(&http)
            .await;
    }
    for expected in ["delivered", "voided"] {
        let response = fx.get(&route, Some(Role::Lawyer), Some(fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let body = json(response).await;
        assert_eq!(body["envelopeId"], envelope.to_string());
        assert_eq!(body["status"], expected);
        assert_eq!(body["signers"][0]["status"], "completed");
        assert_eq!(body["envelopeDocuments"], documents);
        assert_eq!(body["signers"][0]["routingOrder"], "1");
    }
    let voided = json(fx.get(&route, Some(Role::Lawyer), Some(fx.lawyer)).await).await;
    assert_eq!(voided["status"], "voided");
    assert_eq!(voided["voidedDateTime"], "2026-01-02T04:05:06Z");
    assert_eq!(voided["voidedReason"], "Withdrawn by sender");
    sqlx::query(
        "UPDATE person_project_role SET is_client_dri=false WHERE project_id=$1 AND person_id=$2",
    )
    .bind(fx.project)
    .bind(signer)
    .execute(pool)
    .await
    .unwrap();
    assert_eq!(
        fx.get(&route, Some(Role::Lawyer), Some(fx.lawyer))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    let writes: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM signature)+(SELECT count(*) FROM project_envelope)+(SELECT count(*) FROM asset)+(SELECT count(*) FROM notation)")
        .fetch_one(pool).await.unwrap();
    assert_eq!(writes, 0);
    assert_eq!(http.received_requests().await.unwrap().len(), 16);
}

/// The recorded-envelope refresh reports a declined then voided envelope with
/// the provider's own times and reasons, and stores the same evidence on the
/// Project — a withdrawn document must never read as one still out for
/// signature.
#[tokio::test]
#[allow(clippy::too_many_lines)] // the declined and voided refreshes share one fixture
async fn the_refresh_reports_and_stores_a_declined_then_voided_envelope_with_times_and_reasons() {
    let http = MockServer::start().await;
    let account = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    let provider = DocuSignSignatureProvider::new(
        http.uri(),
        account.to_string(),
        "local-test",
        "firm@example.com",
        "Test Firm",
    );
    let Some(fx) = Fixture::new(Some(Arc::new(FixtureConnection(provider)))).await else {
        return;
    };
    let pool = fx.pg.pool();
    let firm = Uuid::now_v7();
    fx.participate().await;
    sqlx::query(
        "INSERT INTO firm(id,name,slug,status) VALUES($1,'Test Firm','test-firm','active')",
    )
    .bind(firm)
    .execute(pool)
    .await
    .unwrap();
    fx.assign_project_firm(firm).await;
    assert!(store::project_envelopes::record_packet_draft(
        &fx.pg, firm, account, fx.project, envelope, false
    )
    .await
    .unwrap());

    let base = format!("/v2.1/accounts/{account}/envelopes/{envelope}");
    let declined = json!({"envelopeId":envelope,"status":"declined","declinedDateTime":"2026-01-02T03:04:05Z"});
    let voided = json!({"envelopeId":envelope,"status":"voided","voidedDateTime":"2026-01-02T04:05:06Z","voidedReason":"Withdrawn by sender"});
    Mock::given(method("GET"))
        .and(path(base.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(declined))
        .with_priority(1)
        .up_to_n_times(1)
        .mount(&http)
        .await;
    Mock::given(method("GET"))
        .and(path(base.clone()))
        .respond_with(ResponseTemplate::new(200).set_body_json(voided))
        .mount(&http)
        .await;
    for (suffix, body) in [
        (
            "/recipients",
            json!({"signers":[{"name":"Test Signer","email":"client@example.com","status":"declined",
            "declinedDateTime":"2026-01-02T03:04:05Z","declinedReason":"Refused the terms","routingOrder":"1"}]}),
        ),
        ("/custom_fields", json!({"textCustomFields":[]})),
        ("/documents", json!({"envelopeDocuments":[]})),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{base}{suffix}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&http)
            .await;
    }

    let refresh = || async {
        let response = fx
            .post(
                &format!("/app/api/projects/{}/envelopes/refresh", fx.project),
                fx.lawyer,
                json!({}),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        json(response).await
    };

    let body = refresh().await;
    let entry = &body["envelopes"][0]["envelope"];
    assert_eq!(entry["status"], "declined");
    assert_eq!(entry["declinedDateTime"], "2026-01-02T03:04:05Z");
    assert_eq!(
        entry["signers"][0]["declinedDateTime"],
        "2026-01-02T03:04:05Z"
    );
    assert_eq!(entry["signers"][0]["declinedReason"], "Refused the terms");
    let stored = serde_json::to_value(
        &store::project_envelopes::for_project(&fx.pg, fx.project)
            .await
            .unwrap()[0],
    )
    .unwrap();
    assert_eq!(stored["status"], "declined");
    assert_eq!(stored["declinedDateTime"], "2026-01-02T03:04:05Z");

    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    let body = refresh().await;
    let entry = &body["envelopes"][0]["envelope"];
    assert_eq!(entry["status"], "voided");
    assert_eq!(entry["voidedDateTime"], "2026-01-02T04:05:06Z");
    assert_eq!(entry["voidedReason"], "Withdrawn by sender");
    let stored = serde_json::to_value(
        &store::project_envelopes::for_project(&fx.pg, fx.project)
            .await
            .unwrap()[0],
    )
    .unwrap();
    assert_eq!(stored["status"], "voided");
    assert_eq!(stored["voidedDateTime"], "2026-01-02T04:05:06Z");
    assert_eq!(stored["voidedReason"], "Withdrawn by sender");
}

/// LAW-501: a Firm lawyer reads an envelope no Project records — one sent
/// from the DocuSign web app — by its ID, and learns which Project it
/// matches or why none, with nothing written.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one Firm fixture walks every read and void outcome
async fn a_firm_lawyer_reads_an_unrecorded_envelope_by_id_and_learns_its_match() {
    let http = MockServer::start().await;
    let account = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    let unknown = Uuid::now_v7();
    let provider = DocuSignSignatureProvider::new(
        http.uri(),
        account.to_string(),
        "local-test",
        "firm@example.com",
        "Test Firm",
    );
    let Some(fx) = Fixture::new(Some(Arc::new(FixtureConnection(provider)))).await else {
        return;
    };
    let route = format!("/app/api/envelopes/{envelope}");
    let as_lawyer = || fx.get(&route, Some(Role::Lawyer), Some(fx.lawyer));

    // No Firm membership: no account to read, and DocuSign is never called.
    let response = as_lawyer().await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(json(response).await["error"], "docusign_not_configured");
    assert!(http.received_requests().await.unwrap().is_empty());

    let pool = fx.pg.pool();
    let firm = Uuid::now_v7();
    let signer = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO firm(id,name,slug,status) VALUES($1,'Test Firm','test-firm','active')",
    )
    .bind(firm)
    .execute(pool)
    .await
    .unwrap();
    fx.assign_project_firm(firm).await;
    sqlx::query(
        "INSERT INTO person_firm_role(person_id,firm_id,membership) VALUES($1,$2,'lawyer')",
    )
    .bind(fx.lawyer)
    .bind(firm)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person(id,name,email,role) VALUES($1,'Test Signer','client@example.com','client')").bind(signer).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation,is_client_dri) VALUES($1,$2,'client',true)").bind(signer).bind(fx.project).execute(pool).await.unwrap();

    let base = format!("/v2.1/accounts/{account}/envelopes/{envelope}");
    for (suffix, body) in [
        ("", json!({"envelopeId":envelope,"status":"completed"})),
        (
            "/recipients",
            json!({"signers":[{"name":"Test Signer","email":"client@example.com","status":"completed","routingOrder":"1"}]}),
        ),
        ("/custom_fields", json!({"textCustomFields":[]})),
        (
            "/documents",
            json!({"envelopeDocuments":[{"name":"substitution.pdf"}]}),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{base}{suffix}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&http)
            .await;
    }
    Mock::given(method("GET"))
        .and(path(format!(
            "/v2.1/accounts/{account}/envelopes/{unknown}"
        )))
        .respond_with(
            ResponseTemplate::new(404)
                .set_body_json(json!({"errorCode":"ENVELOPE_DOES_NOT_EXIST"})),
        )
        .mount(&http)
        .await;

    // An envelope naming people on a matter is visible to its participants.
    assert_eq!(as_lawyer().await.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        post_json(&fx, format!("{route}/void"), json!({"reason": "Declined"}))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    fx.participate().await;
    let response = as_lawyer().await;
    assert_eq!(response.status(), StatusCode::OK);
    let body = json(response).await;
    assert_eq!(body["status"], "completed");
    assert_eq!(body["signers"][0]["status"], "completed");
    assert_eq!(body["navigator"]["recorded"], false);
    assert_eq!(body["navigator"]["project"], fx_code(&fx).await);
    assert_eq!(body["navigator"]["reason"], serde_json::Value::Null);

    // The client is no longer the designated signer: the reason says so.
    sqlx::query(
        "UPDATE person_project_role SET is_client_dri=false WHERE project_id=$1 AND person_id=$2",
    )
    .bind(fx.project)
    .bind(signer)
    .execute(pool)
    .await
    .unwrap();
    let body = json(as_lawyer().await).await;
    assert_eq!(body["navigator"]["project"], serde_json::Value::Null);
    assert_eq!(body["navigator"]["reason"], "no_project_match");

    // An ID outside the Firm's account answers with DocuSign's reason.
    let response = fx
        .get(
            &format!("/app/api/envelopes/{unknown}"),
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    let body = json(response).await;
    assert_eq!(body["error"], "envelope_not_found");
    assert!(body["message"].as_str().unwrap().contains("404"), "{body}");

    // A client never reaches the read.
    let response = fx.get(&route, Some(Role::Client), Some(signer)).await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);

    // LAW-430: void refuses a completed envelope and an empty reason, voids
    // one out for signature, and deletes a held draft.
    let void = |id: Uuid, reason: &str| {
        post_json(
            &fx,
            format!("/app/api/envelopes/{id}/void"),
            json!({"reason": reason}),
        )
    };
    let response = void(envelope, "Declined").await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(json(response).await["error"], "envelope_closed");
    assert_eq!(
        void(envelope, "  ").await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (sent, draft) = (Uuid::now_v7(), Uuid::now_v7());
    let partial_signers = json!({"signers": [
        {"name":"Synthetic Client","email":"client@example.com","status":"completed","routingOrder":"1",
         "signedDateTime":"2026-01-02T03:00:00Z"},
        {"name":"Synthetic Lawyer","email":"firm@example.com","status":"sent","routingOrder":"2"}
    ]});
    let recorded: portal::signature::ExternalEnvelope = serde_json::from_value(json!({
        "envelopeId": sent, "status": "sent", "signers": partial_signers["signers"]
    }))
    .unwrap();
    store::project_envelopes::observe(
        &fx.pg,
        firm,
        account,
        fx.project,
        chrono::Utc::now(),
        &recorded,
    )
    .await
    .unwrap();
    for (id, status) in [(sent, "sent"), (draft, "created")] {
        let base = format!("/v2.1/accounts/{account}/envelopes/{id}");
        Mock::given(method("GET"))
            .and(path(base.clone()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"envelopeId":id,"status":status})),
            )
            .with_priority(1)
            .up_to_n_times(1)
            .mount(&http)
            .await;
        for (suffix, body) in [
            (
                "recipients",
                if id == sent {
                    partial_signers.clone()
                } else {
                    json!({"signers": []})
                },
            ),
            ("custom_fields", json!({"textCustomFields": []})),
            ("documents", json!({"envelopeDocuments": []})),
        ] {
            Mock::given(method("GET"))
                .and(path(format!("{base}/{suffix}")))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&http)
                .await;
        }
    }
    Mock::given(method("GET"))
        .and(path(format!("/v2.1/accounts/{account}/envelopes/{sent}")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"envelopeId":sent,"status":"sent"})),
        )
        .expect(1)
        .mount(&http)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("/v2.1/accounts/{account}/envelopes/{sent}")))
        .and(body_json(
            json!({"status":"voided","voidedReason":"Pitch declined"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"envelopeId":sent})))
        .expect(1)
        .mount(&http)
        .await;
    Mock::given(method("PUT"))
        .and(path(format!("/v2.1/accounts/{account}/folders/recyclebin")))
        .and(body_json(json!({"envelopeIds":[draft]})))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
        .expect(1)
        .mount(&http)
        .await;
    let response = void(sent, "Pitch declined").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["status"], "voided");
    let envelopes = store::project_envelopes::for_project(&fx.pg, fx.project)
        .await
        .unwrap();
    let voided = &envelopes[0];
    assert_eq!(voided.status, "voided");
    assert_eq!(voided.voided_reason.as_deref(), Some("Pitch declined"));
    assert_eq!(voided.signers, recorded.signers);
    let status = fx
        .get(
            &format!("/app/api/projects/{}/status", fx.project),
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await;
    assert_eq!(status.status(), StatusCode::OK);
    let status = json(status).await;
    let entries = status["envelopes"].as_array().unwrap();
    let stored = entries
        .iter()
        .find(|entry| entry["envelope"]["envelopeId"] == sent.to_string())
        .unwrap();
    assert_eq!(stored["envelope"]["status"], "voided");
    assert_eq!(stored["envelope"]["signers"][0]["status"], "completed");

    // An acknowledged void remains terminal if a repeated provider read is stale.
    let replay = void(sent, "Pitch declined").await;
    assert_eq!(replay.status(), StatusCode::OK);
    assert_eq!(json(replay).await["status"], "voided");
    let response = void(draft, "Stale render").await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["status"], "deleted");

    let writes: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM signature)+(SELECT count(*) FROM asset)+(SELECT count(*) FROM notation)")
        .fetch_one(pool).await.unwrap();
    assert_eq!(writes, 0);
    // A stale background observation cannot erase the acknowledged void.
    store::project_envelopes::observe(
        &fx.pg,
        firm,
        account,
        fx.project,
        chrono::Utc::now(),
        &recorded,
    )
    .await
    .unwrap();
    assert_eq!(
        store::project_envelopes::for_project(&fx.pg, fx.project)
            .await
            .unwrap(),
        envelopes
    );

    // A bare envelope ID also records the result when its provider evidence
    // resolves the authorized Project without a previous Project Envelope.
    sqlx::query(
        "UPDATE person_project_role SET is_client_dri=true WHERE project_id=$1 AND person_id=$2",
    )
    .bind(fx.project)
    .bind(signer)
    .execute(pool)
    .await
    .unwrap();
    let unrecorded_envelope = Uuid::now_v7();
    let base = format!("/v2.1/accounts/{account}/envelopes/{unrecorded_envelope}");
    for (suffix, body) in [
        (
            "",
            json!({"envelopeId":unrecorded_envelope,"status":"sent"}),
        ),
        ("/recipients", partial_signers),
        ("/custom_fields", json!({"textCustomFields":[]})),
        (
            "/documents",
            json!({"envelopeDocuments":[{"name":"substitution.pdf"}]}),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{base}{suffix}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&http)
            .await;
    }
    Mock::given(method("PUT"))
        .and(path(base))
        .and(body_json(
            json!({"status":"voided","voidedReason":"Pitch declined"}),
        ))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"envelopeId":unrecorded_envelope})),
        )
        .expect(1)
        .mount(&http)
        .await;
    assert_eq!(
        void(unrecorded_envelope, "Pitch declined").await.status(),
        StatusCode::OK
    );
    let saved = store::project_envelopes::for_project(&fx.pg, fx.project)
        .await
        .unwrap();
    assert_eq!(saved.len(), 2);
    assert!(
        saved
            .iter()
            .any(|envelope| envelope.envelope_id == unrecorded_envelope
                && envelope.status == "voided")
    );
}

/// A Signature Packet's draft lands in the Firm account unsent, with each
/// field at the absolute page and position the packet reported; a field off
/// the packet's pages is refused before DocuSign is called.
async fn mount_unsent_packet(http: &MockServer, envelopes: &str, envelope: Uuid) {
    Mock::given(method("POST"))
        .and(path(envelopes))
        .and(wiremock::matchers::body_partial_json(json!({
            "status": "created",
            "recipients": {"signers": [{"email":"pat@example.com","routingOrder":"1","tabs":{"signHereTabs":[
                {"documentId":"1","pageNumber":"1","xPosition":"72","yPosition":"300","tabLabel":"nlsig-manager-signature-1"}
            ]}}]},
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(json!({"envelopeId":envelope,"status":"created"})))
        .expect(2)
        .mount(http)
        .await;
    Mock::given(method("POST"))
        .and(path(format!("{envelopes}/{envelope}/views/sender")))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(json!({"url":"https://docusign.example/sender"})),
        )
        .expect(2)
        .mount(http)
        .await;
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // One mounted draft sequence checks scope, Project binding, and provider placement.
async fn a_signature_packet_draft_is_created_unsent_at_its_reported_positions() {
    use base64::Engine as _;
    let http = MockServer::start().await;
    let account = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    let provider = DocuSignSignatureProvider::new(
        http.uri(),
        account.to_string(),
        "local-test",
        "firm@example.com",
        "Test Firm",
    );
    let Some(fx) = Fixture::new(Some(Arc::new(FixtureConnection(provider)))).await else {
        return;
    };
    let pdf = pdf::render("One page.").unwrap();
    let packet = |page: usize| {
        json!({
            "subject": "Documents for signature",
            "document_name": "packet.pdf",
            "document_base64": base64::engine::general_purpose::STANDARD.encode(&pdf),
            "signers": [{"role":"manager","name":"Pat Sample","email":"pat@example.com","routing_order":1}],
            "tabs": [{"role":"manager","field":"signature","label":"nlsig-manager-signature-1","page":page,"x":72,"y":300}],
        })
    };
    let route = || "/app/api/envelopes".to_owned();
    let mut unbound_filing = packet(1);
    unbound_filing["filing"] = json!(true);
    let refused = post_json(&fx, route(), unbound_filing).await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json(refused).await["error"], "filing_project_required");
    let response = post_json(&fx, route(), packet(1)).await;
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);

    let firm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO firm(id,name,slug,status) VALUES($1,'Test Firm','test-firm','active')",
    )
    .bind(firm)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO person_firm_role(person_id,firm_id,membership) VALUES($1,$2,'lawyer')",
    )
    .bind(fx.lawyer)
    .bind(firm)
    .execute(fx.pg.pool())
    .await
    .unwrap();

    let response = post_json(&fx, route(), packet(2)).await;
    assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(json(response).await["error"], "invalid_packet");
    assert!(http.received_requests().await.unwrap().is_empty());

    fx.participate().await;
    fx.assign_project_firm(firm).await;
    sqlx::query(
        "INSERT INTO person(name,email,role) VALUES('Pat Sample','pat@example.com','client')",
    )
    .execute(fx.pg.pool())
    .await
    .unwrap();

    let envelopes = format!("/v2.1/accounts/{account}/envelopes");
    mount_unsent_packet(&http, &envelopes, envelope).await;
    let response = post_json(&fx, route(), packet(1)).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let body = json(response).await;
    assert_eq!(body["envelopeId"], envelope.to_string());
    assert_eq!(body["status"], "created");
    assert_eq!(body["senderViewUrl"], "https://docusign.example/sender");
    let mut bound = packet(1);
    bound["project_id"] = json!(fx.project);
    bound["filing"] = json!(true);
    bound["signers"][0]["name"] = json!("Unverified input");
    let bound = post_json(&fx, route(), bound).await;
    assert_eq!(bound.status(), StatusCode::CREATED, "{}", json(bound).await);
    assert_eq!(
        store::project_envelopes::packet_binding(&fx.pg, firm, account, envelope)
            .await
            .unwrap(),
        Some(store::project_envelopes::PacketBinding {
            project_id: fx.project,
            filing: true,
            kind: None,
            retainer: None,
        }),
    );
    assert_eq!(
        store::project_envelopes::for_project(&fx.pg, fx.project)
            .await
            .unwrap()[0]
            .status,
        "created"
    );
    let captured = http
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() == envelopes)
        .last()
        .unwrap();
    let posted: serde_json::Value = serde_json::from_slice(&captured.body).unwrap();
    assert_eq!(posted["recipients"]["signers"][0]["name"], "Pat Sample");
    assert!(posted.get("filing").is_none());
    let sends = http
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.method.as_str() == "PUT")
        .count();
    assert_eq!(sends, 0, "a draft is never dispatched");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Each response belongs to one retainer and provider fixture.
async fn a_filed_retainer_can_be_audited_and_adopted_without_sending_or_new_revisions() {
    use base64::Engine as _;
    let http = MockServer::start().await;
    let account = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    let provider = DocuSignSignatureProvider::new(
        http.uri(),
        account.to_string(),
        "local-test",
        "firm@example.test",
        "Test Firm",
    );
    let Some(fx) = Fixture::new(Some(Arc::new(FixtureConnection(provider)))).await else {
        return;
    };
    fx.participate().await;
    let firm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO firm(id,name,slug,status) VALUES($1,'Test Firm','test-firm','active')",
    )
    .bind(firm)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    fx.assign_project_firm(firm).await;
    sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation,is_client_dri) VALUES($1,$2,'client',true)")
        .bind(fx.client).bind(fx.project).execute(fx.pg.pool()).await.unwrap();
    let signed = pdf::render("Synthetic executed engagement").unwrap();
    let cert = pdf::render("Synthetic completion certificate").unwrap();
    let filename = "2026.11.02_engagement-letter_signed.pdf";
    let upload = fx.upload(json!({
        "filename":filename, "kind":"onboarding", "content_type":"application/pdf",
        "visibility":"internal", "slug":filename, "content_base64":base64::engine::general_purpose::STANDARD.encode(&signed),
    })).await;
    let status = upload.status();
    let upload = json(upload).await;
    assert_eq!(status, StatusCode::CREATED, "{upload}");
    let asset = upload["current_version"]["asset_id"].as_str().unwrap();
    let endpoint = format!(
        "/app/api/projects/{}/documents/{asset}/reconcile-retainer",
        fx.project
    );
    let prefix = format!("/v2.1/accounts/{account}/envelopes/{envelope}");
    let documents = json!([{"name":"Engagement Agreement.pdf"}]);
    for (suffix, response) in [
        (
            "",
            json!({"envelopeId":envelope,"status":"completed",
            "completedDateTime":"2026-11-02T18:00:00-07:00","envelopeDocuments":documents}),
        ),
        (
            "/recipients",
            json!({"signers":[{"name":"Synthetic Client", "email":"fixture-client@example.test",
            "status":"completed", "signedDateTime":"2026-11-02T18:00:00-07:00"}]}),
        ),
        (
            "/custom_fields",
            json!({"textCustomFields":[{"name":"project_code","value":"synthetic-onboarding"}]}),
        ),
        ("/documents", json!({"envelopeDocuments":documents})),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{prefix}{suffix}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .mount(&http)
            .await;
    }
    let digest = store::assets::sha256_hex(&signed);
    for (suffix, bytes) in [("combined", signed), ("certificate", cert)] {
        Mock::given(method("GET"))
            .and(path(format!("{prefix}/documents/{suffix}")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes))
            .mount(&http)
            .await;
    }
    for apply in [false, true, true] {
        let response = fx
            .post(
                &endpoint,
                fx.lawyer,
                json!({
                    "slug":filename,"sha256":digest,"envelope_id":envelope,"apply":apply,
                }),
            )
            .await;
        let status = response.status();
        let response = json(response).await;
        assert_eq!(status, StatusCode::OK, "{response}");
        assert_eq!(response["execution_verified"], apply);
        assert_eq!(response["status"], if apply { "active" } else { "pitch" });
        assert_eq!(response["asset_id"], asset);
    }
    assert_eq!(fx.status().await["status"], "active");
    assert_eq!(
        store::onboarding::revisions(&fx.pg, fx.project, filename)
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(http
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method.as_str() == "GET"));
}

/// Mount one envelope's reads: `status` for the first `first` reads of the
/// envelope itself, then `later` for every read after.
async fn mount_adoptable(
    http: &MockServer,
    account: Uuid,
    envelope: Uuid,
    first: (&str, u64),
    later: &str,
) {
    let prefix = format!("/v2.1/accounts/{account}/envelopes/{envelope}");
    Mock::given(method("GET"))
        .and(path(prefix.clone()))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({"envelopeId":envelope,"status":first.0})),
        )
        .with_priority(1)
        .up_to_n_times(first.1)
        .mount(http)
        .await;
    Mock::given(method("GET"))
        .and(path(prefix.clone()))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(json!({"envelopeId":envelope,"status":later})),
        )
        .mount(http)
        .await;
    for (suffix, body) in [
        (
            "/recipients",
            json!({"signers":[
                {"name":"Synthetic Client","email":"fixture-client@example.test","status":"sent","routingOrder":"1"},
                {"name":"Synthetic Lawyer","email":"firm@example.test","status":"sent","routingOrder":"2"}
            ]}),
        ),
        ("/custom_fields", json!({"textCustomFields":[]})),
        (
            "/documents",
            json!({"envelopeDocuments":[{"name":"Onboarding.pdf"}]}),
        ),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("{prefix}{suffix}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .with_priority(2)
            .mount(http)
            .await;
    }
}

/// LAW-530: an onboarding Notation whose envelope was deleted in DocuSign,
/// or voided through Navigator, adopts its replacement envelope; the void is
/// recorded on the Notation, and a Notation with an envelope out is not
/// superseded until that envelope is voided.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one Notation walks every replacement step
async fn a_replacement_envelope_is_adopted_after_a_delete_or_void() {
    let http = MockServer::start().await;
    let account = Uuid::now_v7();
    let provider = DocuSignSignatureProvider::new(
        http.uri(),
        account.to_string(),
        "local-test",
        "firm@example.test",
        "Synthetic Signing Lawyer",
    );
    let Some(fx) = Fixture::new(Some(Arc::new(FixtureConnection(provider)))).await else {
        return;
    };
    let pool = fx.pg.pool();
    fx.participate().await;
    let firm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO firm(id,name,slug,status) VALUES($1,'Test Firm','test-firm','active')",
    )
    .bind(firm)
    .execute(pool)
    .await
    .unwrap();
    fx.assign_project_firm(firm).await;
    sqlx::query(
        "INSERT INTO person_firm_role(person_id,firm_id,membership) VALUES($1,$2,'lawyer')",
    )
    .bind(fx.lawyer)
    .bind(firm)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation,is_client_dri) VALUES($1,$2,'client',true)")
        .bind(fx.client).bind(fx.project).execute(pool).await.unwrap();

    let source = include_str!("../../../templates/notations/neon_law/onboarding__letter.md");
    let adopt = |envelope: Uuid| {
        post_json(
            &fx,
            format!("/app/api/projects/{}/envelope-adoptions", fx.project),
            json!({"envelope_id":envelope,"template_code":"onboarding__letter",
                   "source":source,"commit_sha":"a".repeat(40)}),
        )
    };
    let notation_of = |envelope: Uuid| async move {
        sqlx::query_scalar::<_, Uuid>("SELECT notation_id FROM signature WHERE provider_id=$1")
            .bind(envelope.to_string())
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let state_of = |envelope: Uuid| async move {
        sqlx::query_scalar::<_, String>("SELECT state FROM signature WHERE provider_id=$1")
            .bind(envelope.to_string())
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let superseded = |notation: Uuid| async move {
        sqlx::query_scalar::<_, bool>("SELECT superseded_at IS NOT NULL FROM notation WHERE id=$1")
            .bind(notation)
            .fetch_one(pool)
            .await
            .unwrap()
    };

    // A linked alias is not the verified signing mailbox and an unrelated
    // recipient cannot countersign for the Firm.
    sqlx::query(
        "INSERT INTO person_mailbox(id, person_id) VALUES ('former-signer@example.test', $1)",
    )
    .bind(fx.client)
    .execute(pool)
    .await
    .unwrap();
    let mismatched = Uuid::now_v7();
    mount_adoptable(&http, account, mismatched, ("sent", 2), "sent").await;
    Mock::given(method("GET"))
        .and(path(format!("/v2.1/accounts/{account}/envelopes/{mismatched}/recipients")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"signers": [
            {"name":"Synthetic Client","email":"former-signer@example.test","status":"sent","routingOrder":"1"},
            {"name":"Synthetic Other","email":"wrong-firm@example.test","status":"sent","routingOrder":"2"}
        ]})))
        .with_priority(1)
        .mount(&http)
        .await;
    let refusal = adopt(mismatched).await;
    assert_eq!(refusal.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let refusal = json(refusal).await;
    assert_eq!(refusal["error"], "envelope_signer_mismatch");
    assert_eq!(refusal["mismatches"], json!(["client", "firm"]));
    assert!(http
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method.as_str() == "GET"));
    let writes: i64 = sqlx::query_scalar("SELECT (SELECT count(*) FROM signature) + (SELECT count(*) FROM notation) + (SELECT count(*) FROM project_envelope)")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(writes, 0);

    // The first envelope is adopted, then its draft is deleted in DocuSign.
    let (first, second, third) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    mount_adoptable(&http, account, first, ("sent", 2), "deleted").await;
    let response = adopt(first).await;
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "{}", json(response).await);
    let notation = notation_of(first).await;

    // A replacement sent from DocuSign lands on the same Notation.
    mount_adoptable(&http, account, second, ("sent", 3), "sent").await;
    let response = adopt(second).await;
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "{}", json(response).await);
    assert_eq!(notation_of(second).await, notation);
    assert_eq!(state_of(first).await, "voided");
    assert_eq!(state_of(second).await, "requested");
    assert!(!superseded(notation).await);

    // An envelope out for signature holds the Notation.
    let supersede = || {
        post_json(
            &fx,
            format!("/app/api/notations/{notation}/supersession"),
            json!({}),
        )
    };
    let response = supersede().await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(json(response).await["error"], "envelope_open");

    // Voiding through Navigator records the void on the Notation.
    Mock::given(method("PUT"))
        .and(path(format!("/v2.1/accounts/{account}/envelopes/{second}")))
        .and(body_json(
            json!({"status":"voided","voidedReason":"Stale render"}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"envelopeId":second})))
        .expect(1)
        .mount(&http)
        .await;
    let response = post_json(
        &fx,
        format!("/app/api/envelopes/{second}/void"),
        json!({"reason":"Stale render"}),
    )
    .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(state_of(second).await, "voided");
    assert!(
        superseded(notation).await,
        "a voided onboarding frees the matter"
    );

    // A replacement for the voided envelope reinstates the same Notation.
    mount_adoptable(&http, account, third, ("sent", 2), "sent").await;
    let response = adopt(third).await;
    let status = response.status();
    assert_eq!(status, StatusCode::OK, "{}", json(response).await);
    assert_eq!(notation_of(third).await, notation);
    assert!(!superseded(notation).await);
    assert_eq!(supersede().await.status(), StatusCode::CONFLICT);

    // A later address correction does not erase the provider's recorded signers.
    sqlx::query("UPDATE person SET email='new-client@example.test' WHERE id=$1")
        .bind(fx.client)
        .execute(pool)
        .await
        .unwrap();
    let route = format!("/app/api/projects/{}/envelopes/{third}", fx.project);
    let response = fx.get(&route, Some(Role::Lawyer), Some(fx.lawyer)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        json(response).await["signers"][0]["email"],
        "fixture-client@example.test"
    );
}

async fn post_json(
    fx: &Fixture,
    route: String,
    body: serde_json::Value,
) -> axum::response::Response {
    use tower::ServiceExt as _;
    let mut session = portal::session::SessionData::fresh("synthetic", Role::Lawyer);
    session.person_id = Some(fx.lawyer);
    let token = portal::SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);
    let request = axum::http::Request::post(route)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(axum::body::Body::from(body.to_string()))
        .unwrap();
    store::postgres::PostgresDb::with_test_db(fx.pg.clone(), fx.app.clone().oneshot(request))
        .await
        .unwrap()
}

async fn fx_code(fx: &Fixture) -> String {
    sqlx::query_scalar("SELECT code FROM project WHERE id=$1")
        .bind(fx.project)
        .fetch_one(fx.pg.pool())
        .await
        .unwrap()
}
