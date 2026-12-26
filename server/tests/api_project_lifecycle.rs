#![allow(clippy::doc_markdown)]
//! PostgreSQL-only lifecycle and onboarding API regressions.
use axum::{
    body::Body,
    http::{Request, StatusCode},
    response::Response,
};
use http_body_util::BodyExt;
use portal::{AppState, SessionStore};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use store::{persons::Role, postgres::PostgresDb};
use tower::ServiceExt;
use uuid::Uuid;

#[path = "common/project_envelope_lookup.rs"]
mod project_envelope_lookup;

struct Fixture {
    app: axum::Router,
    pg: PostgresDb,
    project: Uuid,
    lawyer: Uuid,
    owner: Uuid,
    client: Uuid,
}

async fn enroll_fixture_history(pg: &PostgresDb, with_notation: bool) {
    sqlx::query("INSERT INTO mirror_backfill_run(id,batch_size,status,scope,completed_at) VALUES($1,1,'completed','global',now())")
        .bind(Uuid::now_v7()).execute(pg.pool()).await.unwrap();
    for family in store::postgres::history::Family::all() {
        if with_notation || *family != store::postgres::history::Family::Notation {
            store::test_support::seed_postgres_family(pg, *family).await;
        }
    }
}

async fn router(
    provider: Option<std::sync::Arc<dyn portal::signature::SignatureProvider>>,
) -> axum::Router {
    let state = AppState {
        sessions: SessionStore::new(portal::test_support::TEST_SESSION_KEY),
        signature_provider: provider.unwrap_or_else(|| {
            std::sync::Arc::new(portal::signature::FakeSignatureProvider::new())
        }),
        ..portal::test_support::app_state(
            store::application_store::ApplicationStore::uninitialized(),
        )
        .await
    };
    server::neon_router(state, std::path::Path::new(portal::DEFAULT_PUBLIC_DIR))
}

impl Fixture {
    async fn new(
        provider: Option<std::sync::Arc<dyn portal::signature::SignatureProvider>>,
    ) -> Option<Self> {
        Self::with_scope(provider, true).await
    }

    async fn with_scope(
        provider: Option<std::sync::Arc<dyn portal::signature::SignatureProvider>>,
        enrolled: bool,
    ) -> Option<Self> {
        let port = store::test_support::postgres_test_port();
        let options = PgConnectOptions::new()
            .host("127.0.0.1")
            .port(port)
            .username("postgres")
            .password("synthetic")
            .ssl_mode(PgSslMode::Disable);
        let admin = PostgresDb::connect(options.clone().database("smoke"))
            .await
            .unwrap();
        let database = format!("onboarding_test_{}", Uuid::now_v7().simple());
        sqlx::query(sqlx::AssertSqlSafe(format!("CREATE DATABASE {database}")))
            .execute(admin.pool())
            .await
            .unwrap();
        let pg = PostgresDb::connect(options.database(&database))
            .await
            .unwrap();
        sqlx::raw_sql("CREATE EXTENSION IF NOT EXISTS age; LOAD 'age';")
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::raw_sql(store::postgres_schema::canonical_schema())
            .execute(pg.pool())
            .await
            .unwrap();
        enroll_fixture_history(&pg, enrolled).await;
        let jurisdiction = Uuid::now_v7();
        let entity_type = Uuid::now_v7();
        let entity = Uuid::now_v7();
        let project = Uuid::now_v7();
        let lawyer = Uuid::now_v7();
        let owner = Uuid::now_v7();
        let client = Uuid::now_v7();
        sqlx::query("INSERT INTO jurisdiction(id,name) VALUES ($1,'Synthetic Jurisdiction')")
            .bind(jurisdiction)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO entity_type(id,name) VALUES ($1,'Synthetic Entity')")
            .bind(entity_type)
            .execute(pg.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO entity(id,name,entity_type_id,jurisdiction_id) VALUES ($1,'Synthetic Entity',$2,$3)")
            .bind(entity).bind(entity_type).bind(jurisdiction).execute(pg.pool()).await.unwrap();
        sqlx::query(
            "INSERT INTO brand(id,name,brand_key) VALUES ($1,'Synthetic Brand','synthetic')",
        )
        .bind(Uuid::now_v7())
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::query("INSERT INTO project(id,code,name,status,entity_id,brand) VALUES ($1,'synthetic-onboarding','Synthetic Project','open',$2,'synthetic')")
            .bind(project).bind(entity).execute(pg.pool()).await.unwrap();
        sqlx::query("INSERT INTO person(id,name,email,role) VALUES ($1,'Synthetic Lawyer','lawyer@example.com','lawyer'),($2,'Synthetic Owner','owner@example.test','owner'),($3,'Synthetic Client','fixture-client@example.test','client')")
            .bind(lawyer).bind(owner).bind(client).execute(pg.pool()).await.unwrap();
        Some(Self {
            app: router(provider).await,
            pg,
            project,
            lawyer,
            owner,
            client,
        })
    }

    async fn assign_project_firm(&self, firm: Uuid) {
        sqlx::query(
            "WITH assigned AS (
                INSERT INTO firm_brand(firm_id,brand_key)
                SELECT $2,brand FROM project WHERE id=$1 RETURNING firm_id
             ) UPDATE project SET firm_id=assigned.firm_id FROM assigned WHERE project.id=$1",
        )
        .bind(self.project)
        .bind(firm)
        .execute(self.pg.pool())
        .await
        .unwrap();
    }

    async fn get(&self, path: &str, role: Option<Role>, person: Option<Uuid>) -> Response {
        let mut request = Request::builder().uri(path);
        if let Some(role) = role {
            let mut session = portal::session::SessionData::fresh("synthetic", role);
            session.person_id = person;
            let token = SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);
            request = request.header("authorization", format!("Bearer {token}"));
        }
        PostgresDb::with_test_db(
            self.pg.clone(),
            self.app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap()),
        )
        .await
        .unwrap()
    }

    async fn upload(&self, body: serde_json::Value) -> Response {
        self.post(
            &format!("/app/api/projects/{}/documents", self.project),
            self.lawyer,
            body,
        )
        .await
    }

    async fn post(&self, path: &str, lawyer: Uuid, body: serde_json::Value) -> Response {
        self.write("POST", path, lawyer, body).await
    }

    async fn write(
        &self,
        method: &str,
        path: &str,
        lawyer: Uuid,
        body: serde_json::Value,
    ) -> Response {
        let mut session = portal::session::SessionData::fresh("synthetic", Role::Lawyer);
        session.person_id = Some(lawyer);
        let token = SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        PostgresDb::with_test_db(self.pg.clone(), self.app.clone().oneshot(request))
            .await
            .unwrap()
    }

    async fn participate(&self) {
        sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
            .bind(self.lawyer).bind(self.project).execute(self.pg.pool()).await.unwrap();
    }

    async fn add_submitted_plan_claim(
        &self,
        name: &str,
        service: &str,
        today: chrono::NaiveDate,
    ) -> (Uuid, Uuid) {
        use serde_json::json;

        let firm = Uuid::now_v7();
        let plan = Uuid::now_v7();
        let claim = Uuid::now_v7();
        let pool = self.pg.pool();
        sqlx::query("INSERT INTO firm(id,name,status,slug) VALUES ($1,'Synthetic Firm','active','synthetic-firm')")
            .bind(firm).execute(pool).await.unwrap();
        self.assign_project_firm(firm).await;
        sqlx::query("INSERT INTO legal_plan(id,firm_id,name,acceptance_sla_hours,turnaround_sla_days) VALUES ($1,$2,$3,24,7)")
            .bind(plan).bind(firm).bind(name).execute(pool).await.unwrap();
        sqlx::query(
            "UPDATE project SET legal_plan_id=$1, plan_case_number='synthetic-case' WHERE id=$2",
        )
        .bind(plan)
        .bind(self.project)
        .execute(pool)
        .await
        .unwrap();
        sqlx::query("INSERT INTO legal_plan_claim(id,project_id,legal_plan_id,plan_case_number,state) VALUES ($1,$2,$3,'synthetic-case',$4)")
            .bind(claim).bind(self.project).bind(plan)
            .bind(json!({
                "work": {"benefit": "consultation", "service": service, "performed_on": today},
                "stage": "submitted", "submitted_on": today, "net_cents": 0,
                "provider_reference": "synthetic-submission", "receipt_asset_id": Uuid::now_v7()
            }))
            .execute(pool).await.unwrap();
        (firm, claim)
    }

    async fn activate_for_close(&self) {
        let envelope = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO asset(id,project_id,storage_key,content_type,byte_size,sha256_hex,kind,visibility,metadata)
             VALUES ($1,$2,'synthetic','application/pdf',1,'synthetic','onboarding','client',$3)",
        )
        .bind(Uuid::now_v7())
        .bind(self.project)
        .bind(serde_json::json!({
            "docusign_envelope_id": envelope,
            "verified_onboarding_envelope_id": envelope,
        }))
        .execute(self.pg.pool())
        .await
        .unwrap();
    }

    async fn status(&self) -> serde_json::Value {
        let response = self
            .get(
                &format!("/app/api/projects/{}/status", self.project),
                Some(Role::Lawyer),
                Some(self.lawyer),
            )
            .await;
        assert_eq!(response.status(), StatusCode::OK);
        json(response).await
    }
}

async fn json(response: Response) -> serde_json::Value {
    serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes()).unwrap()
}

/// A hand-entered payment.
fn payment(reference: &str, cents: i32) -> store::plan_claims::Event {
    store::plan_claims::Event::Payment {
        reference: reference.into(),
        cents,
        remittance: None,
    }
}

#[tokio::test]
async fn routine_close_waits_for_confirmed_legal_plan_cash() {
    use serde_json::json;
    use store::plan_claims::{Change, Event};

    for (name, service) in [
        ("ARAG", "arag_advice_only"),
        ("LegalEASE", "legal_ease_legal_guard"),
    ] {
        let fx = Fixture::new(None).await.unwrap();
        fx.participate().await;
        let today = chrono::Utc::now().date_naive();
        let (firm, claim) = fx.add_submitted_plan_claim(name, service, today).await;
        fx.activate_for_close().await;

        let path = format!("/app/api/projects/{}/lifecycle", fx.project);
        let completed = || json!({"transition": "close", "reason": "engagement_completed"});
        let receipt = |event| Change {
            claim_id: claim,
            event_id: Uuid::now_v7(),
            occurred_on: today,
            event,
        };
        let record = |event| {
            store::plan_claims::record(
                &fx.pg,
                fx.project,
                firm,
                fx.lawyer,
                "UTC".parse().unwrap(),
                receipt(event),
            )
        };

        let pending = fx.post(&path, fx.lawyer, completed()).await;
        assert_eq!(pending.status(), StatusCode::CONFLICT, "{name}");
        assert!(crate::json(pending).await["message"]
            .as_str()
            .unwrap()
            .contains(&claim.to_string()));

        sqlx::query("DELETE FROM person_project_role WHERE project_id=$1 AND person_id=$2")
            .bind(fx.project)
            .bind(fx.lawyer)
            .execute(fx.pg.pool())
            .await
            .unwrap();
        let unscoped = fx.post(&path, fx.lawyer, completed()).await;
        assert_eq!(unscoped.status(), StatusCode::CONFLICT);
        assert_eq!(
            crate::json(unscoped).await["message"],
            "Legal Plan payment is pending."
        );
        fx.participate().await;

        record(Event::Approval {
            reference: "synthetic-decision".into(),
            cents: 10_000,
        })
        .await
        .unwrap();
        for (event, outstanding) in [
            (None, "$100.00"),
            (Some(payment("synthetic-deposit-a", 4_000)), "$60.00"),
            (
                Some(Event::Reversal {
                    reference: "synthetic-reversal".into(),
                    cents: 4_000,
                }),
                "$100.00",
            ),
        ] {
            if let Some(event) = event {
                record(event).await.unwrap();
            }
            let response = fx.post(&path, fx.lawyer, completed()).await;
            assert_eq!(response.status(), StatusCode::CONFLICT, "{name}");
            let body = crate::json(response).await;
            let message = body["message"].as_str().unwrap();
            assert!(message.contains(&claim.to_string()), "{message}");
            assert!(message.contains(outstanding), "{message}");
            let status = fx.status().await;
            assert_eq!(status["status"], "active");
            assert_eq!(
                status["closeout"]["legal_plan_payment_blockers"],
                json!([message])
            );
        }

        record(payment("synthetic-deposit-b", 10_000))
            .await
            .unwrap();
        for _ in 0..2 {
            let response = fx.post(&path, fx.lawyer, completed()).await;
            assert_eq!(response.status(), StatusCode::OK, "{name}");
            assert_eq!(crate::json(response).await["status"], "closed");
        }
    }
}

#[tokio::test]
async fn routine_close_allows_a_project_without_claims() {
    let fx = Fixture::new(None).await.unwrap();
    fx.participate().await;
    fx.activate_for_close().await;
    let response = fx
        .post(
            &format!("/app/api/projects/{}/lifecycle", fx.project),
            fx.lawyer,
            serde_json::json!({"transition": "close", "reason": "engagement_completed"}),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["status"], "closed");
}

#[tokio::test]
#[allow(clippy::too_many_lines)] // Exercise the complete transaction, including rollback and retry.
async fn closing_a_project_requires_confirmation_and_audits_open_work_once() {
    use serde_json::json;
    use store::tasks::{self, NewProjectTask, TaskOutcome, TaskState};

    let fx = Fixture::new(None).await.unwrap();
    PostgresDb::with_test_db(fx.pg.clone(), async {
        fx.participate().await;
        fx.activate_for_close().await;
        let db = store::test_support::uninitialized_store();
        let input = NewProjectTask {
            title: "Synthetic follow-up".into(),
            body: None,
            assignee_id: Some(fx.lawyer),
            due_on: None,
            filing: None,
        };
        let task = tasks::create(&fx.pg, fx.project, fx.lawyer, &input)
            .await
            .unwrap();
        let deadline = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO project_deadlines
             (id, project_id, title, due_at, authority_kind, authority, source, status,
              calendar_role, category, inserted_at, updated_at)
             VALUES ($1, $2, 'Synthetic court deadline', now(), 'court_order', 'Synthetic order',
                     'lawyer', 'open', 'firm', 'court', now(), now())",
        )
        .bind(deadline)
        .bind(fx.project)
        .execute(fx.pg.pool())
        .await
        .unwrap();
        let path = format!("/app/api/projects/{}/lifecycle", fx.project);
        let mut request = json!({"transition": "close", "reason": "engagement_completed"});
        let refusal = fx.post(&path, fx.lawyer, request.clone()).await;
        assert_eq!(refusal.status(), StatusCode::CONFLICT);
        assert_eq!(json(refusal).await["error"], "close_work_unconfirmed");
        assert_eq!(fx.status().await["status"], "active");
        assert_eq!(
            tasks::find_by_id(&fx.pg, task.id).await.unwrap().state,
            TaskState::Todo
        );
        assert_eq!(
            store::project_deadlines::find(&db, fx.project, deadline)
                .await
                .unwrap()
                .unwrap()
                .status,
            "open"
        );

        request["close_deadlines"] = json!("cancel");
        store::test_support::refuse_writes(&fx.pg, "project_deadlines").await;
        let failed = fx.post(&path, fx.lawyer, request.clone()).await;
        assert_eq!(failed.status(), StatusCode::INTERNAL_SERVER_ERROR);
        store::test_support::accept_writes(&fx.pg, "project_deadlines").await;
        assert_eq!(fx.status().await["status"], "active");
        assert_eq!(
            tasks::find_by_id(&fx.pg, task.id).await.unwrap().state,
            TaskState::Todo
        );

        for _ in 0..2 {
            let closed = fx.post(&path, fx.lawyer, request.clone()).await;
            assert_eq!(closed.status(), StatusCode::OK);
            assert_eq!(json(closed).await["status"], "closed");
        }

        let done = tasks::find_by_id(&fx.pg, task.id).await.unwrap();
        assert_eq!(done.state, TaskState::Done);
        assert_eq!(
            done.resolution.unwrap().outcome,
            TaskOutcome::NoActionNeeded
        );
        let task_events = tasks::list_events(&fx.pg, task.id).await.unwrap();
        assert_eq!(task_events.len(), 2);
        assert_eq!(task_events[1].source.as_deref(), Some("project_close"));
        assert_eq!(task_events[1].actor_person_id, fx.lawyer);
        let cancelled = store::project_deadlines::find(&db, fx.project, deadline)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(cancelled.status, "cancelled");
        let history = store::project_deadlines::history(&db, deadline)
            .await
            .unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[1].source.as_deref(), Some("project_close"));
        assert_eq!(history[1].actor_person_id, Some(fx.lawyer));
        let undo = tasks::undo_done(&fx.pg, task.id, fx.lawyer).await;
        assert!(
            matches!(
                undo,
                Err(tasks::ProjectTaskError::Invalid(
                    "Tasks can only be reopened on an open Project."
                ))
            ),
            "{undo:?}"
        );
        let create = tasks::create(&fx.pg, fx.project, fx.lawyer, &input).await;
        assert!(
            matches!(
                create,
                Err(tasks::ProjectTaskError::Invalid(
                    "Tasks can only be added to an open Project."
                ))
            ),
            "{create:?}"
        );
        assert!(store::project_deadlines::reopen(&db, fx.project, deadline)
            .await
            .is_err());
    })
    .await;
}

#[tokio::test]
async fn postgres_lifecycle_refuses_unenrolled_notation_history() {
    let Some(fx) = Fixture::with_scope(None, false).await else {
        return;
    };
    assert_eq!(
        fx.get(
            "/app/api/project-lifecycle",
            Some(Role::Owner),
            Some(fx.owner)
        )
        .await
        .status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn postgres_lifecycle_read_retains_owner_inventory_and_source_state() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    let path = "/app/api/project-lifecycle";
    assert_eq!(
        fx.get(path, None, None).await.status(),
        StatusCode::UNAUTHORIZED
    );
    for (role, person) in [(Role::Lawyer, fx.lawyer), (Role::Client, fx.client)] {
        assert_eq!(
            fx.get(path, Some(role), Some(person)).await.status(),
            StatusCode::FORBIDDEN
        );
    }
    let rows = json(fx.get(path, Some(Role::Owner), Some(fx.owner)).await).await;
    assert_eq!(rows[0]["status"], "open");
    assert_eq!(rows[0]["lifecycle"], "pitch");
    assert_eq!(rows[0]["source_state"], "not_enabled");
    sqlx::query(
        "UPDATE project SET repository_url='https://forge.example.test/synthetic' WHERE id=$1",
    )
    .bind(fx.project)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    let rows = json(fx.get(path, Some(Role::Owner), Some(fx.owner)).await).await;
    assert_eq!(rows[0]["source_state"], "unknown");
}

#[tokio::test]
async fn readiness_calendar_access_does_not_enroll_the_caller() {
    let Some(fx) = handoff_fixture().await else {
        return;
    };
    sqlx::query(
        "INSERT INTO firm_calendar_settings(firm_id,google_workspace_owner,calendar_provider)
         SELECT firm_id,'calendar-owner@example.test','google' FROM project WHERE id=$1",
    )
    .bind(fx.project)
    .execute(fx.pg.pool())
    .await
    .unwrap();

    sqlx::query(
        "INSERT INTO person_firm_role(person_id,firm_id,membership)
         SELECT $2,firm_id,'lawyer' FROM project WHERE id=$1",
    )
    .bind(fx.project)
    .bind(fx.lawyer)
    .execute(fx.pg.pool())
    .await
    .unwrap();

    let mut session = portal::session::SessionData::fresh("synthetic", Role::Lawyer);
    session.person_id = Some(fx.lawyer);
    session.email = Some("lawyer@example.com".into());
    let token = SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);

    for (path, expected_calendars) in [
        ("/app/api/calendars/access/report", 0),
        ("/app/api/calendars/access", 1),
    ] {
        let request = Request::post(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                serde_json::json!({"project_code": "synthetic-onboarding"}).to_string(),
            ))
            .unwrap();
        let response = PostgresDb::with_test_db(fx.pg.clone(), fx.app.clone().oneshot(request))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let count: i64 =
            sqlx::query_scalar("SELECT count(*) FROM person_calendar WHERE person_id=$1")
                .bind(fx.lawyer)
                .fetch_one(fx.pg.pool())
                .await
                .unwrap();
        assert_eq!(count, expected_calendars);
    }
}

#[tokio::test]
async fn project_status_shows_only_verified_drive_slots_to_the_firm_side() {
    use store::project_folders::{bind, mark_verified, ProjectFolderSlot};

    let Some(fx) = handoff_fixture().await else {
        return;
    };
    sqlx::query(
        "INSERT INTO firm_drive_settings(firm_id,google_drive)
         SELECT firm_id,true FROM project WHERE id=$1",
    )
    .bind(fx.project)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    for (slot, folder_id) in [
        (ProjectFolderSlot::Root, "synthetic-working-root"),
        (
            ProjectFolderSlot::ClientSubmissions,
            "synthetic-client-submissions",
        ),
    ] {
        bind(&fx.pg, fx.project, slot, folder_id, None, None)
            .await
            .unwrap();
    }
    mark_verified(
        &fx.pg,
        fx.project,
        ProjectFolderSlot::Root,
        "synthetic-working-root",
    )
    .await
    .unwrap();
    sqlx::query(
        "UPDATE person_project_role SET is_lawyer_dri=true WHERE project_id=$1 AND person_id=$2",
    )
    .bind(fx.project)
    .bind(fx.lawyer)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    let status = fx.status().await;
    assert_eq!(
        status["drive_folders"],
        serde_json::json!({
            "enabled": true,
            "working_root": "synthetic-working-root",
            "client_submissions": null
        })
    );
    assert_eq!(
        status["lawyer_dris"],
        serde_json::json!(["Synthetic Lawyer"])
    );
    let missing = status["missing"].as_array().unwrap();
    assert!(!missing
        .iter()
        .any(|item| item.as_str().unwrap().contains("--drive-folder")));
    assert!(missing.contains(&serde_json::json!(
        "Verify the separate Client Submissions folder."
    )));

    mark_verified(
        &fx.pg,
        fx.project,
        ProjectFolderSlot::ClientSubmissions,
        "synthetic-client-submissions",
    )
    .await
    .unwrap();
    let status = fx.status().await;
    assert_eq!(
        status["drive_folders"]["client_submissions"],
        "synthetic-client-submissions"
    );
    assert!(!status["missing"]
        .as_array()
        .unwrap()
        .contains(&serde_json::json!(
            "Verify the separate Client Submissions folder."
        )));
    assert_eq!(
        fx.get(
            &format!("/app/api/projects/{}/status", fx.project),
            Some(Role::Client),
            Some(fx.client)
        )
        .await
        .status(),
        StatusCode::NOT_FOUND
    );

    sqlx::query(
        "UPDATE firm_drive_settings SET google_drive=false
         WHERE firm_id=(SELECT firm_id FROM project WHERE id=$1)",
    )
    .bind(fx.project)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    assert_eq!(
        fx.status().await["drive_folders"],
        serde_json::json!({"enabled": false})
    );
}

#[tokio::test]
async fn project_description_update_requires_participation_and_reads_back_on_status() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    let path = format!("/app/api/projects/{}", fx.project);
    let description = "Synthetic scope.\n\nSecond paragraph.";
    let body = serde_json::json!({ "description": description });
    assert_eq!(
        fx.write("PATCH", &path, fx.lawyer, body.clone())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    fx.participate().await;
    assert_eq!(
        fx.write("PATCH", &path, fx.lawyer, body).await.status(),
        StatusCode::OK
    );
    assert_eq!(fx.status().await["description"], description);
    assert_eq!(
        fx.write(
            "PATCH",
            &path,
            fx.lawyer,
            serde_json::json!({ "description": "" })
        )
        .await
        .status(),
        StatusCode::OK
    );
    assert!(fx.status().await["description"].is_null());
}

#[tokio::test]
async fn project_repository_url_update_requires_participation_and_the_exact_clone_url() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    let path = format!("/app/api/projects/{}", fx.project);
    let accepted = "https://forge.example.test/sample-firm/synthetic-onboarding";
    let body = serde_json::json!({ "repository_url": accepted });
    assert_eq!(
        fx.write("PATCH", &path, fx.lawyer, body.clone())
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    fx.participate().await;
    for refused in [
        "https://forge.example.test/sample-firm/synthetic-onboarding.git",
        "https://forge.example.test/sample-firm/synthetic-onboarding/",
        "https://user@forge.example.test/sample-firm/synthetic-onboarding",
        "https://forge.example.test/sample-firm/synthetic-onboarding?ref=main",
        "http://forge.example.test/sample-firm/synthetic-onboarding",
    ] {
        let response = fx
            .write(
                "PATCH",
                &path,
                fx.lawyer,
                serde_json::json!({ "repository_url": refused }),
            )
            .await;
        assert_eq!(response.status(), StatusCode::BAD_REQUEST, "{refused}");
        assert_eq!(
            json(response).await["error"],
            "invalid_request",
            "{refused}"
        );
    }
    let read = || fx.get(&path, Some(Role::Lawyer), Some(fx.lawyer));
    assert!(json(read().await).await["repository_url"].is_null());
    assert_eq!(
        fx.write("PATCH", &path, fx.lawyer, body).await.status(),
        StatusCode::OK
    );
    assert_eq!(json(read().await).await["repository_url"], accepted);
}

#[tokio::test]
async fn postgres_status_requires_participation_and_verified_execution() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    let path = format!("/app/api/projects/{}/status", fx.project);
    assert_eq!(
        fx.get(&path, Some(Role::Lawyer), Some(fx.lawyer))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    fx.participate().await;
    let status = fx.status().await;
    assert_eq!(status["status"], "pitch");
    assert_eq!(status["drive_folder_id"], serde_json::Value::Null);
    sqlx::query("UPDATE project SET drive_folder_id='synthetic-drive-folder' WHERE id=$1")
        .bind(fx.project)
        .execute(fx.pg.pool())
        .await
        .unwrap();
    let status = fx.status().await;
    assert_eq!(status["drive_folder_id"], "synthetic-drive-folder");
    assert!(!status["missing"].to_string().contains("--drive-folder"));
    let asset = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    sqlx::query("INSERT INTO asset(id,project_id,storage_key,content_type,byte_size,sha256_hex,kind,visibility,metadata)
                 VALUES ($1,$2,'synthetic','application/pdf',1,'synthetic','onboarding','client',$3)")
        .bind(asset).bind(fx.project).bind(serde_json::json!({"docusign_envelope_id": envelope}))
        .execute(fx.pg.pool()).await.unwrap();
    let status = fx.status().await;
    assert_eq!(status["status"], "pitch");
    assert_eq!(status["onboarding"]["filed"], true);
    assert_eq!(status["onboarding"]["execution_verified"], false);
    sqlx::query("UPDATE asset SET metadata=metadata||$2::jsonb WHERE id=$1")
        .bind(asset)
        .bind(serde_json::json!({"verified_onboarding_envelope_id": envelope}))
        .execute(fx.pg.pool())
        .await
        .unwrap();
    let status = fx.status().await;
    assert_eq!(status["status"], "active");
    assert_eq!(status["onboarding"]["execution_verified"], true);
    let rows = json(
        fx.get(
            "/app/api/project-lifecycle",
            Some(Role::Owner),
            Some(fx.owner),
        )
        .await,
    )
    .await;
    assert_eq!(rows[0]["lifecycle"], "active");
    for state in ["closed", "archived"] {
        sqlx::query("UPDATE project SET status=$2,closed_at='2026-11-17T00:00:00Z' WHERE id=$1")
            .bind(fx.project)
            .bind(state)
            .execute(fx.pg.pool())
            .await
            .unwrap();
        assert_eq!(fx.status().await["status"], state);
    }
}

#[tokio::test]
async fn firm_document_inventory_requires_firm_participation() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    fx.participate().await;
    sqlx::query(
        "INSERT INTO person_project_role(person_id,project_id,participation)
         VALUES ($1,$2,'client')",
    )
    .bind(fx.owner)
    .bind(fx.project)
    .execute(fx.pg.pool())
    .await
    .unwrap();

    let response = fx
        .upload(serde_json::json!({
            "filename": "internal.pdf",
            "kind": "pleading",
            "content_base64": "JVBERi0xLjA=",
            "content_type": "application/pdf",
        }))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);

    let ordinary = format!("/app/api/projects/{}/documents", fx.project);
    let firm_only = format!("{ordinary}?firm_inventory=true");
    let response = fx
        .get(&firm_only, Some(Role::Lawyer), Some(fx.lawyer))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        json(response).await["documents"][0]["filename"],
        "internal.pdf"
    );

    let response = fx.get(&ordinary, Some(Role::Owner), Some(fx.owner)).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await, serde_json::json!([]));
    assert_eq!(
        fx.get(&firm_only, Some(Role::Owner), Some(fx.owner))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
}

async fn handoff_fixture() -> Option<Fixture> {
    let fx = Fixture::new(None).await?;
    fx.participate().await;
    let firm = Uuid::now_v7();
    sqlx::query("INSERT INTO firm(id,name,status,slug) VALUES ($1,'Synthetic Firm','active','synthetic-firm')")
        .bind(firm).execute(fx.pg.pool()).await.unwrap();
    fx.assign_project_firm(firm).await;
    sqlx::query(
        "INSERT INTO person_project_role(person_id,project_id,participation,is_client_dri)
         VALUES ($1,$2,'client',true)",
    )
    .bind(fx.client)
    .bind(fx.project)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    Some(fx)
}

#[tokio::test]
async fn handoff_preview_matches_recipient_access_and_flags_selected_work_product() {
    let Some(fx) = handoff_fixture().await else {
        return;
    };

    let mut internal = serde_json::json!({
        "filename": "memo.pdf",
        "kind": "memo",
        "folder": "Work Product/Research (Work Product)",
        "content_base64": "JVBERi0xLjA=",
        "content_type": "application/pdf",
    });
    let response = fx.upload(internal.clone()).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let old = json(response).await;
    internal["content_base64"] = serde_json::json!("JVBERi0xLjE=");
    let response = fx.upload(internal).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let newest = json(response).await;
    let response = fx
        .upload(serde_json::json!({
            "filename": "order.pdf",
            "kind": "order",
            "folder": "Docket Filings",
            "visibility": "client",
            "content_base64": "JVBERi0xLjI=",
            "content_type": "application/pdf",
        }))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let shared = json(response).await;

    let base = format!("/app/api/projects/{}/handoffs", fx.project);
    let firm_preview = format!("{base}?recipient_person_id={}", fx.lawyer);
    let response = fx
        .get(&firm_preview, Some(Role::Lawyer), Some(fx.lawyer))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let report = json(response).await;
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 2);
    assert!(files
        .iter()
        .all(|file| file["asset_id"] != old["current_version"]["asset_id"]));
    let memo = files
        .iter()
        .find(|file| file["path"] == "memo.pdf")
        .unwrap();
    assert_eq!(memo["asset_id"], newest["current_version"]["asset_id"]);
    assert_eq!(memo["work_product"], true);

    let client_preview = format!("{base}?recipient_person_id={}", fx.client);
    let response = fx
        .get(&client_preview, Some(Role::Lawyer), Some(fx.lawyer))
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let report = json(response).await;
    let files = report["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["asset_id"], shared["current_version"]["asset_id"]);
    assert_eq!(files[0]["work_product"], false);
    assert_eq!(
        fx.get(&firm_preview, Some(Role::Owner), Some(fx.owner))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert!(store::project_handoffs::for_project(&fx.pg, fx.project)
        .await
        .unwrap()
        .is_empty());

    let response = fx
        .post(
            &base,
            fx.lawyer,
            serde_json::json!({ "recipient_person_id": fx.client }),
        )
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let created = json(response).await;
    let delivered = created["manifest"]["files"].as_array().unwrap();
    assert_eq!(delivered.len(), files.len());
    for key in ["asset_id", "path", "sha256"] {
        assert_eq!(delivered[0][key], files[0][key]);
    }
    let handoff_id = created["handoff"]["id"].as_str().unwrap();
    let saved = format!("{base}/{handoff_id}");
    assert_eq!(
        fx.get(&saved, Some(Role::Owner), Some(fx.owner))
            .await
            .status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fx.get(&saved, Some(Role::Lawyer), Some(fx.lawyer))
            .await
            .status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn lawyer_verifies_the_exported_dropbox_retainer_on_its_project() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    fx.participate().await;
    let firm = Uuid::now_v7();
    let client = Uuid::now_v7();
    sqlx::query("INSERT INTO firm(id,name,status,slug) VALUES ($1,'Synthetic Firm','active','synthetic-firm')")
        .bind(firm).execute(fx.pg.pool()).await.unwrap();
    fx.assign_project_firm(firm).await;
    sqlx::query("INSERT INTO person(id,name,email,role) VALUES ($1,'Synthetic Client','client@example.test','client')")
        .bind(client).execute(fx.pg.pool()).await.unwrap();
    sqlx::query(
        "INSERT INTO person_project_role(person_id,project_id,participation,is_client_dri)
        VALUES ($1,$2,'client',true)",
    )
    .bind(client)
    .bind(fx.project)
    .execute(fx.pg.pool())
    .await
    .unwrap();

    let response = fx
        .upload(serde_json::json!({
            "filename": "signed.pdf", "kind": "onboarding", "content_base64": "JVBERi0xLjA=",
            "content_type": "application/pdf",
            "signing": {"method": "dropbox_sign", "signed_on": "2026-11-17"},
        }))
        .await;
    assert_eq!(response.status(), StatusCode::CREATED);
    let asset = json(response).await;
    let revision = &asset["current_version"];
    let asset_id = revision["asset_id"].as_str().unwrap();
    let path = format!(
        "/app/api/projects/{}/documents/{asset_id}/verify-dropbox-sign",
        fx.project
    );
    let mut body = serde_json::json!({
        "request_id": "0123456789abcdef0123456789abcdef01234567",
        "account_email": "lawyer@example.test",
        "client_email": "client@example.test",
        "signed_on": "2026-11-17",
        "sha256": revision["sha256"],
    });

    let outside_lawyer: Uuid = sqlx::query_scalar(
        "INSERT INTO person(name,email,role) VALUES ('Outside Lawyer','outside@example.test','lawyer') RETURNING id",
    ).fetch_one(fx.pg.pool()).await.unwrap();
    assert_eq!(
        fx.post(&path, outside_lawyer, body.clone()).await.status(),
        StatusCode::NOT_FOUND
    );
    let mut wrong_client = body.clone();
    wrong_client["client_email"] = serde_json::json!("wrong@example.test");
    assert_eq!(
        fx.post(&path, fx.lawyer, wrong_client).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let mut wrong_bytes = body.clone();
    wrong_bytes["sha256"] = serde_json::json!("different");
    assert_eq!(
        fx.post(&path, fx.lawyer, wrong_bytes).await.status(),
        StatusCode::CONFLICT
    );

    let response = fx.post(&path, fx.lawyer, body.clone()).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["applied"], false);
    assert_eq!(fx.status().await["status"], "pitch");

    body["apply"] = serde_json::json!(true);
    let response = fx.post(&path, fx.lawyer, body).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["applied"], true);
    let status = fx.status().await;
    assert_eq!(status["status"], "active");
    assert_eq!(status["onboarding"]["status"], "official");
    assert_eq!(status["onboarding"]["execution_verified"], true);
    let rows = json(
        fx.get(
            "/app/api/project-lifecycle",
            Some(Role::Owner),
            Some(fx.owner),
        )
        .await,
    )
    .await;
    assert_eq!(rows[0]["lifecycle"], "active");
}

#[tokio::test]
async fn status_reports_the_projects_own_firm_integrations() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    fx.participate().await;
    let status = fx.status().await;
    assert_eq!(
        status["firm_integrations"],
        serde_json::json!({"calendar": false, "drive": false})
    );
    assert!(!status["missing"].to_string().contains("--drive-folder"));
    let (firm, other) = (Uuid::now_v7(), Uuid::now_v7());
    sqlx::query("INSERT INTO firm(id,name,slug,status) VALUES ($1,'Synthetic Firm','synthetic-firm','active'),($2,'Synthetic Other Firm','synthetic-other-firm','active')")
        .bind(firm).bind(other).execute(fx.pg.pool()).await.unwrap();
    sqlx::query(
        "INSERT INTO firm_drive_settings(firm_id,google_drive) VALUES ($1,true),($2,false)",
    )
    .bind(firm)
    .bind(other)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    sqlx::query("INSERT INTO firm_calendar_settings(firm_id,google_workspace_owner) VALUES ($1,NULL),($2,'calendar@example.com')")
        .bind(firm).bind(other).execute(fx.pg.pool()).await.unwrap();
    fx.assign_project_firm(firm).await;
    let status = fx.status().await;
    assert_eq!(
        status["firm_integrations"],
        serde_json::json!({"calendar": false, "drive": true})
    );
    assert!(status["missing"].as_array().unwrap().iter().any(|line| line
        .as_str()
        .unwrap()
        .contains("navigator project set synthetic-onboarding --drive-folder <link>")));
    sqlx::query("UPDATE firm_calendar_settings SET google_workspace_owner='calendar@example.com' WHERE firm_id=$1")
        .bind(firm).execute(fx.pg.pool()).await.unwrap();
    assert_eq!(fx.status().await["firm_integrations"]["calendar"], true);
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn docusign_upload_files_and_activates_only_in_postgres() {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    let account = Uuid::now_v7();
    let envelope = Uuid::now_v7();
    let provider = portal::signature::DocuSignSignatureProvider::new(
        server.uri(),
        account.to_string(),
        "synthetic-token",
        "firm@example.com",
        "Synthetic Firm",
    );
    let Some(fx) = Fixture::new(Some(std::sync::Arc::new(provider))).await else {
        return;
    };
    fx.participate().await;
    let mut body = serde_json::json!({
        "filename": "onboarding.pdf", "kind": "onboarding", "content_base64": "c2lnbmVk",
        "signing": {"method": "docusign", "signed_on": "2026-11-17"},
    });
    assert_eq!(
        fx.upload(body.clone()).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM asset WHERE project_id=$1")
        .bind(fx.project)
        .fetch_one(fx.pg.pool())
        .await
        .unwrap();
    assert_eq!(count, 0);
    body["envelope_id"] = serde_json::json!("invalid");
    assert!(!fx.upload(body.clone()).await.status().is_success());
    assert!(server.received_requests().await.unwrap().is_empty());

    let mut unsigned = body.clone();
    unsigned.as_object_mut().unwrap().remove("signing");
    unsigned.as_object_mut().unwrap().remove("envelope_id");
    unsigned["metadata"] = serde_json::json!({
        "docusign_envelope_id": envelope, "verified_onboarding_envelope_id": envelope,
    });
    let response = fx.upload(unsigned).await;
    assert_eq!(response.status(), StatusCode::CREATED);
    assert!(json(response).await["docusign_envelope_id"].is_null());
    assert_eq!(fx.status().await["status"], "pitch");

    body["envelope_id"] = serde_json::json!(envelope);
    for status in ["sent", "delivered", "declined", "voided", "completed"] {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path(format!("/v2.1/accounts/{account}/envelopes/{envelope}")))
            .and(header("authorization", "Bearer synthetic-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelopeId": envelope, "status": status, "completedDateTime": "2026-11-17T00:00:00Z",
            }))).mount(&server).await;
        Mock::given(method("GET"))
            .and(path(format!(
                "/v2.1/accounts/{account}/envelopes/{envelope}/recipients"
            )))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"signers": []})),
            )
            .mount(&server)
            .await;
        if status == "completed" {
            let template = Uuid::now_v7();
            let notation = Uuid::now_v7();
            sqlx::query("INSERT INTO template(id,code,title,respondent_type,is_current,kind,inserted_at,updated_at)
                VALUES ($1,'synthetic-other','Synthetic Other','person',true,'letter',now(),now())")
                .bind(template).execute(fx.pg.pool()).await.unwrap();
            sqlx::query("INSERT INTO notation(id,template_id,person_id,project_id,state) VALUES ($1,$2,$3,$4,'END')")
                .bind(notation).bind(template).bind(fx.lawyer).bind(fx.project).execute(fx.pg.pool()).await.unwrap();
            sqlx::query("INSERT INTO signature(id,provider,provider_id,notation_id,state,inserted_at,updated_at)
                VALUES ($1,'docusign',$2,$3,'requested',now(),now())")
                .bind(Uuid::now_v7()).bind(envelope.to_string()).bind(notation).execute(fx.pg.pool()).await.unwrap();
            assert_eq!(
                fx.upload(body.clone()).await.status(),
                StatusCode::UNPROCESSABLE_ENTITY
            );
            assert_eq!(fx.status().await["status"], "pitch");
            sqlx::query("DELETE FROM signature WHERE notation_id=$1")
                .bind(notation)
                .execute(fx.pg.pool())
                .await
                .unwrap();
        }
        let response = fx.upload(body.clone()).await;
        if status == "completed" {
            assert_eq!(response.status(), StatusCode::CREATED);
            assert_eq!(
                json(response).await["docusign_envelope_id"],
                envelope.to_string()
            );
            // LAW-654: an upload files the executed copy with accurate
            // metadata but never promotes the Project — verification is the
            // lawyer's explicit `project onboarding verify` attestation.
            assert_eq!(fx.status().await["status"], "pitch");
        } else {
            assert_eq!(
                response.status(),
                StatusCode::UNPROCESSABLE_ENTITY,
                "{status}"
            );
            assert_eq!(fx.status().await["status"], "pitch");
        }
    }
    assert_eq!(fx.upload(body).await.status(), StatusCode::OK);
    let count: i64 = sqlx::query_scalar("SELECT count(*) FROM asset WHERE project_id=$1")
        .bind(fx.project)
        .fetch_one(fx.pg.pool())
        .await
        .unwrap();
    assert_eq!(count, 2);
}

/// DocuSign Connect files a completed envelope's document itself. A lawyer
/// uploading those same bytes for that envelope is refused, and told where
/// the document already is.
#[tokio::test]
async fn an_upload_of_a_document_connect_already_filed_is_refused() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    let account = Uuid::now_v7();
    let (filed, other) = (Uuid::now_v7(), Uuid::now_v7());
    for envelope in [filed, other] {
        let door = format!("/v2.1/accounts/{account}/envelopes/{envelope}");
        let read = serde_json::json!({
            "envelopeId": envelope, "status": "completed", "completedDateTime": "2026-11-17T00:00:00Z",
        });
        for (at, body) in [
            (door.clone(), read),
            (
                format!("{door}/recipients"),
                serde_json::json!({"signers": []}),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .mount(&server)
                .await;
        }
    }
    let provider = portal::signature::DocuSignSignatureProvider::new(
        server.uri(),
        account.to_string(),
        "synthetic-token",
        "firm@example.com",
        "Synthetic Firm",
    );
    let Some(fx) = Fixture::new(Some(std::sync::Arc::new(provider))).await else {
        return;
    };
    fx.participate().await;
    let asset = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO asset(id,storage_key,content_type,byte_size,sha256_hex,project_id,filename,kind,source,slug,metadata)
         VALUES ($1,'synthetic/executed.pdf','application/pdf',6,$2,$3,'executed.pdf','onboarding','docusign',
                 'Onboarding/executed.pdf',jsonb_build_object('docusign_envelope_id',$4::text))",
    )
    .bind(asset)
    .bind(store::assets::sha256_hex(b"signed"))
    .bind(fx.project)
    .bind(filed.to_string())
    .execute(fx.pg.pool())
    .await
    .unwrap();
    let upload = |envelope: Uuid, content: &str| {
        fx.upload(serde_json::json!({
            "filename": "onboarding.pdf", "kind": "onboarding", "content_base64": content,
            "signing": {"method": "docusign", "signed_on": "2026-11-17"}, "envelope_id": envelope,
        }))
    };

    let refused = upload(filed, "c2lnbmVk").await;
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    let body = json(refused).await;
    assert_eq!(body["error"], "docusign_document_exists");
    let message = body["message"].as_str().unwrap();
    assert!(message.contains("Onboarding/executed.pdf"));
    assert!(message.contains(&asset.to_string()));

    // The refusal matches bytes: a different document from the same envelope files.
    assert_eq!(
        upload(filed, "c2lnbmVkLWFnYWlu").await.status(),
        StatusCode::CREATED
    );
    assert!(upload(other, "c2lnbmVk").await.status().is_success());
}

#[tokio::test]
async fn postgres_status_reports_repository_remotes_and_requested_envelopes() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    fx.participate().await;
    let body = fx.status().await;
    assert!(body["repository_remotes"].is_object());
    assert!(body["repository_remotes"]["origin"].is_null());
    assert!(body["adopted_envelopes"].as_array().unwrap().is_empty());

    let template = Uuid::now_v7();
    let notation = Uuid::now_v7();
    let envelope = Uuid::now_v7().to_string();
    sqlx::query("INSERT INTO template(id,code,title,respondent_type,is_current,kind,inserted_at,updated_at) VALUES ($1,'signature-read','Synthetic signature read','person',true,'memo',now(),now())")
        .bind(template).execute(fx.pg.pool()).await.unwrap();
    sqlx::query("INSERT INTO notation(id,template_id,person_id,project_id,state) VALUES ($1,$2,$3,$4,'begin')")
        .bind(notation).bind(template).bind(fx.lawyer).bind(fx.project).execute(fx.pg.pool()).await.unwrap();
    PostgresDb::with_test_db(
        fx.pg.clone(),
        store::signatures::record_request(
            &store::application_store::ApplicationStore::uninitialized(),
            notation,
            store::signatures::SignatureProvider::DocuSign,
            &envelope,
        ),
    )
    .await
    .unwrap();
    let body = fx.status().await;
    assert_eq!(body["envelopes"][0]["envelope"]["envelopeId"], envelope);
    assert_eq!(body["envelopes"][0]["envelope"]["status"], "requested");
    assert!(body["adopted_envelopes"].as_array().unwrap().is_empty());
    let firm = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO firm(id,name,slug,status) VALUES($1,'Example Firm','example','active')",
    )
    .bind(firm)
    .execute(fx.pg.pool())
    .await
    .unwrap();
    fx.assign_project_firm(firm).await;
    let observed = serde_json::from_value(serde_json::json!({
        "envelopeId": envelope, "status": "delivered"
    }))
    .unwrap();
    store::project_envelopes::observe(
        &fx.pg,
        firm,
        Uuid::now_v7(),
        fx.project,
        chrono::Utc::now(),
        &observed,
    )
    .await
    .unwrap();
    PostgresDb::with_test_db(fx.pg.clone(), async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let provider = store::signatures::SignatureProvider::DocuSign;
        store::signatures::record_signer_completion(&db, provider, &envelope, "client")
            .await
            .unwrap();
        store::signatures::stamp_voided(&db, provider, &envelope)
            .await
            .unwrap();
    })
    .await;
    let project = fx.status().await;
    let summary = &project["envelopes"][0]["envelope"];
    assert_eq!(summary["status"], "voided");
    assert_eq!(summary["signers"][0]["status"], "completed");
    let response = fx
        .get(
            &format!("/app/api/notations/{notation}/signature"),
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let notation = json(response).await;
    assert_eq!(notation["state"], "voided");
    assert_eq!(notation["signers"][0]["signed"], true);
}

/// LAW-559: a void supersedes the onboarding notation; status names the live
/// envelope and marks the voided one, and only a participant reaches the
/// supersede door, which refuses an envelope still out.
#[tokio::test]
async fn status_names_the_reissued_onboarding_envelope_and_supersede_is_scoped() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    let pool = fx.pg.pool();
    let template = Uuid::now_v7();
    let (voided_run, live_run) = (Uuid::now_v7(), Uuid::now_v7());
    let (voided, live) = (Uuid::now_v7().to_string(), Uuid::now_v7().to_string());
    sqlx::query("INSERT INTO template(id,code,title,respondent_type,is_current,kind,inserted_at,updated_at) VALUES ($1,'onboarding','Synthetic engagement','person',true,'onboarding',now(),now())")
        .bind(template).execute(pool).await.unwrap();
    for run in [voided_run, live_run] {
        sqlx::query("INSERT INTO notation(id,template_id,person_id,project_id,state) VALUES ($1,$2,$3,$4,'begin')")
            .bind(run).bind(template).bind(fx.client).bind(fx.project).execute(pool).await.unwrap();
    }
    PostgresDb::with_test_db(fx.pg.clone(), async {
        let db = store::application_store::ApplicationStore::uninitialized();
        let provider = store::signatures::SignatureProvider::DocuSign;
        for (run, envelope) in [(voided_run, &voided), (live_run, &live)] {
            store::signatures::record_request(&db, run, provider, envelope)
                .await
                .unwrap();
        }
        store::signatures::stamp_voided(&db, provider, &voided)
            .await
            .unwrap();
    })
    .await;
    let supersede = |envelope: &str, lawyer: Uuid| {
        let path = format!("/app/api/envelopes/{envelope}/supersede");
        let fx = &fx;
        async move { fx.post(&path, lawyer, serde_json::json!({})).await }
    };
    assert_eq!(
        supersede(&voided, fx.lawyer).await.status(),
        StatusCode::NOT_FOUND,
        "a lawyer off the matter never learns the envelope exists"
    );

    fx.participate().await;
    let body = fx.status().await;
    assert_eq!(body["onboarding"]["envelope"], live.as_str());
    let superseded = |envelope: &str| {
        body["envelopes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["envelope"]["envelopeId"] == envelope)
            .map(|entry| entry["superseded"].clone())
    };
    assert_eq!(superseded(&voided), Some(serde_json::json!(true)));
    assert_eq!(superseded(&live), Some(serde_json::json!(false)));

    let response = supersede(&voided, fx.lawyer).await;
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(json(response).await["notation_id"], voided_run.to_string());
    let response = supersede(&live, fx.lawyer).await;
    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(json(response).await["error"], "envelope_open");
    let response = supersede(&Uuid::now_v7().to_string(), fx.lawyer).await;
    assert_eq!(response.status(), StatusCode::NOT_FOUND);
    assert_eq!(json(response).await["error"], "envelope_not_recorded");
}

#[tokio::test]
async fn agreements_list_existing_runs_and_filings_only_on_participating_projects() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    let path = "/app/api/onboarding-agreements";
    let pool = fx.pg.pool();
    let template = Uuid::now_v7();
    let run = Uuid::now_v7();
    let envelope = Uuid::now_v7().to_string();
    let second = Uuid::now_v7();
    sqlx::query("INSERT INTO project(id,code,name,status,entity_id,brand) SELECT $1,'another-project','Another Project',status,entity_id,brand FROM project WHERE id=$2")
        .bind(second).bind(fx.project).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO template(id,code,title,respondent_type,is_current,kind,inserted_at,updated_at) VALUES ($1,'retainer','Historic agreement','person',false,'onboarding',now(),now()),($2,'unused','Unused agreement','person',true,'onboarding',now(),now())")
        .bind(template).bind(Uuid::now_v7()).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO notation(id,template_id,person_id,project_id,state) VALUES ($1,$2,$3,$4,'begin')")
        .bind(run).bind(template).bind(fx.lawyer).bind(fx.project).execute(pool).await.unwrap();
    PostgresDb::with_test_db(
        fx.pg.clone(),
        store::signatures::record_request(
            &store::application_store::ApplicationStore::uninitialized(),
            run,
            store::signatures::SignatureProvider::DocuSign,
            &envelope,
        ),
    )
    .await
    .unwrap();
    let filed = Uuid::now_v7();
    sqlx::query("INSERT INTO asset(id,project_id,storage_key,filename,content_type,byte_size,sha256_hex,kind,metadata,source)
        VALUES ($1,$2,'standalone','Signed.pdf','application/pdf',1,'synthetic','onboarding',NULL,'upload'),
               ($3,$4,'duplicate','Duplicate.pdf','application/pdf',1,'synthetic','onboarding',$5,'upload'),
               (gen_random_uuid(),$4,'completed','Certificate.pdf','application/pdf',1,'synthetic','onboarding',$6,'docusign')")
        .bind(filed).bind(second).bind(Uuid::now_v7()).bind(fx.project)
        .bind(serde_json::json!({"docusign_envelope_id":envelope,"verified_onboarding_envelope_id":envelope}))
        .bind(serde_json::json!({"docusign_envelope_id":envelope}))
        .execute(pool).await.unwrap();
    let rows = json(fx.get(path, Some(Role::Owner), Some(fx.owner)).await).await;
    assert_eq!(rows, serde_json::json!([]));
    fx.participate().await;
    let rows = json(fx.get(path, Some(Role::Lawyer), Some(fx.lawyer)).await).await;
    assert_eq!(
        rows,
        serde_json::json!([{"project":"synthetic-onboarding","title":"Historic agreement","state":"requested","notation_id":run,"document_id":null,"envelope_id":envelope}])
    );
    sqlx::query("INSERT INTO person_project_role(person_id,project_id,participation) VALUES ($1,$2,'lawyer')")
        .bind(fx.lawyer).bind(second).execute(pool).await.unwrap();
    let rows = json(fx.get(path, Some(Role::Lawyer), Some(fx.lawyer)).await).await;
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(
        rows[0],
        serde_json::json!({"project":"another-project","title":"Signed.pdf","state":"filed","notation_id":null,"document_id":filed,"envelope_id":null})
    );
}

#[tokio::test]
// The Firm-scope, filter, and timezone-boundary checks share one fixture
// seeding; splitting them would re-run the walk for each.
#[allow(clippy::too_many_lines)]
async fn deadline_inventory_matches_dashboard_firm_scope_for_open_and_closed_projects() {
    let Some(fx) = Fixture::new(None).await else {
        return;
    };
    let pool = fx.pg.pool();
    let current_firm = Uuid::now_v7();
    let other_firm = Uuid::now_v7();
    let current_brand = Uuid::now_v7();
    let other_brand = Uuid::now_v7();
    let entity: Uuid = sqlx::query_scalar("SELECT entity_id FROM project WHERE id=$1")
        .bind(fx.project)
        .fetch_one(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO firm(id,name,slug,status,entity_id) VALUES ($1,'Synthetic Current Firm','synthetic-current-firm','active',$3),($2,'Synthetic Other Firm','synthetic-other-firm','active',NULL)")
        .bind(current_firm).bind(other_firm).bind(entity).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO brand(id,name,brand_key) VALUES ($1,'Synthetic Current Brand','neon'),($2,'Synthetic Other Brand','outside-synthetic')")
        .bind(current_brand).bind(other_brand).execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO firm_brand(firm_id,brand_key) VALUES ($1,'neon'),($2,'outside-synthetic')",
    )
    .bind(current_firm)
    .bind(other_firm)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query("UPDATE project SET firm_id=$2,brand='neon' WHERE id=$1")
        .bind(fx.project)
        .bind(current_firm)
        .execute(pool)
        .await
        .unwrap();
    let sibling = Uuid::now_v7();
    let closed = Uuid::now_v7();
    let outside = Uuid::now_v7();
    let inaccessible = Uuid::now_v7();
    let legacy = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project(id,code,name,status,entity_id,brand,firm_id) VALUES
            ($1,'synthetic-no-checkout','Synthetic No Checkout','open',$6,'neon',$7),
            ($2,'synthetic-closed','Synthetic Closed','closed',$6,'neon',$7),
            ($3,'synthetic-outside-firm','Synthetic Outside','open',$6,'outside-synthetic',$8),
            ($4,'synthetic-inaccessible','Synthetic Inaccessible','open',$6,'outside-synthetic',$8),
            ($5,'synthetic-unscoped-legacy','Synthetic Unscoped','open',$6,'outside-synthetic',NULL)",
    )
        .bind(sibling).bind(closed).bind(outside).bind(inaccessible).bind(legacy)
        .bind(entity).bind(current_firm).bind(other_firm)
        .execute(pool).await.unwrap();
    sqlx::query(
        "INSERT INTO person_project_role(person_id,project_id,participation,is_lawyer_dri) VALUES
            ($1,$2,'lawyer',true),($1,$3,'lawyer',false),($1,$4,'lawyer',false),
            ($1,$5,'lawyer',true),($1,$6,'lawyer',false)",
    )
    .bind(fx.lawyer)
    .bind(fx.project)
    .bind(sibling)
    .bind(closed)
    .bind(outside)
    .bind(legacy)
    .execute(pool)
    .await
    .unwrap();

    let rows = json(
        fx.get(
            "/app/api/lawyer/deadline-projects",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    let mut codes = rows
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["code"].as_str().unwrap())
        .collect::<Vec<_>>();
    codes.sort_unstable();
    assert_eq!(
        codes,
        [
            "synthetic-closed",
            "synthetic-no-checkout",
            "synthetic-onboarding"
        ]
    );

    assert_deadline_batch_is_firm_scoped(&fx, sibling, outside, inaccessible).await;
    assert_deadline_batch_includes_only_participating_projects(
        &fx,
        sibling,
        outside,
        inaccessible,
        legacy,
    )
    .await;

    sqlx::query("UPDATE project SET status='pitch' WHERE id=$1")
        .bind(sibling)
        .execute(pool)
        .await
        .unwrap();
    let rows = json(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_pitch=true",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    let mut codes = rows["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["code"].as_str().unwrap())
        .collect::<Vec<_>>();
    codes.sort_unstable();
    assert_eq!(
        codes,
        [
            "synthetic-closed",
            "synthetic-no-checkout",
            "synthetic-onboarding"
        ]
    );

    // Filters: a complete row is invisible at the open default and appears
    // when the status set names it. Only the open row survives the default,
    // and the pitch sibling's row re-enters once its status is named.
    sqlx::query("INSERT INTO project_deadlines(id,project_id,due_at,authority_kind,authority,source,status,calendar_role,category,inserted_at,updated_at) VALUES ($1,$2,'2028-05-01T12:00:00Z','internal','Synthetic authority','lawyer','complete','firm','internal','2028-05-01T12:00:00Z','2028-05-01T12:00:00Z')")
        .bind(Uuid::now_v7()).bind(fx.project).execute(pool).await.unwrap();
    let batch = json(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    assert_eq!(batch["deadlines"].as_array().unwrap().len(), 1);
    let batch = json(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true&include_pitch=true&status=open&status=complete",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    assert_eq!(batch["deadlines"].as_array().unwrap().len(), 3);

    // The due window is an instant interval, half-open at the upper bound.
    let batch = json(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true&include_pitch=true&due_from=2028-05-02T00:00:00Z&due_to=2028-05-04T00:00:00Z",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    assert_eq!(batch["deadlines"].as_array().unwrap().len(), 2);
    let batch = json(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true&include_pitch=true&due_to=2028-05-03T12:00:00Z",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    assert_eq!(batch["deadlines"].as_array().unwrap().len(), 0);
    // A Project whose rows all miss the filter stays in the inventory, including a closed Project.
    assert_eq!(batch["projects"].as_array().unwrap().len(), 3);

    // An unknown status fails the request instead of widening it, and an
    // unknown parameter is ignored.
    assert_eq!(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true&include_pitch=true&status=archived",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await
        .status(),
        StatusCode::BAD_REQUEST,
    );
    assert_eq!(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true&include_pitch=true&bogus=1&status=open",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await
        .status(),
        StatusCode::OK,
    );

    // A deadline due 23:30 Pacific on 13 July (06:30Z on the 14th) sits
    // inside the end of that date for a Pacific viewer and outside it for an
    // Eastern viewer, whose 13 July ended hours earlier — instant, not
    // date-string, comparison.
    sqlx::query("INSERT INTO project_deadlines(id,project_id,due_at,authority_kind,authority,source,status,calendar_role,category,inserted_at,updated_at) VALUES ($1,$2,'2028-07-14T06:30:00Z','internal','Synthetic authority','lawyer','open','firm','internal','2028-05-01T12:00:00Z','2028-05-01T12:00:00Z')")
        .bind(Uuid::now_v7()).bind(fx.project).execute(pool).await.unwrap();
    let pacific_end = "2028-07-14T07:00:00Z"; // 2028-07-14 00:00 America/Los_Angeles
    let eastern_end = "2028-07-14T04:00:00Z"; // 2028-07-14 00:00 America/New_York
    let batch = json(
        fx.get(
            &format!("/app/api/lawyer/deadline-projects?include_deadlines=true&include_pitch=true&due_to={pacific_end}"),
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    assert_eq!(batch["deadlines"].as_array().unwrap().len(), 3);
    let batch = json(
        fx.get(
            &format!("/app/api/lawyer/deadline-projects?include_deadlines=true&include_pitch=true&due_to={eastern_end}"),
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    assert_eq!(batch["deadlines"].as_array().unwrap().len(), 2);

    sqlx::query("INSERT INTO firm_brand(firm_id,brand_key) VALUES ($1,'synthetic')")
        .bind(current_firm)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE project SET brand='synthetic' WHERE firm_id=$1 AND brand='neon'")
        .bind(current_firm)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("DELETE FROM firm_brand WHERE firm_id=$1 AND brand_key='neon'")
        .bind(current_firm)
        .execute(pool)
        .await
        .unwrap();
    assert_eq!(
        fx.get(
            "/app/api/lawyer/deadline-projects",
            Some(Role::Lawyer),
            Some(fx.lawyer)
        )
        .await
        .status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "an unresolved host Firm fails closed instead of exposing unscoped Projects"
    );
}

async fn assert_deadline_batch_is_firm_scoped(
    fx: &Fixture,
    sibling: Uuid,
    outside: Uuid,
    inaccessible: Uuid,
) {
    for project_id in [fx.project, sibling, outside, inaccessible] {
        sqlx::query("INSERT INTO project_deadlines(id,project_id,due_at,authority_kind,authority,source,status,calendar_role,category,inserted_at,updated_at) VALUES ($1,$2,'2028-05-03T12:00:00Z','internal','Synthetic authority','lawyer','open','firm','internal','2028-05-01T12:00:00Z','2028-05-01T12:00:00Z')")
            .bind(Uuid::now_v7()).bind(project_id).execute(fx.pg.pool()).await.unwrap();
    }
    let batch = json(
        fx.get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await,
    )
    .await;
    assert_eq!(batch["projects"].as_array().unwrap().len(), 3);
    let deadline_projects = batch["deadlines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["project_id"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(deadline_projects.len(), 2);
    assert!(deadline_projects.contains(&fx.project.to_string().as_str()));
    assert!(deadline_projects.contains(&sibling.to_string().as_str()));
}

async fn assert_deadline_batch_includes_only_participating_projects(
    fx: &Fixture,
    sibling: Uuid,
    outside: Uuid,
    inaccessible: Uuid,
    legacy: Uuid,
) {
    for (project, status) in [
        (outside, StatusCode::OK),
        (inaccessible, StatusCode::NOT_FOUND),
    ] {
        assert_eq!(
            fx.get(
                &format!("/app/api/projects/{project}/deadlines"),
                Some(Role::Lawyer),
                Some(fx.lawyer),
            )
            .await
            .status(),
            status,
            "direct Deadline reads must match Project participation"
        );
    }

    // Use the second Firm's policy even when this read uses the first Firm's hostname.
    sqlx::query(
        "INSERT INTO firm_calendar_settings(firm_id,deadline_buffer_minutes,deadline_end_of_business,hearing_policy)
         SELECT firm_id,45,'18:00:00',$2 FROM project WHERE id=$1",
    )
    .bind(outside)
    .bind(sqlx::types::Json(serde_json::json!({
        "remote_buffer_minutes": 25, "in_person_buffer_minutes": 75, "daily_cap": 2
    })))
    .execute(fx.pg.pool())
    .await
    .unwrap();

    let response = fx
        .get(
            "/app/api/lawyer/deadline-projects?include_deadlines=true&scope=participating",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await;
    assert_eq!(response.status(), StatusCode::OK);
    let batch = json(response).await;
    let project_ids = batch["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .collect::<Vec<_>>();
    assert!(project_ids.contains(&outside));
    assert!(!project_ids.contains(&inaccessible));
    let inventory = fx
        .get(
            "/app/api/lawyer/deadline-projects?scope=participating",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await;
    assert_eq!(inventory.status(), StatusCode::OK);
    let inventory = json(inventory).await;
    assert_eq!(inventory["scope"], "participating");
    assert_eq!(inventory["projects"], batch["projects"]);
    assert!(inventory.get("deadlines").is_none());

    let mut deadline_projects = batch["deadlines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["project_id"].as_str().unwrap().parse::<Uuid>().unwrap())
        .collect::<Vec<_>>();
    deadline_projects.sort_unstable();
    let mut expected = [fx.project, sibling, outside];
    expected.sort_unstable();
    assert_eq!(deadline_projects, expected);
    assert_eq!(batch["scope"], "participating");
    let policies = &batch["project_scheduling_policies"];
    assert_eq!(
        policies[fx.project.to_string().as_str()],
        serde_json::json!([15, "17:00:00"])
    );
    assert_eq!(
        policies[outside.to_string().as_str()],
        serde_json::json!([45, "18:00:00"])
    );
    assert_eq!(
        policies[legacy.to_string().as_str()],
        serde_json::json!([45, "18:00:00"]),
        "a legacy Project uses the Firm that owns its Brand"
    );
    assert!(policies.get(inaccessible.to_string().as_str()).is_none());
    let hearing = &batch["project_hearing_policies"];
    assert_eq!(hearing[fx.project.to_string().as_str()]["daily_cap"], 3);
    for project in [outside, legacy] {
        assert_eq!(
            hearing[project.to_string().as_str()],
            serde_json::json!({
                "remote_buffer_minutes": 25, "in_person_buffer_minutes": 75, "daily_cap": 2
            })
        );
    }
    assert!(hearing.get(inaccessible.to_string().as_str()).is_none());
}

/// A Firm approved for one email domain refuses a Project open by a lawyer on
/// another, naming the rule and the command that changes it; the same request
/// opens the Project once the approved domain matches.
#[tokio::test]
async fn project_open_names_the_approved_domain_rule_until_the_domain_matches() {
    let Some(fixture) = Fixture::new(None).await else {
        return;
    };
    let pool = fixture.pg.pool();
    let firm = Uuid::now_v7();
    let brand = views::brand::brand_key().as_str();
    sqlx::query("INSERT INTO firm(id,name,status,slug,approved_email_domain) VALUES ($1,'Synthetic Firm','active','firm-a','firm-a.test')")
        .bind(firm).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO brand(id,name,brand_key) VALUES ($1,'Request Brand',$2) ON CONFLICT DO NOTHING")
        .bind(Uuid::now_v7()).bind(brand).execute(pool).await.unwrap();
    sqlx::query("INSERT INTO firm_brand(firm_id,brand_key) VALUES ($1,$2)")
        .bind(firm)
        .bind(brand)
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("UPDATE person SET email='sample-lawyer@firm-b.test' WHERE id=$1")
        .bind(fixture.lawyer)
        .execute(pool)
        .await
        .unwrap();
    let entity: Uuid = sqlx::query_scalar("SELECT entity_id FROM project WHERE id=$1")
        .bind(fixture.project)
        .fetch_one(pool)
        .await
        .unwrap();
    let open = serde_json::json!({
        "name": "Sample Matter", "code": "sample-matter", "client_id": fixture.client,
        "entity_id": entity, "attestation": true,
    });

    let refused = fixture
        .post("/app/api/projects", fixture.lawyer, open.clone())
        .await;
    assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    let refused = json(refused).await;
    assert_eq!(refused["error"], "invalid_request");
    let message = refused["message"].as_str().unwrap();
    assert!(message.contains("approved email domain"), "{message}");
    assert!(
        message.contains(
            "navigator site firm approved-email-domain <firm-slug> <domain> --host <host>"
        ),
        "{message}"
    );
    let opened: i64 = sqlx::query_scalar("SELECT count(*) FROM project WHERE code='sample-matter'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(opened, 0);

    let owner = |method: &str, path: String, body: Body| {
        let mut session = portal::session::SessionData::fresh("synthetic", Role::Owner);
        session.person_id = Some(fixture.owner);
        let token = SessionStore::new(portal::test_support::TEST_SESSION_KEY).encode(&session);
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(body)
            .unwrap();
        PostgresDb::with_test_db(fixture.pg.clone(), fixture.app.clone().oneshot(request))
    };
    let domain = serde_json::json!({ "approved_email_domain": "firm-b.test" }).to_string();
    let saved = owner("PATCH", format!("/app/api/firms/{firm}"), domain.into())
        .await
        .unwrap();
    assert_eq!(saved.status(), StatusCode::OK);
    let directory = owner("GET", "/app/api/firms".into(), Body::empty())
        .await
        .unwrap();
    let directory = json(directory).await;
    let listed = directory
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["slug"] == "firm-a")
        .unwrap();
    assert_eq!(listed["approved_email_domain"], "firm-b.test");

    let opened = fixture
        .post("/app/api/projects", fixture.lawyer, open)
        .await;
    assert_eq!(opened.status(), StatusCode::CREATED);
    let opened = json(opened).await;
    assert_eq!(opened["code"], "sample-matter");
    assert!(opened["client_signature_warning"]
        .as_str()
        .is_some_and(|warning| warning.contains("verify the client's personal email")));
}

async fn approve_claim(fixture: &Fixture, firm: Uuid, claim: Uuid, today: chrono::NaiveDate) {
    store::plan_claims::record(
        &fixture.pg,
        fixture.project,
        firm,
        fixture.lawyer,
        "UTC".parse().unwrap(),
        store::plan_claims::Change {
            claim_id: claim,
            event_id: Uuid::now_v7(),
            occurred_on: today,
            event: store::plan_claims::Event::Approval {
                reference: "synthetic-decision".into(),
                cents: 10_000,
            },
        },
    )
    .await
    .unwrap();
}

async fn check_plan_matter_pages() {
    let pg = PostgresDb::application().await.unwrap();
    let ids = |table: &'static str| sqlx::query_scalar::<_, Uuid>(table).fetch_one(pg.pool());
    let lawyer = ids("SELECT id FROM person WHERE email='lawyer@example.com'")
        .await
        .unwrap();
    let fx = Fixture {
        app: router(None).await,
        project: ids("SELECT id FROM project").await.unwrap(),
        lawyer,
        owner: lawyer,
        client: lawyer,
        pg: pg.clone(),
    };
    let page = async |tab: &str| {
        let path = format!("/app/projects/synthetic-onboarding{tab}");
        let response = fx.get(&path, Some(Role::Lawyer), Some(lawyer)).await;
        let status = response.status();
        let html = String::from_utf8(
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert_eq!(status, StatusCode::OK, "{path}: {html}");
        html
    };
    for tab in ["", "/tasks", "/billing", "/communications"] {
        let html = page(tab).await;
        for part in [
            "/assets/brand/plans/sample.svg",
            "contact@firm.example",
            "Plan pays up to",
            "$400.00",
        ] {
            assert!(html.contains(part), "{tab} lacks {part}");
        }
        assert_eq!(
            html.contains("Claim approved"),
            tab == "/communications",
            "{tab}"
        );
    }

    sqlx::query("DELETE FROM person_firm_role WHERE person_id=$1")
        .bind(lawyer)
        .execute(pg.pool())
        .await
        .unwrap();
    assert!(!page("").await.contains("Plan pays up to"));
}

#[tokio::test]
async fn a_plan_matter_shows_its_plan_and_billing_on_every_tab_and_its_history_on_one() {
    use crate::json as json_body;
    use serde_json::json;

    // Dioxus renders in its own tasks, so the pages need the database in the process
    // environment. A child process renders them.
    const CHILD: &str = "NAVIGATOR_PLAN_MATTER_CHILD";
    if std::env::var_os(CHILD).is_some() {
        check_plan_matter_pages().await;
        return;
    }
    let fx = Fixture::new(None).await.unwrap();
    fx.participate().await;
    let today = chrono::Utc::now().date_naive();
    let (firm, claim) = fx
        .add_submitted_plan_claim("Example Plan", "arag_advice_only", today)
        .await;
    let pool = fx.pg.pool();
    for (statement, id) in [
        (
            "INSERT INTO person_firm_role(person_id,firm_id,membership) SELECT $1,id,'admin' FROM firm WHERE slug='synthetic-firm'",
            fx.lawyer,
        ),
        (
            "UPDATE firm SET plan_contact_email='contact@firm.example' WHERE id=$1",
            firm,
        ),
        (
            "UPDATE project SET benefit_code='SAMPLE', plan_cap_shape='flat_fee', plan_cap_cents=40000 WHERE id=$1",
            fx.project,
        ),
    ] {
        sqlx::query(statement).bind(id).execute(pool).await.unwrap();
    }
    let plan: Uuid =
        sqlx::query_scalar("UPDATE legal_plan SET contact='desk@plan.example' RETURNING id")
            .fetch_one(pool)
            .await
            .unwrap();
    approve_claim(&fx, firm, claim, today).await;

    let logo_path = format!("/app/api/firms/{firm}/legal-plans/{plan}/logo");
    let refused = fx
        .write(
            "PUT",
            &logo_path,
            fx.lawyer,
            json!({"logo_object_key": "elsewhere/plan.svg"}),
        )
        .await;
    assert_eq!(refused.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let saved = fx
        .write(
            "PUT",
            &logo_path,
            fx.lawyer,
            json!({"logo_object_key": "brand/plans/sample.svg"}),
        )
        .await;
    assert_eq!(saved.status(), StatusCode::OK);
    let linked = fx
        .get(
            &format!("/app/api/projects/{}/legal-plan", fx.project),
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await;
    assert_eq!(
        json_body(linked).await["plan_contact_email"],
        "contact@firm.example"
    );

    let database: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(pool)
        .await
        .unwrap();
    let rendered = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_plan_matter_shows_its_plan_and_billing_on_every_tab_and_its_history_on_one",
            "--nocapture",
        ])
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
    assert!(rendered.success(), "the matter's pages");
}

/// A Project points at a courthouse by code, the matter page opens its map, and the default list still offers only
/// the rows that govern.
#[tokio::test]
async fn a_project_points_at_the_narrowest_jurisdiction_its_venue_supports() {
    let fx = Fixture::new(None).await.unwrap();
    fx.participate().await;
    sqlx::query("DELETE FROM jurisdiction WHERE code IS NULL AND id NOT IN (SELECT jurisdiction_id FROM entity)")
        .execute(fx.pg.pool())
        .await
        .unwrap();
    sqlx::query("UPDATE jurisdiction SET code='ZZ', jurisdiction_type='state'")
        .execute(fx.pg.pool())
        .await
        .unwrap();
    sqlx::query(
        "WITH county AS (INSERT INTO jurisdiction(name,code,jurisdiction_type,parent_id)
             SELECT 'Example County','ZZ-EXAMPLE','county',id FROM jurisdiction WHERE code='ZZ' RETURNING id),
         court AS (INSERT INTO jurisdiction(name,code,jurisdiction_type,parent_id)
             SELECT 'Example County Court','ZZ-EXAMPLE-COURT','court',id FROM county RETURNING id)
         INSERT INTO jurisdiction(name,code,jurisdiction_type,parent_id,address_lines,longitude,latitude)
             SELECT 'Example Courthouse','ZZ-EXAMPLE-COURT-MAIN','courthouse',id,ARRAY['12 Main St'],-115,36 FROM court",
    )
    .execute(fx.pg.pool())
    .await
    .unwrap();

    let list = async |query: &str| {
        let path = format!("/app/api/jurisdictions{query}");
        let response = fx.get(&path, Some(Role::Lawyer), Some(fx.lawyer)).await;
        assert_eq!(response.status(), StatusCode::OK);
        let rows = json(response).await;
        rows.as_array()
            .unwrap()
            .iter()
            .map(|row| row["code"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(list("").await, ["ZZ"]);
    assert_eq!(
        list("?within=ZZ-EXAMPLE").await,
        ["ZZ-EXAMPLE-COURT", "ZZ-EXAMPLE-COURT-MAIN"]
    );

    let path = format!("/app/api/projects/{}/jurisdiction", fx.project);
    let point_at = |code: &str| {
        let body = serde_json::json!({ "code": code });
        fx.write("PUT", &path, fx.lawyer, body)
    };
    assert_eq!(
        point_at("ZZ-EXAMPLE-COURT-MAIN").await.status(),
        StatusCode::NO_CONTENT
    );
    assert!(point_at("ZZ-NOWHERE").await.status().is_client_error());

    let page = fx
        .get(
            "/app/projects/synthetic-onboarding",
            Some(Role::Lawyer),
            Some(fx.lawyer),
        )
        .await;
    let status = page.status();
    let html = String::from_utf8(
        page.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert_eq!(status, StatusCode::OK, "{html}");
    for expected in [
        "Example Courthouse",
        "Example County Court · Example County",
        "12 Main St",
        "Open in OpenStreetMap",
    ] {
        assert!(html.contains(expected), "{expected}");
    }
}
