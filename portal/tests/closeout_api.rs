//! Project closeout doors: the preview reads and mutates nothing, a close
//! without a plan is refused with the preview table, a close with a plan
//! commits the dispositions and the close together, and reconcile reports
//! then applies the same receipted dispositions to a Project that already
//! closed under the pre-cascade behavior.

use axum::body::Body;
use axum::http::{header, Request};
use axum::Router;
use portal::SessionData;
use serde_json::{json, Value};
use store::persons::{NewPerson, Role};
use store::test_support::with_postgres;
use tower::ServiceExt;
use uuid::Uuid;

struct Fixture {
    app: Router,
    project_id: Uuid,
    lawyer: SessionData,
}

async fn fixture(name: &str) -> Fixture {
    let application_store = store::application_store::ApplicationStore::uninitialized();
    store::test_support::seed_compiled_brands_postgres(&application_store).await;
    let project_id = store::test_support::seed_project_on_firm(&application_store, None, name)
        .await
        .id;
    let lawyer = store::persons::create(
        &application_store,
        &NewPerson::with_role(
            "Closeout Lawyer",
            "closeout-lawyer@example.com",
            Role::Lawyer,
        ),
    )
    .await
    .unwrap();
    let app = portal::router(portal::test_support::app_state(application_store).await);
    Fixture {
        app,
        project_id,
        lawyer: SessionData {
            person_id: Some(lawyer.id),
            ..SessionData::fresh("closeout-lawyer@example.com", Role::Lawyer)
        },
    }
}

/// One open Task and one open Deadline, with the FK evidence the schema
/// demands, seeded the way the store's closeout fixtures seed them.
async fn seed_open_items(fixture: &Fixture) -> (Uuid, Uuid) {
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let project = fixture.project_id;
    let actor = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Actor',$2,'lawyer')",
    )
    .bind(actor)
    .bind(format!("{actor}@example.com"))
    .execute(pg.pool())
    .await
    .unwrap();

    let task = Uuid::now_v7();
    let mut tx = pg.pool().begin().await.unwrap();
    sqlx::query(
        "SELECT set_config('navigator.project_task_actor',$1,true), \
         set_config('navigator.project_task_event_kind','created',true)",
    )
    .bind(actor.to_string())
    .execute(&mut *tx)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO project_task (id, project_id, title, state, inserted_at, updated_at) \
         VALUES ($1,$2,'Confirm the filing','todo',now(),now())",
    )
    .bind(task)
    .bind(project)
    .execute(&mut *tx)
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let document = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO asset \
         (id, storage_key, content_type, byte_size, sha256_hex, project_id, kind, metadata) \
         VALUES ($1,'blobs/deadline','application/pdf',1,'deadline',$2,'deadline','{}')",
    )
    .bind(document)
    .bind(project)
    .execute(pg.pool())
    .await
    .unwrap();
    let deadline = Uuid::now_v7();
    sqlx::query(
        "INSERT INTO project_deadlines \
         (id, project_id, title, description, owner_person_id, due_at, authority_kind, \
          authority, source, source_document_id, status, calendar_role, inserted_at, updated_at) \
         VALUES ($1,$2,'Answer date','Confirm the answer date.',$3, \
          '2026-12-20T04:00:00Z','court_order','reviewed authority','synthetic review',$4, \
          'open','firm',now(),now())",
    )
    .bind(deadline)
    .bind(project)
    .bind(actor)
    .bind(document)
    .execute(pg.pool())
    .await
    .unwrap();
    (task, deadline)
}

/// Verified pitch-offboarding evidence (a filed asset) so a pitch close is
/// admitted.
async fn make_closeable(project: Uuid) {
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    sqlx::query(
        "INSERT INTO asset \
         (id, storage_key, content_type, byte_size, sha256_hex, project_id, kind, visibility) \
         VALUES ($1,'blobs/closeout','application/pdf',1,'closeout',$2,'offboarding','internal')",
    )
    .bind(Uuid::now_v7())
    .bind(project)
    .execute(pg.pool())
    .await
    .unwrap();
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    session: &SessionData,
    body: Value,
) -> (u16, Value) {
    let response = app
        .clone()
        .oneshot(
            Request::builder()
                .method(method)
                .uri(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .extension(session.clone())
                .body(Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
        )
        .await
        .unwrap();
    let status = response.status().as_u16();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, value)
}

/// The MVCC row versions of every row the preview must not touch: the
/// Project, its Tasks, and its Deadlines.
async fn row_versions(project: Uuid) -> Vec<i64> {
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    let mut versions = sqlx::query_scalar(
        "SELECT xmin::text::bigint FROM project WHERE id=$1 \
         UNION ALL SELECT xmin::text::bigint FROM project_task WHERE project_id=$1 \
         UNION ALL SELECT xmin::text::bigint FROM project_deadlines WHERE project_id=$1 \
         ORDER BY 1",
    )
    .bind(project)
    .fetch_all(pg.pool())
    .await
    .unwrap();
    versions.sort_unstable();
    versions
}

#[tokio::test]
async fn preview_door_returns_the_table_and_touches_no_row_version() {
    with_postgres(async {
        let f = fixture("Preview door").await;
        let (task, _) = seed_open_items(&f).await;
        let uri = format!("/app/api/projects/{}/closeout/preview", f.project_id);
        let before = row_versions(f.project_id).await;

        let (status, body) = send(&f.app, "GET", &uri, &f.lawyer, Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(body["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(body["tasks"][0]["id"], json!(task));
        assert_eq!(body["tasks"][0]["proposed_decision"], "retire");
        assert_eq!(body["deadlines"].as_array().map(Vec::len), Some(1));
        assert_eq!(body["deadlines"][0]["proposed_decision"], "retire");
        assert_eq!(body["unproposed"].as_array().map(Vec::len), Some(0));

        assert_eq!(
            row_versions(f.project_id).await,
            before,
            "the preview mutates no row version"
        );
    })
    .await;
}

#[tokio::test]
async fn close_without_a_plan_is_refused_with_the_preview_table() {
    with_postgres(async {
        let f = fixture("Planless close").await;
        seed_open_items(&f).await;
        make_closeable(f.project_id).await;
        let uri = format!("/app/api/projects/{}/lifecycle", f.project_id);
        let before = row_versions(f.project_id).await;

        let (status, body) = send(
            &f.app,
            "POST",
            &uri,
            &f.lawyer,
            json!({ "transition": "close", "reason": "pitch_declined" }),
        )
        .await;
        assert_eq!(status, 400, "{body}");
        assert_eq!(body["error"], "closeout_plan_required");
        assert_eq!(body["preview"]["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            body["preview"]["deadlines"].as_array().map(Vec::len),
            Some(1)
        );
        assert!(
            body["message"].as_str().unwrap().contains("retire"),
            "the refusal message carries the proposed-disposition table"
        );

        assert_eq!(
            row_versions(f.project_id).await,
            before,
            "the refusal mutates no row version"
        );
    })
    .await;
}

#[tokio::test]
async fn close_with_a_plan_commits_the_dispositions_and_the_close_together() {
    with_postgres(async {
        let f = fixture("Planned close").await;
        let (task, deadline) = seed_open_items(&f).await;
        make_closeable(f.project_id).await;
        let uri = format!("/app/api/projects/{}/lifecycle", f.project_id);

        let (status, body) = send(
            &f.app,
            "POST",
            &uri,
            &f.lawyer,
            json!({
                "transition": "close",
                "reason": "pitch_declined",
                "closeout": {
                    "closeout_id": Uuid::now_v7(),
                    "closeout_reason": "matter closed",
                    "deadlines": [
                        { "deadline_id": deadline, "decision": "retire" }
                    ],
                    "expected_open_task_ids": [task],
                },
            }),
        )
        .await;
        assert_eq!(status, 200, "{body}");
        assert_eq!(body["status"], "closed");

        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let (deleted, state): (Option<chrono::DateTime<chrono::Utc>>, String) =
            sqlx::query_as("SELECT deleted_at, state FROM project_task WHERE id=$1")
                .bind(task)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert!(deleted.is_some(), "the retired Task leaves active lists");
        assert_eq!(state, "todo", "retired work keeps its state");
        let (deadline_status, receipt): (String, Option<Value>) =
            sqlx::query_as("SELECT status, task_disposition FROM project_deadlines WHERE id=$1")
                .bind(deadline)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert_eq!(deadline_status, "cancelled");
        assert_eq!(receipt.as_ref().unwrap()["decision"], "retire");
        assert_eq!(
            receipt.as_ref().unwrap()["actor_person_id"],
            json!(f.lawyer.person_id.unwrap()),
            "the acting lawyer is the disposition actor"
        );
    })
    .await;
}

#[tokio::test]
async fn reconcile_reports_then_applies_receipted_dispositions() {
    with_postgres(async {
        let f = fixture("Reconcile door").await;
        let (task, deadline) = seed_open_items(&f).await;
        // A Project closed under the pre-cascade behavior: the row moved and
        // the open items stayed exactly as they were.
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        sqlx::query("UPDATE project SET status='closed', closed_at=now() WHERE id=$1")
            .bind(f.project_id)
            .execute(pg.pool())
            .await
            .unwrap();

        let get_uri = format!("/app/api/projects/{}/closeout/reconcile", f.project_id);
        let (status, report) = send(&f.app, "GET", &get_uri, &f.lawyer, Value::Null).await;
        assert_eq!(status, 200);
        assert_eq!(report["project_status"], "closed");
        assert_eq!(report["tasks"].as_array().map(Vec::len), Some(1));
        assert_eq!(report["deadlines"].as_array().map(Vec::len), Some(1));

        let (status, applied) = send(
            &f.app,
            "POST",
            &get_uri,
            &f.lawyer,
            json!({ "apply": true, "closeout_reason": "reconciling a legacy close" }),
        )
        .await;
        assert_eq!(status, 200, "{applied}");
        assert_eq!(applied["retired_task_ids"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            applied["applied_deadline_receipts"]
                .as_array()
                .map(Vec::len),
            Some(1)
        );

        // The receipts are identical in shape to closeout receipts: the
        // retired Task carries a disposition row and a `retired` event; the
        // retired Deadline carries its receipt JSON on the row.
        let (deleted, receipts): (Option<chrono::DateTime<chrono::Utc>>, i64) = sqlx::query_as(
            "SELECT deleted_at, \
             (SELECT count(*) FROM project_task_dispositions d WHERE d.task_id=project_task.id) \
             FROM project_task WHERE id=$1",
        )
        .bind(task)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        assert!(deleted.is_some());
        assert_eq!(receipts, 1);
        let events: i64 =
            sqlx::query_scalar("SELECT count(*) FROM project_task_events WHERE project_task_id=$1 AND event_kind='retired'")
                .bind(task)
                .fetch_one(pg.pool())
                .await
                .unwrap();
        assert_eq!(events, 1);
        let (deadline_status, receipt): (String, Option<Value>) = sqlx::query_as(
            "SELECT status, task_disposition FROM project_deadlines WHERE id=$1",
        )
        .bind(deadline)
        .fetch_one(pg.pool())
        .await
        .unwrap();
        assert_eq!(deadline_status, "cancelled");
        assert_eq!(receipt.as_ref().unwrap()["decision"], "retire");

        // A second apply mints a fresh closeout id against already-receipted
        // rows: the tasks are already retired, the deadlines re-read their
        // receipts (same decision), and the report names itself a replay.
        let (_, replayed) = send(
            &f.app,
            "POST",
            &get_uri,
            &f.lawyer,
            json!({ "apply": true }),
        )
        .await;
        assert_eq!(
            replayed["retired_task_ids"].as_array().map(Vec::len),
            Some(0),
            "a replay applies nothing twice"
        );
        assert_eq!(replayed["replayed"], true);
    })
    .await;
}
