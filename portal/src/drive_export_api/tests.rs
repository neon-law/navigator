use super::*;
use cloud::drive::FakeExportDrive;
use store::application_store::ApplicationStore;
use store::persons::Role;
use store::test_support::with_required_postgres;

const DRIVE: &str = "synthetic-export-drive";
const SHA: &str = "0123456789abcdef0123456789abcdef01234567";

async fn api_state() -> ApiState {
    let app = crate::test_support::app_state(ApplicationStore::uninitialized()).await;
    ApiState {
        jev: None,
        application_store: app.application_store,
        email: app.email,
        bootstrap_owner_email: app.bootstrap_owner_email,
        bootstrap_company: "Synthetic Firm".into(),
        questionnaire_runtime: app.questionnaire_runtime,
        storage: app.storage,
        workflow_runtime: app.workflow_runtime,
        assets_storage: app.assets_storage,
        forms_registry: app.forms_registry,
        signature_provider: app.signature_provider,
        contract_reviewer: app.contract_reviewer,
        integration_providers: app.integration_providers,
        billing_provider: app.billing_provider,
        canonical_base_url: None,
    }
}

async fn matter(state: &ApiState) -> Project {
    let db = &state.application_store;
    store::test_support::seed_compiled_brands_postgres(db).await;
    let brand = format!("export{}", &Uuid::new_v4().simple().to_string()[..8]);
    let (firm, _) = store::test_support::seed_firm_with_new_brand(db, &brand).await;
    store::test_support::seed_project_on_firm(db, Some(firm), "Synthetic matter").await
}

async fn file(state: &ApiState, project: Uuid) -> store::assets::Asset {
    let filed = store::assets::file_revision(
        &state.application_store,
        &state.storage,
        &store::documents::IngestArgs {
            project_id: project,
            source: "upload",
            filename: "notice.txt",
            kind: "unclassified",
            content_type: "text/plain",
            description: None,
            visibility: store::documents::visibility::INTERNAL,
            secondary_storage_key: None,
        },
        &store::documents::DocumentIdentity {
            slug: Some("notice.txt"),
            ..Default::default()
        },
        project.as_bytes(),
    )
    .await
    .unwrap();
    let id = match filed {
        store::assets::Filed::Revision(document) => document.asset_id,
        store::assets::Filed::Unchanged { asset_id } => asset_id,
    };
    store::assets::find_by_id(&state.application_store, id)
        .await
        .unwrap()
        .unwrap()
}

async fn person(state: &ApiState, role: Role) -> Uuid {
    store::persons::create(
        &state.application_store,
        &store::persons::NewPerson::with_role(
            "Synthetic Person",
            format!("export-{}@example.test", Uuid::now_v7().simple()),
            role,
        ),
    )
    .await
    .unwrap()
    .id
}

fn scope(project: &Project, run_key: &str) -> DriveExportScope {
    DriveExportScope {
        project_id: project.id,
        project_code: project.code.clone(),
        commit_sha: SHA.into(),
        run_key: run_key.into(),
    }
}

async fn choose_drive(state: &ApiState, project: &Project) {
    store::firms::set_export_drive(
        &state.application_store,
        Role::Owner,
        None,
        project.firm_id.unwrap(),
        DRIVE,
        None,
    )
    .await
    .unwrap();
}

/// Poll as the CD run does until the export ends.
async fn poll(state: &ApiState, scope: &DriveExportScope, drives: &FakeExportDrive) -> ExportRun {
    for _ in 0..1200 {
        let run = start_with(state, scope, Arc::new(drives.clone()))
            .await
            .unwrap();
        if run.status != RunStatus::Running {
            return run;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the export never ended");
}

fn lawyer(person: Option<Uuid>) -> LawyerSession {
    let mut session = crate::SessionData::fresh("lawyer@example.test", Role::Lawyer);
    session.person_id = person;
    LawyerSession(session)
}

#[tokio::test]
async fn a_cd_run_exports_its_own_project_and_a_lawyer_reads_the_result() {
    with_required_postgres(async {
        let state = api_state().await;
        let project = matter(&state).await;
        file(&state, project.id).await;
        let drives = FakeExportDrive::default();

        let first = scope(&project, "7.1");
        let run = poll(&state, &first, &drives).await;
        assert_eq!(run.status, RunStatus::NoDestination);
        assert!(drives.files().is_empty());

        choose_drive(&state, &project).await;
        assert_eq!(
            poll(&state, &first, &drives).await,
            run,
            "a finished run stays finished"
        );

        let second = scope(&project, "8.1");
        let run = poll(&state, &second, &drives).await;
        assert_eq!((run.status, run.report.copied), (RunStatus::Exported, 1));
        assert_eq!(drives.files().len(), 1);

        let person = person(&state, Role::Lawyer).await;
        store::firms::add_membership(
            &state.application_store,
            &store::firms::NewPersonFirmRole {
                firm_id: project.firm_id.unwrap(),
                person_id: person,
                membership: store::firms::FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        let read = |person, commit: &str| {
            latest(
                State(state.clone()),
                lawyer(person),
                Path(project.id),
                Query(LatestQuery {
                    commit: commit.into(),
                }),
            )
        };
        assert!(matches!(
            read(Some(person), SHA).await,
            Err(ApiError::NotFound)
        ));
        store::participation::add_participant(
            &state.application_store,
            &store::participation::AddParticipantCommand {
                project_id: project.id,
                person_id: person,
                dri: store::participation::DriRequest::Unchanged,
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        let shown = read(Some(person), SHA).await.unwrap();
        assert_eq!(shown.status(), axum::http::StatusCode::OK);
        let malformed = read(Some(person), "main").await.unwrap();
        assert_eq!(malformed.status(), axum::http::StatusCode::BAD_REQUEST);
        assert!(matches!(
            read(Some(person), &"f".repeat(40)).await,
            Err(ApiError::NotFound)
        ));
    })
    .await;
}

#[tokio::test]
async fn a_run_waits_its_turn_and_a_refusal_ends_it() {
    with_required_postgres(async {
        let state = api_state().await;
        let project = matter(&state).await;
        file(&state, project.id).await;
        choose_drive(&state, &project).await;
        let drives = FakeExportDrive::default();
        let waiting = scope(&project, "7.1");

        let lock = drive_export::try_lock(project.id).await.unwrap();
        let run = start_with(&state, &waiting, Arc::new(drives.clone()))
            .await
            .unwrap();
        assert_eq!(run.status, RunStatus::Running);
        assert!(drives.files().is_empty());
        drop(lock);

        drives.allow_outside_sharing(true);
        let run = poll(&state, &waiting, &drives).await;
        assert_eq!(run.status, RunStatus::Refused);
        assert!(drives.files().is_empty());
    })
    .await;
}

#[tokio::test]
async fn only_a_drive_export_session_starts_an_export() {
    with_required_postgres(async {
        let state = api_state().await;
        let session = crate::SessionData::fresh("owner@example.test", Role::Owner);
        let refused = start(State(state.clone()), AuthedSession(session.clone())).await;
        assert!(matches!(refused, Err(ApiError::Forbidden)));

        let mut scoped = session;
        let mut missing = scope(&matter(&state).await, "7.1");
        missing.project_id = Uuid::now_v7();
        scoped.scope = Some(SessionScope::DriveExport(missing));
        let refused = start(State(state), AuthedSession(scoped)).await;
        assert!(matches!(refused, Err(ApiError::NotFound)));
    })
    .await;
}

/// A governed expunge can leave the document's row in place. Its Drive copy
/// still leaves, and a later export does not bring it back.
#[tokio::test]
async fn an_expunged_document_does_not_return_to_drive() {
    with_required_postgres(async {
        let state = api_state().await;
        let project = matter(&state).await;
        let asset = file(&state, project.id).await;
        choose_drive(&state, &project).await;
        let drives = FakeExportDrive::default();
        poll(&state, &scope(&project, "7.1"), &drives).await;
        assert_eq!(drives.files().len(), 1);

        let admin = person(&state, Role::Admin).await;
        crate::expunge::expunge(
            &state.application_store,
            &state.storage,
            crate::expunge::ExpungeRequest {
                project_id: project.id,
                path: "notice.txt",
                category: store::expunge_records::CATEGORY_PRIVILEGE,
                authorized_by: admin,
                storage_keys: crate::expunge::storage_keys_for_asset(&asset),
                note: None,
            },
        )
        .await
        .unwrap();
        let removed = drive_export::remove_all_purged(&state.application_store, &drives)
            .await
            .unwrap();
        assert_eq!(removed, 1);
        assert!(drives.files().is_empty());

        let run = poll(&state, &scope(&project, "8.1"), &drives).await;
        assert_eq!((run.status, run.report.copied), (RunStatus::Exported, 0));
        assert!(drives.files().is_empty());
    })
    .await;
}

/// A Firm that chose no drive gets a recorded answer, not an error.
#[tokio::test]
async fn an_export_without_a_drive_ends_at_once() {
    with_required_postgres(async {
        let state = api_state().await;
        let mut session = crate::SessionData::fresh("synthetic-ci", Role::Lawyer);
        session.scope = Some(SessionScope::DriveExport(scope(
            &matter(&state).await,
            "7.1",
        )));
        let ended = start(State(state), AuthedSession(session)).await.unwrap();
        assert_eq!(ended.status(), axum::http::StatusCode::OK);
        let ended = axum::body::to_bytes(ended.into_body(), usize::MAX)
            .await
            .unwrap();
        let ended: serde_json::Value = serde_json::from_slice(&ended).unwrap();
        assert_eq!(ended["status"], serde_json::json!(RunStatus::NoDestination));
    })
    .await;
}

/// A Project outside any Firm has no drive to export to.
#[tokio::test]
async fn a_project_without_a_firm_ends_at_once() {
    with_required_postgres(async {
        let state = api_state().await;
        let db = &state.application_store;
        store::test_support::seed_compiled_brands_postgres(db).await;
        let project = store::test_support::seed_project_on_firm(db, None, "Unowned matter").await;
        let drives = FakeExportDrive::default();
        let run = poll(&state, &scope(&project, "7.1"), &drives).await;
        assert_eq!(run.status, RunStatus::NoDestination);
    })
    .await;
}

/// Two polls can both see a run as open. The one that gets the lock second
/// finds it finished and copies nothing.
#[tokio::test]
async fn a_run_that_finished_while_waiting_is_not_repeated() {
    with_required_postgres(async {
        let state = api_state().await;
        let project = matter(&state).await;
        file(&state, project.id).await;
        let scope = scope(&project, "7.1");
        drive_export::begin(project.id, "7.1", SHA).await.unwrap();
        let ended = drive_export::finish(project.id, "7.1", Err(DriveExportError::TimedOut))
            .await
            .unwrap();
        let lock = drive_export::try_lock(project.id).await.unwrap().unwrap();
        let drives = FakeExportDrive::default();
        let shared = Arc::new(drives.clone());
        let run = start_locked(&state, &scope, project, DRIVE.into(), lock, shared)
            .await
            .unwrap();
        assert_eq!(run, ended);
        assert!(drives.files().is_empty());
    })
    .await;
}

/// An outage at any read fails the poll, so the CD run asks again.
#[tokio::test]
async fn an_unreadable_record_is_reported_as_an_outage() {
    with_required_postgres(async {
        let state = api_state().await;
        let project = matter(&state).await;
        let pg = PostgresDb::application().await.unwrap();
        for table in ["project", "drive_export_run", "firm_drive_settings"] {
            store::test_support::hide_table(&pg, table).await;
            let run = start_with(
                &state,
                &scope(&project, "7.1"),
                Arc::new(FakeExportDrive::default()),
            )
            .await;
            assert!(matches!(run, Err(ApiError::Db(_))), "{table}");
            store::test_support::restore_table(&pg, table).await;
        }
    })
    .await;
}

/// Work that cannot start or cannot save its outcome leaves the run open for
/// the next poll.
#[tokio::test]
async fn an_outage_during_the_work_leaves_the_run_open() {
    with_required_postgres(async {
        let state = api_state().await;
        let project = matter(&state).await;
        let begun = drive_export::begin(project.id, "7.1", SHA).await.unwrap();
        assert_eq!(begun.status, RunStatus::Running);

        let pg = PostgresDb::application().await.unwrap();
        store::test_support::hide_table(&pg, "drive_export_run").await;
        record(project.id, "7.1", Err(DriveExportError::TimedOut)).await;
        store::test_support::restore_table(&pg, "drive_export_run").await;

        let away = PostgresDb::connect((*pg.pool().connect_options()).clone())
            .await
            .unwrap();
        away.pool().close().await;
        let never = async { panic!("no work starts without its database") };
        carry_out(away, Box::pin(never)).await;

        let still = drive_export::begin(project.id, "7.1", SHA).await.unwrap();
        assert_eq!(still.status, RunStatus::Running);
    })
    .await;
}
