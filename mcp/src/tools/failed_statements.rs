//! Every tool reports a database failure, whichever of its statements fails.

use std::sync::Arc;

use chrono::NaiveDate;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{docket, formation, notation_handoff, overdue, time};
use crate::principal::Principal;
use crate::server::McpState;
use crate::test_fixtures::FirmMatter;

/// Fail each statement of one tool call in turn. Answers the statements whose
/// failure the caller was not told about. `arguments` runs once per attempt,
/// so a writer can use a fresh request ID each time.
async fn unreported(
    pg: &store::postgres::PostgresDb,
    storage: &Arc<dyn cloud::StorageService>,
    principal: &Principal,
    name: &'static str,
    arguments: &dyn Fn() -> Value,
) -> Vec<String> {
    let mut state = McpState::new(
        pg.clone().into(),
        Arc::new(workflows::InMemoryRuntime::new()),
    );
    state.storage = Some(storage.clone());
    super::dispatch_single(&state, Some(principal), name, &arguments(), true, true)
        .await
        .unwrap_or_else(|error| panic!("{name} succeeds unharmed: {error}"));
    store::faulty_postgres::unreported_failures(pg, &mut |db, _| {
        let mut state = McpState::new(db, Arc::new(workflows::InMemoryRuntime::new()));
        state.storage = Some(storage.clone());
        let (principal, arguments) = (principal.clone(), arguments());
        Box::pin(async move {
            super::dispatch_single(&state, Some(&principal), name, &arguments, true, true)
                .await
                .is_err()
        })
    })
    .await
}

fn memory() -> Arc<dyn cloud::StorageService> {
    Arc::new(store::test_support::MemoryStorage::default())
}

async fn client(db: &store::application_store::ApplicationStore) -> Uuid {
    store::persons::create(
        db,
        &store::persons::NewPerson::new("Sample Client", crate::test_fixtures::email()),
    )
    .await
    .unwrap()
    .id
}

/// A matter with a second timekeeper, a case, a Deadline, and a Notation that
/// has moved once.
struct Records {
    matter: FirmMatter,
    colleague: Uuid,
    case: Uuid,
    evidence: Uuid,
    notation: Uuid,
}

#[allow(clippy::too_many_lines)]
async fn records() -> Records {
    let matter = crate::test_fixtures::firm_matter().await;
    crate::test_fixtures::wear_published_brand(&matter).await;
    let (db, project) = (&matter.db, matter.project);
    let colleague = store::persons::create(
        db,
        &store::persons::NewPerson::with_role(
            "Synthetic Colleague",
            crate::test_fixtures::email(),
            store::persons::Role::Lawyer,
        ),
    )
    .await
    .unwrap()
    .id;
    crate::test_fixtures::participate(db, project, colleague).await;
    let evidence = store::test_support::seed_body_asset(db, b"synthetic order").await;
    for (statement, id, owner) in [
        (
            "INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1, $2, 'lawyer')",
            colleague,
            matter.firm,
        ),
        (
            "UPDATE person_firm_role SET is_principal=true WHERE person_id=$1 AND firm_id=$2",
            matter.lawyer,
            matter.firm,
        ),
        (
            "UPDATE asset SET project_id=$2 WHERE id=$1",
            evidence,
            project,
        ),
    ] {
        sqlx::query(statement)
            .bind(id)
            .bind(owner)
            .execute(matter.pg.pool())
            .await
            .unwrap();
    }
    let case = store::cases::open_case(
        db,
        &store::cases::NewCase {
            project_id: project,
            caption: "Sample v. Example",
            forum: None,
            jurisdiction: None,
            docket_number: None,
            judge: None,
            posture: "defendant",
        },
    )
    .await
    .unwrap()
    .id;
    store::statutory_deadlines::record(
        db,
        &store::statutory_deadlines::NewStatutoryDeadline {
            project_id: project,
            kind: "filing",
            trigger_on: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            due_on: NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
            statute: "Synthetic Code § 1",
            source: "sample",
        },
    )
    .await
    .unwrap();
    let template = store::templates::save_version(
        db,
        None,
        "sample__handoff",
        store::templates::Version {
            title: "Sample Handoff".into(),
            respondent_type: "person".into(),
            asset_id: Some(store::test_support::seed_body_asset(db, b"synthetic form").await),
            form_code: None,
            kind: Some("onboarding".into()),
            source_commit_sha: None,
        },
    )
    .await
    .unwrap()
    .into_model()
    .id;
    let notation = store::notations::create(
        db,
        &store::notations::NewNotation::new(template, client(db).await, project, "lawyer_review"),
    )
    .await
    .unwrap()
    .id;
    store::notation_events::append_event(
        db,
        store::notation_events::TransitionRecord {
            notation_id: notation,
            acting_person_id: Some(matter.lawyer),
            machine_kind: store::notation_events::MACHINE_WORKFLOW,
            from_state: "BEGIN",
            to_state: "lawyer_review",
            condition: "submitted",
            payload_json: None,
            recorded_at: "2026-01-15T00:00:00Z",
        },
    )
    .await
    .unwrap();
    Records {
        matter,
        colleague,
        case,
        evidence,
        notation,
    }
}

#[tokio::test]
async fn a_lawyers_tools_report_every_failed_statement() {
    store::test_support::with_postgres(async {
        let r = records().await;
        let mut lawyer = Principal::new(r.matter.email.clone());
        lawyer.formation_project = Some(r.matter.project);
        let project = json!({"project_id": r.matter.project});
        let storage = memory();
        for (name, arguments) in [
            ("project_status", project.clone()),
            ("list_deadlines", json!({})),
            ("list_projects", json!({})),
            ("show_person", json!({"name": "Synthetic"})),
            ("list_entities", json!({})),
            (
                notation_handoff::NAME,
                json!({"project_id": r.matter.project, "target": {"notation_id": r.notation}}),
            ),
            (
                notation_handoff::NAME,
                json!({"project_id": r.matter.project,
                    "target": {"template_code": "sample__handoff"}}),
            ),
        ] {
            let silent =
                unreported(&r.matter.pg, &storage, &lawyer, name, &|| arguments.clone()).await;
            assert_eq!(silent, Vec::<String>::new(), "{name}");
        }
    })
    .await;
}

#[tokio::test]
async fn a_firm_connectors_tools_report_every_failed_statement() {
    store::test_support::with_postgres(async {
        let r = records().await;
        let mut connector = Principal::new(r.matter.email.clone());
        connector.firm_id = Some(r.matter.firm);
        let project = r.matter.project;
        let storage = memory();
        let record_time = || {
            json!({"project_id": project, "request_id": Uuid::new_v4(), "minutes": 12,
                "performed_on": "2026-01-15", "narrative": "Review a synthetic filing",
                "charge": "no-charge", "timekeeper_id": r.colleague})
        };
        let record_entry = || {
            json!({"project_id": project, "case_id": r.case, "request_id": Uuid::new_v4(),
                "number_pending": true, "kind": "order", "title": "Synthetic order",
                "document_id": r.evidence})
        };
        let sweep = async |name, arguments: &dyn Fn() -> Value| {
            let silent = unreported(&r.matter.pg, &storage, &connector, name, arguments).await;
            assert_eq!(silent, Vec::<String>::new(), "{name}");
        };
        sweep(time::RECORD, &record_time).await;
        let entry: Uuid = sqlx::query_scalar("SELECT id FROM time_entry LIMIT 1")
            .fetch_one(r.matter.pg.pool())
            .await
            .unwrap();
        // An edit that changes nothing is refused, so each one differs.
        let edits = std::cell::Cell::new(0_u32);
        sweep(time::EDIT, &|| {
            edits.set(edits.get() + 1);
            json!({"project_id": project, "entry_id": entry,
                "narrative": format!("Review synthetic filing {}", edits.get())})
        })
        .await;
        sweep(time::LIST, &|| json!({"project_id": project})).await;
        sweep(time::RATE, &|| {
            json!({"project_id": project, "performed_on": "2026-01-15",
                "timekeeper_id": r.colleague})
        })
        .await;
        sweep(docket::RECORD, &record_entry).await;
        sweep(
            docket::LIST,
            &|| json!({"project_id": project, "case_id": r.case}),
        )
        .await;
        // A failed read of one Task is that item's own refusal, not the call's.
        let complete = || {
            json!({"preview": true, "items": [{"project_id": project, "id": Uuid::nil(),
                "kind": "task", "verification_note": "Synthetic"}]})
        };
        let silent = unreported(
            &r.matter.pg,
            &storage,
            &connector,
            overdue::COMPLETE,
            &complete,
        )
        .await;
        assert!(
            silent
                .iter()
                .all(|statement| statement.contains("FROM project_task WHERE id=$1")),
            "{silent:?}"
        );
        sweep("list_projects", &|| json!({})).await;
    })
    .await;
}

/// Drop the failures a formation covers: the bundled questionnaire stands in
/// for an unreadable body, and a refused admission check is tried again.
fn unexplained(silent: Vec<String>) -> Vec<String> {
    let covered = [
        "FROM asset r",
        "database_origin",
        "database_recovery",
        "mirror_backfill_run",
    ];
    silent
        .into_iter()
        .filter(|statement| !covered.iter().any(|name| statement.contains(name)))
        .collect()
}

#[tokio::test]
async fn a_formation_reports_every_failed_statement_and_opens_one_draft() {
    store::test_support::with_postgres(async {
        let db = crate::test_fixtures::handle();
        let storage = memory();
        store::seed::seed_canonical(&db, &storage).await.unwrap();
        let owner = client(&db).await;
        let mut principal = Principal::new("client@example.test");
        principal.person_id = Some(owner);
        let pg = db.postgres().await.unwrap();
        let silent = unreported(&pg, &storage, &principal, formation::START, &|| json!({})).await;
        assert_eq!(unexplained(silent), Vec::<String>::new());
        let brand = views::brand::brand_key().as_str();
        let drafts = store::personal_projects::formations(&pg, owner, brand)
            .await
            .unwrap();
        assert_eq!(drafts.len(), 1);
        let step = json!({"notation_id": drafts[0].id});
        let silent = unreported(&pg, &storage, &principal, formation::STEP, &|| step.clone()).await;
        assert_eq!(unexplained(silent), Vec::<String>::new());
    })
    .await;
}
