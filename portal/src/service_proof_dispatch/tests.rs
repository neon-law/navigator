use super::*;
use axum::{body::Body, http::Request as HttpRequest, Router};
use base64::Engine as _;
use serde_json::{json, Value};
use sqlx::ConnectOptions;
use store::persons::{NewPerson, Person, Role};
use tower::ServiceExt;
use wiremock::{
    matchers::{body_json, header, method, path},
    Mock, MockServer, ResponseTemplate,
};

async fn person(db: &ApplicationStore, name: &str, email: &str, role: Role) -> Person {
    store::persons::create(db, &NewPerson::with_role(name, email, role))
        .await
        .unwrap()
}

async fn request(
    app: &Router,
    actor: &Person,
    pg: &store::postgres::PostgresDb,
    path: &str,
    body: Option<Value>,
) -> (StatusCode, String) {
    let response = app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .uri(path)
                .method(if body.is_some() { "POST" } else { "GET" })
                .header("host", "www.neonlaw.com")
                .header("content-type", "application/json")
                .header(
                    "authorization",
                    crate::test_support::bearer_header_with_person(actor.role, actor.id),
                )
                .extension(pg.clone())
                .body(body.map_or_else(Body::empty, |value| Body::from(value.to_string())))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (status, String::from_utf8(bytes.to_vec()).unwrap())
}

async fn record_service(
    db: &ApplicationStore,
    pg: &store::postgres::PostgresDb,
    project: Uuid,
    (recipient, declarant, method, served_on): (&str, &str, &str, &str),
) {
    let document = Uuid::now_v7();
    sqlx::query("INSERT INTO asset (id,project_id,kind,storage_key,content_type,byte_size,sha256_hex) VALUES ($1,$2,'filing',$3,'application/pdf',$4,$5)")
        .bind(document).bind(project).bind(format!("synthetic/{document}"))
        .bind(i64::try_from(method.len()).unwrap()).bind(store::documents::sha256_hex(method.as_bytes()))
        .execute(pg.pool()).await.unwrap();
    store::project_service::create(
        db,
        &store::project_service::NewService {
            project_id: project,
            document_id: document,
            recipient: recipient.into(),
            method: method.into(),
            served_on: served_on.into(),
            address: "Synthetic delivery point".into(),
            declarant: declarant.into(),
            ..Default::default()
        },
    )
    .await
    .unwrap();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scenario {
    Sent,
    ChangedPdf,
    Uncertain,
}

impl Scenario {
    fn expected(self) -> (u64, StatusCode, &'static str) {
        match self {
            Self::Sent => (1, StatusCode::OK, "sent"),
            Self::ChangedPdf => (0, StatusCode::CONFLICT, "created"),
            Self::Uncertain => (1, StatusCode::SERVICE_UNAVAILABLE, "dispatch_uncertain"),
        }
    }
}

async fn mock_provider(
    server: &MockServer,
    account: Uuid,
    envelope: Uuid,
    signer: &Person,
    pdf: Vec<u8>,
    scenario: Scenario,
) {
    // An approval that loses the race also locks and reads the envelope.
    let approvals = if scenario == Scenario::Sent { 2 } else { 1 };
    let collection = format!("/v2.1/accounts/{account}/envelopes");
    let route = format!("{collection}/{envelope}");
    let placed = |label, y| {
        json!({
            "tabLabel":label,"documentId":"1","pageNumber":"1",
            "xPosition":"100","yPosition":y,
        })
    };
    let mut date_signed = placed("signed", "150");
    date_signed["required"] = json!("true");
    let mut mailing_date = placed("mailing-date", "200");
    mailing_date["required"] = json!("true");
    mailing_date["locked"] = json!("false");
    let recipients = json!({"signers":[{
        "recipientId":"1","routingOrder":"1","status":"created",
        "name":signer.name,"email":signer.email,
        "tabs":{
            "signHereTabs":[placed("signature","100")],
            "dateSignedTabs":[date_signed],
            "textTabs":[mailing_date]
        }
    }]});
    Mock::given(method("POST"))
        .and(path(&collection))
        .respond_with(
            ResponseTemplate::new(201)
                .set_body_json(json!({"status":"created","envelopeId":envelope})),
        )
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{route}/recipients")))
        .respond_with(ResponseTemplate::new(200).set_body_json(recipients))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(&route))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status":"created","envelopeId":envelope,
            "envelopeDocuments":[{"name":"synthetic-mailing-proof.pdf"}]
        })))
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("{route}/documents/1")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(pdf))
        .expect(approvals)
        .mount(server)
        .await;
    let lock = format!("{route}/lock");
    Mock::given(method("POST"))
        .and(path(&lock))
        .respond_with(
            ResponseTemplate::new(201).set_body_json(json!({"lockToken":"synthetic-lock"})),
        )
        .expect(approvals)
        .mount(server)
        .await;
    Mock::given(method("PUT"))
        .and(path(&route))
        .and(header(
            "X-DocuSign-Edit",
            r#"{"lockToken":"synthetic-lock"}"#,
        ))
        .and(body_json(json!({"status":"sent"})))
        .respond_with(ResponseTemplate::new(200).set_body_json(if scenario == Scenario::Uncertain {
            json!({"envelopeId": envelope, "errorDetails": {"errorCode": "SYNTHETIC_UNCERTAIN"}})
        } else {
            json!({"envelopeId": envelope})
        }))
        .expect(scenario.expected().0)
        .mount(server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(lock))
        .and(header(
            "X-DocuSign-Edit",
            r#"{"lockToken":"synthetic-lock"}"#,
        ))
        .respond_with(ResponseTemplate::new(200))
        .expect(approvals)
        .mount(server)
        .await;
}

/// Dioxus renders on its own executor. Give it the same database as the
/// HTTP and MCP fixtures through the normal application environment.
async fn mounted(name: &str, scenario: Scenario) {
    const CHILD: &str = "NAVIGATOR_SYNTHETIC_SERVICE_PROOF_CHILD";
    if std::env::var_os(CHILD).is_some() {
        exercise(scenario).await;
        return;
    }
    store::test_support::with_required_postgres(async {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let database: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(pg.pool())
            .await
            .unwrap();
        let test = format!("service_proof_dispatch::tests::{name}");
        let status = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &test, "--nocapture"])
            .env(CHILD, "1")
            .env("NAVIGATOR_POSTGRES_HOST", "127.0.0.1")
            .env(
                "NAVIGATOR_POSTGRES_PORT",
                store::test_support::postgres_test_port().to_string(),
            )
            .env("NAVIGATOR_POSTGRES_DATABASE", database)
            .env("NAVIGATOR_POSTGRES_USER", "postgres")
            .env("NAVIGATOR_POSTGRES_PASSWORD", "synthetic")
            .env("NAVIGATOR_POSTGRES_SSLMODE", "disable")
            .status()
            .await
            .unwrap();
        assert!(status.success(), "{test}");
    })
    .await;
}

#[tokio::test]
async fn service_proof_dispatch_replays_once_and_feeds_web_cli_and_mcp() {
    mounted(
        "service_proof_dispatch_replays_once_and_feeds_web_cli_and_mcp",
        Scenario::Sent,
    )
    .await;
}

#[tokio::test]
async fn a_changed_provider_pdf_requires_another_review() {
    mounted(
        "a_changed_provider_pdf_requires_another_review",
        Scenario::ChangedPdf,
    )
    .await;
}

#[tokio::test]
async fn an_uncertain_dispatch_is_held_across_replay() {
    mounted(
        "an_uncertain_dispatch_is_held_across_replay",
        Scenario::Uncertain,
    )
    .await;
}

/// The workflow checks the lawyer, the review, and the account again when it
/// runs, so nothing that changed after the click reaches DocuSign.
async fn refuse_before_release(
    db: &ApplicationStore,
    pg: &store::postgres::PostgresDb,
    provider: &dyn SignatureProvider,
    reviewed: &Request,
    unrelated: &Person,
    server: &MockServer,
) {
    let refusal = async |provider: &dyn SignatureProvider, request: &Request| {
        run(db, provider, request).await.unwrap_err().to_string()
    };
    let outsider = Request {
        lawyer: unrelated.id,
        ..reviewed.clone()
    };
    let unavailable = Refusal::Unavailable.to_string();
    assert_eq!(refusal(provider, &outsider).await, unavailable);
    let stale = Request {
        review_digest: "synthetic-earlier-review".into(),
        ..reviewed.clone()
    };
    assert_eq!(
        refusal(provider, &stale).await,
        Refusal::Changed.to_string()
    );
    let other_account = crate::docusign_completion::tests::RecoveryConnection {
        firm: Uuid::now_v7(),
        account: Uuid::now_v7(),
        shared_with: None,
        provider: crate::signature::DocuSignSignatureProvider::new(
            server.uri(),
            Uuid::now_v7().to_string(),
            "synthetic-token",
            "sender@example.test",
            "Example Sender",
        ),
    };
    assert_eq!(refusal(&other_account, reviewed).await, unavailable);
    for (change, restore, expected) in [
        (
            "UPDATE person_firm_role SET membership='clerk' WHERE person_id=$1",
            "UPDATE person_firm_role SET membership='lawyer' WHERE person_id=$1",
            Refusal::Unavailable,
        ),
        (
            "UPDATE project_envelope SET evidence=jsonb_set(evidence,'{status}','\"voided\"') WHERE $1::uuid IS NOT NULL",
            "UPDATE project_envelope SET evidence=jsonb_set(evidence,'{status}','\"created\"') WHERE $1::uuid IS NOT NULL",
            Refusal::Changed,
        ),
    ] {
        let apply = async |sql| {
            sqlx::query(sql)
                .bind(reviewed.lawyer)
                .execute(pg.pool())
                .await
                .unwrap()
        };
        assert_ne!(apply(change).await.rows_affected(), 0, "{change}");
        assert_eq!(refusal(provider, reviewed).await, expected.to_string());
        apply(restore).await;
    }
}

/// Two approvals race for one proof; the one that finds it claimed sends nothing.
async fn refuse_a_claimed_proof(
    pg: &store::postgres::PostgresDb,
    provider: &Arc<dyn SignatureProvider>,
    reviewed: &Request,
) {
    let refused = store::faulty_postgres::refused_after_interleaving(
        pg,
        "jsonb_build_object('serviceProofApproval'",
        "UPDATE project_envelope SET evidence=evidence || '{\"serviceProofApproval\": {}}'",
        &mut |db, _| {
            let (provider, reviewed) = (provider.clone(), reviewed.clone());
            Box::pin(async move {
                matches!(
                    run(&db, provider.as_ref(), &reviewed).await,
                    Err(Refusal::Reconcile)
                )
            })
        },
    )
    .await;
    assert!(refused);
    sqlx::query("UPDATE project_envelope SET evidence=evidence - 'serviceProofApproval'")
        .execute(pg.pool())
        .await
        .unwrap();
}

#[test]
fn a_proof_the_lawyer_cannot_reach_is_not_found() {
    let answer = super::refusal(&Refusal::Unavailable);
    assert_eq!(answer.status(), StatusCode::NOT_FOUND);
}

#[allow(clippy::too_many_lines)] // The surfaces read the same workflow run and envelope.
async fn exercise(scenario: Scenario) {
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let db = ApplicationStore::from(pg.clone());
    let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "neon").await;
    let project =
        store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic service workflow")
            .await;
    let lawyer = person(&db, "Example Lawyer", "lawyer@example.test", Role::Lawyer).await;
    let unrelated = person(
        &db,
        "Another Example Lawyer",
        "other-lawyer@example.test",
        Role::Lawyer,
    )
    .await;
    let mailer = person(&db, "Example Mailer", "mailer@example.test", Role::Client).await;
    store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO person_firm_role(person_id, firm_id, membership) VALUES ($1,$2,'lawyer')",
    )
    .bind(lawyer.id)
    .bind(firm)
    .execute(pg.pool())
    .await
    .unwrap();

    // The process server’s signed vendor affidavit is already available.
    // The simulated mailing requires a signature from its actual declarant.
    record_service(
        &db,
        &pg,
        project.id,
        (
            "Example Recipient A",
            "Example Server",
            "personal",
            "2026-06-12",
        ),
    )
    .await;
    record_service(
        &db,
        &pg,
        project.id,
        (
            "Example Recipient B",
            &mailer.name,
            "certified_mail",
            "2026-06-16",
        ),
    )
    .await;
    let mut state = crate::test_support::app_state(db.clone()).await;
    let affidavit = Uuid::now_v7();
    let affidavit_key = format!("synthetic/{affidavit}");
    let affidavit_pdf = pdf::render("Simulated vendor affidavit for Example Recipient A. Personal delivery on June 12, 2026. /s/ Example Server").unwrap();
    sqlx::query("INSERT INTO asset (id,project_id,kind,filename,storage_key,content_type,byte_size,sha256_hex) VALUES ($1,$2,'filing','synthetic-vendor-affidavit.pdf',$3,'application/pdf',$4,$5)")
        .bind(affidavit).bind(project.id).bind(&affidavit_key).bind(i64::try_from(affidavit_pdf.len()).unwrap())
        .bind(store::documents::sha256_hex(&affidavit_pdf)).execute(pg.pool()).await.unwrap();
    state
        .storage
        .put(&affidavit_key, &affidavit_pdf, "application/pdf")
        .await
        .unwrap();

    let server = MockServer::start().await;
    let account = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    let pdf =
        pdf::render("Synthetic declaration of mailing to Example Recipient B. Deposit on June 16, 2026. This fixture is never filed.").unwrap();
    let provider_pdf = if scenario == Scenario::ChangedPdf {
        pdf::render("Synthetic replacement proof.").unwrap()
    } else {
        pdf.clone()
    };
    mock_provider(&server, account, envelope, &mailer, provider_pdf, scenario).await;
    let provider: Arc<dyn SignatureProvider> =
        Arc::new(crate::docusign_completion::tests::RecoveryConnection {
            firm,
            account,
            shared_with: None,
            provider: crate::signature::DocuSignSignatureProvider::new(
                server.uri(),
                account.to_string(),
                "synthetic-token",
                &mailer.email,
                &mailer.name,
            ),
        });
    state.signature_provider = provider.clone();
    state.policy = crate::policy::PolicyClient::embedded().unwrap();
    let url = pg.pool().connect_options().to_url_lossy();
    let detached = crate::router(state.clone());
    let executor = dbos::DBOS::new(workflows::dbos_engine::config(
        url.as_str(),
        "synthetic-service-proof",
    ));
    let workflow = register(&executor, db.clone(), provider.clone()).unwrap();
    executor.launch().await.unwrap();
    let app = crate::router(state).layer(Extension(workflow));
    let (status, services) = request(
        &app,
        &lawyer,
        &pg,
        &format!("/app/api/projects/{}/service", project.id),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{services}");
    let services: Value = serde_json::from_str(&services).unwrap();
    assert!(services
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["method"] == "personal"));
    assert!(services
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["method"] == "certified_mail"));
    let digest = store::documents::sha256_hex(&pdf);
    let (status, body) = request(&app, &lawyer, &pg, "/app/api/envelopes", Some(json!({
        "project_id":project.id,"filing":true,"service_proof":true,
        "subject":"Synthetic mailing proof","document_name":"synthetic-mailing-proof.pdf",
        "document_base64":base64::engine::general_purpose::STANDARD.encode(pdf),
        "signers":[{"name":mailer.name,"email":mailer.email,"role":"declarant"}],
        "tabs":[{"role":"declarant","field":"signature","label":"signature","page":1,"x":100,"y":100}],
        "fields":[
            {"role":"declarant","kind":"date_signed","label":"signed","position":{"page":1,"x":100,"y":150}},
            {"role":"declarant","kind":"text","label":"mailing-date","position":{"page":1,"x":100,"y":200}}
        ],
        "reviewed_form":{"court_profile":"synthetic","form_id":"DEMO-PROOF","revision":"1","sha256":digest}
    }))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let draft: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(draft["fieldsVerified"], true);
    assert!(draft["senderViewUrl"].is_null());
    let approval = json!({"review_digest":draft["reviewDigest"]});
    let lookup = format!("/app/api/projects/{}/envelopes/{envelope}", project.id);
    let dispatch = format!("{lookup}/approve-service-proof");
    assert_eq!(
        request(&app, &unrelated, &pg, &dispatch, Some(approval.clone()))
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        request(
            &app,
            &lawyer,
            &pg,
            &dispatch,
            Some(json!({"review_digest":"changed"}))
        )
        .await
        .0,
        StatusCode::CONFLICT
    );
    // Without an executor nothing can release the proof.
    let (status, output) =
        request(&detached, &lawyer, &pg, &dispatch, Some(approval.clone())).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{output}");
    // An executor that never started cannot say what became of the proof.
    let stopped = dbos::DBOS::new(workflows::dbos_engine::config(
        url.as_str(),
        "synthetic-stopped-proof",
    ));
    let idle = register(&stopped, db.clone(), provider.clone()).unwrap();
    let idle = detached.clone().layer(Extension(idle));
    let (status, output) = request(&idle, &lawyer, &pg, &dispatch, Some(approval.clone())).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{output}");
    let reviewed = Request {
        project: project.id,
        envelope,
        review_digest: draft["reviewDigest"].as_str().unwrap().into(),
        lawyer: lawyer.id,
    };
    refuse_before_release(&db, &pg, provider.as_ref(), &reviewed, &unrelated, &server).await;
    if scenario == Scenario::Sent {
        refuse_a_claimed_proof(&pg, &provider, &reviewed).await;
    }
    assert_eq!(
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.method.as_str() == "PUT")
            .count(),
        0
    );

    let (writes, expected_response, expected_status) = scenario.expected();
    for _ in 0..2 {
        let (status, output) = request(&app, &lawyer, &pg, &dispatch, Some(approval.clone())).await;
        assert_eq!(status, expected_response, "{output}");
    }
    assert_eq!(
        server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|r| r.method.as_str() == "PUT")
            .count(),
        usize::try_from(writes).unwrap()
    );
    if scenario == Scenario::Sent {
        let steps = executor
            .list_workflow_steps(&format!("service-proof/{}/{envelope}", project.id))
            .await
            .unwrap();
        let effect = steps
            .iter()
            .filter(|step| step.step_name == "dispatch-reviewed-service-proof")
            .collect::<Vec<_>>();
        assert_eq!(effect.len(), 1);
        assert!(effect[0].error.is_none());
        let late =
            serde_json::from_value(json!({"envelopeId":envelope,"status":"created"})).unwrap();
        project_envelopes::observe(&pg, firm, account, project.id, chrono::Utc::now(), &late)
            .await
            .unwrap();
        let released = run(&db, provider.as_ref(), &reviewed).await;
        assert!(matches!(released, Err(Refusal::Reconcile)));
    }
    let (status, output) = request(&app, &lawyer, &pg, &lookup, None).await;
    assert_eq!(status, StatusCode::OK, "{output}");
    let cli: Value = serde_json::from_str(&output).unwrap();
    assert_eq!(cli["status"], expected_status);
    if scenario == Scenario::ChangedPdf {
        assert!(cli["approval"].is_null());
    } else {
        assert_eq!(cli["approval"]["lawyer_id"], json!(lawyer.id));
    }
    assert_eq!(cli["review"]["pdf_sha256"], digest);

    let mcp = mcp::tools::project_status::call(
        &db,
        &mcp::tools::ReadScope::Membership {
            person_id: lawyer.id,
            role: lawyer.role,
        },
        &json!({"project_id":project.id}),
    )
    .await
    .unwrap();
    assert_eq!(mcp["structuredContent"]["service_proofs"], json!([cli]));
    let (status, html) = request(
        &app,
        &lawyer,
        &pg,
        &format!("/app/projects/{}/documents", project.code),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{html}");
    assert!(
        html.contains(&envelope.to_string()) && html.contains(&format!("— {expected_status}")),
        "{html}"
    );
    executor.shutdown().await;
    server.verify().await;
}
