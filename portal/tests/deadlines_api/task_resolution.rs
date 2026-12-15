//! A Task's Resolution through the mounted task doors: completing without one keeps working, evidence from another
//! Project is refused with 403, and the detail read carries the history.

use super::*;

async fn document_on(project_id: Uuid) -> Uuid {
    let pg = store::postgres::PostgresDb::application().await.unwrap();
    sqlx::query_scalar(
        "INSERT INTO asset (storage_key,content_type,byte_size,sha256_hex,project_id,filename,kind) \
         VALUES ('synthetic/filed.pdf','application/pdf',1,$1,$2,'filed-answer.pdf','pleading') RETURNING id",
    )
    .bind("0".repeat(64))
    .bind(project_id)
    .fetch_one(pg.pool())
    .await
    .unwrap()
}

async fn started_task(fixture: &Fixture, title: &str) -> String {
    let tasks = format!("/app/api/projects/{}/tasks", fixture.project_id);
    let (status, task) = send(
        &fixture.app,
        "POST",
        &tasks,
        &fixture.participant,
        json!({"title": title}).to_string().into_bytes(),
    )
    .await;
    assert_eq!(status, 201, "{task}");
    let route = format!("{tasks}/{}", task["id"].as_str().unwrap());
    let (status, _) = send(
        &fixture.app,
        "POST",
        &format!("{route}/transition"),
        &fixture.participant,
        json!({"state": "in_progress"}).to_string().into_bytes(),
    )
    .await;
    assert_eq!(status, 200);
    route
}

#[tokio::test]
async fn completion_without_a_resolution_still_works_and_foreign_evidence_is_forbidden() {
    with_postgres(async {
        let fixture = fixture().await;
        let plain = started_task(&fixture, "Synthetic plain task").await;
        let (status, done) = send(&fixture.app, "POST", &format!("{plain}/transition"), &fixture.participant, json!({"state": "done"}).to_string().into_bytes()).await;
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["state"], "done");
        assert!(done["resolution"].is_null(), "{done}");

        let route = started_task(&fixture, "Synthetic filing task").await;
        let elsewhere = document_on(fixture.other_project_id).await;
        let foreign = json!({"state": "done", "resolution": {"outcome": "completed", "explanation": "Filed.",
            "evidence": [{"kind": "document", "id": elsewhere}]}});
        let (status, refused) = send(&fixture.app, "POST", &format!("{route}/transition"), &fixture.participant, foreign.to_string().into_bytes()).await;
        assert_eq!(status, 403, "{refused}");

        let filed = document_on(fixture.project_id).await;
        let own = json!({"state": "done", "resolution": {"outcome": "completed", "explanation": "Filed.",
            "evidence": [{"kind": "document", "id": filed}]}});
        let (status, _) = send(&fixture.app, "POST", &format!("{route}/resolution"), &fixture.outsider, own["resolution"].to_string().into_bytes()).await;
        assert_eq!(status, 404, "an outsider learns nothing about the task");
        let (status, done) = send(&fixture.app, "POST", &format!("{route}/transition"), &fixture.participant, own.to_string().into_bytes()).await;
        assert_eq!(status, 200, "{done}");
        assert_eq!(done["resolution"]["evidence"][0]["id"], json!(filed));
        let (status, detail) = send(&fixture.app, "GET", &route, &fixture.participant, Vec::new()).await;
        assert_eq!(status, 200, "{detail}");
        let last = detail["history"].as_array().unwrap().last().unwrap();
        assert_eq!(last["after_state"]["resolution"]["outcome"], "completed");
    })
    .await;
}
