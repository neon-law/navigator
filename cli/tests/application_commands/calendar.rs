//! Calendar search and Deadline reconciliation through the binary, site and PostgreSQL.
use crate::live::LiveSite;
use assert_cmd::Command;
use serde_json::Value;
use std::sync::Arc;
use store::application_store::ApplicationStore;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calendar_search_reads_session_and_project_events_and_keeps_unmirrored_deadlines() {
    store::test_support::with_postgres(async {
        let db = ApplicationStore::uninitialized();
        store::test_support::seed_compiled_brands_postgres(&db).await;
        let firm = store::brands::find_by_key(&db, "neon").await.unwrap().unwrap().firm_id.unwrap();
        let providers = Arc::new(portal::integrations::FakeIntegrations::new());
        let site = LiveSite::start_with_providers(Some(firm), None, true, Some(providers.clone())).await;
        sqlx::query("INSERT INTO person_firm_role(person_id,firm_id,membership) VALUES ($1,$2,'lawyer') ON CONFLICT DO NOTHING")
            .bind(site.lawyer).bind(firm).execute(site.pg.pool()).await.unwrap();
        let person = store::persons::find_by_id(&db,site.lawyer).await.unwrap().unwrap();
        let start = "2099-05-01T10:00:00Z";
        let end = "2099-05-01T11:00:00Z";
        providers.attorney_calendars.record(&person.email,start.parse().unwrap(),end.parse().unwrap(),Some("Personal appointment"));
        providers.attorney_calendars.record("other@example.test",start.parse().unwrap(),end.parse().unwrap(),Some("Unrelated appointment"));
        let created = site.json(&["deadline","create","--title","Synthetic response","--due-at",start,"--authority-kind","internal","--calendar-role","firm","--category","call"]);
        let search = || {
            Command::cargo_bin("navigator").unwrap().env("NAVIGATOR_CREDENTIALS_FILE",&site.credentials)
                .args(["calendar","search","--host",&site.host,"--start",start,"--end",end,"--project",&site.project.code])
                .output().unwrap()
        };
        let result = search();
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["deadlines"][0]["id"],created["id"],"{report}");
        assert_eq!(report["personal"].as_array().unwrap().len(),1);
        assert_eq!(report["personal"][0]["summary"],"Personal appointment");
        assert!(result.status.success(), "{report}");
        assert_eq!(report["project"].as_array().unwrap().len(), 1, "{report}");
        assert!(report["project"][0]["summary"].as_str().unwrap().contains("Synthetic response"));
        let calendar_id = providers.calendar.calendars()[0].id.clone();
        let stored = providers.calendar.events(&calendar_id);
        providers.calendar.remove_event(&calendar_id,&stored[0].id);
        providers.attorney_calendars.deny_scope(&person.email);
        let result = search();
        assert!(!result.status.success());
        let gap: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(gap["personal"]["unreadable"][0]["missing"],"scope");
        assert_eq!(gap["deadlines"][0]["id"],created["id"]);
        assert!(gap["project"].as_array().unwrap().is_empty());
        sqlx::query("UPDATE project SET calendar_id=NULL WHERE id=$1").bind(site.project.id).execute(site.pg.pool()).await.unwrap();
        site.navigator(&["deadline","sync"]).assert().success();
        site.navigator(&["deadline","sync"]).assert().success();
        assert_eq!(providers.calendar.calendars().len(), 1);
        assert!(providers.calendar.events(&calendar_id).is_empty(), "an event deleted in Google is not recreated");
        assert!(providers.calendar.events("primary").is_empty());
        let id: uuid::Uuid = created["id"].as_str().unwrap().parse().unwrap();
        let (status, notes): (String, Option<String>) = sqlx::query_as("SELECT status, description FROM project_deadlines WHERE id=$1")
            .bind(id).fetch_one(site.pg.pool()).await.unwrap();
        assert_eq!(status, store::project_deadlines::STATUS_CANCELLED);
        assert!(notes.is_some_and(|notes| notes.contains("Deleted in Google Calendar on ")));
    }).await;
}
