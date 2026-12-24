//! Persist each person from a filed court service list through one DBOS job.

use std::time::Duration;

use axum::extract::{Extension, Path, State};
use axum::Json;
use dbos::sysdb::types::{WorkflowFilter, WorkflowState};
use dbos::WorkflowIdReusePolicy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use store::{
    access::MatterViewer, application_store::ApplicationStore, persons, relationship_logs,
};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};

const WORKFLOW: &str = "RecordDocketServiceContact";
const QUEUE: &str = "navigator-docket-service";

#[derive(Clone)]
pub(crate) struct Work {
    dbos: dbos::DBOS,
    workflow: dbos::WorkflowRef<Job, (), Failure>,
}

impl Work {
    pub(crate) async fn start_queue(&self) -> dbos::Result<()> {
        self.dbos
            .register_queue(
                QUEUE,
                dbos::QueueOptions {
                    concurrency: Some(2),
                    ..Default::default()
                },
                dbos::QueueConflict::UpdateIfLatestVersion,
            )
            .await?;
        Ok(())
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Job {
    project: Uuid,
    entry: Uuid,
    case_number: String,
    contact: Contact,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Contact {
    name: String,
    email: String,
    represented_party: Option<String>,
}

impl Contact {
    fn normalize(self) -> Result<Self, ApiError> {
        let name = self.name.trim().to_owned();
        let email = self.email.trim().to_ascii_lowercase();
        let represented_party = self
            .represented_party
            .map(|party| party.trim().to_owned())
            .filter(|party| !party.is_empty());
        let valid = email.split_once('@').is_some_and(|(name, domain)| {
            !name.is_empty() && domain.contains('.') && !domain.contains('@')
        });
        if name.is_empty()
            || name.len() > 300
            || !valid
            || email.len() > 254
            || email
                .chars()
                .any(|value| value.is_whitespace() || value.is_control())
            || represented_party
                .as_ref()
                .is_some_and(|party| party.len() > 600)
        {
            return Err(ApiError::DocketInvalid(
                "invalid contact on the verified court service list".into(),
            ));
        }
        Ok(Self {
            name,
            email,
            represented_party,
        })
    }
}

#[derive(Debug, Deserialize, Serialize, thiserror::Error)]
#[error("the docket service-list contact could not be recorded")]
struct Failure;

fn job_failure(_error: impl std::fmt::Display) -> dbos::Error<Failure> {
    dbos::Error::Application(Failure)
}

fn prefix(project: Uuid) -> String {
    format!("docket-service/{project}/")
}

fn key(job: &Job, identity: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(identity.as_bytes());
    if let Some(party) = &job.contact.represented_party {
        digest.update([0]);
        digest.update(party.as_bytes());
    }
    let digest = hex::encode(digest.finalize());
    format!("{}{}/{digest}", prefix(job.project), job.entry)
}

pub(crate) fn register(dbos: &dbos::DBOS, db: ApplicationStore) -> dbos::Result<Work> {
    let workflow = dbos.register_workflow(WORKFLOW, move |job: Job| {
        let db = db.clone();
        async move {
            let pg = db.postgres().await.map_err(job_failure)?;
            store::postgres::PostgresDb::with_application_db(pg, async {
                dbos::step_with(
                    "record-service-contact",
                    dbos::StepOptions {
                        max_attempts: 3,
                        interval: Duration::from_secs(1),
                        ..Default::default()
                    },
                    || async { persist(&db, &job).await },
                )
                .await
            })
            .await
            .map_err(job_failure)?
        }
    })?;
    Ok(Work {
        dbos: dbos.clone(),
        workflow,
    })
}

async fn persist(db: &ApplicationStore, job: &Job) -> dbos::Result<(), Failure> {
    let entry = store::cases::find_entry(db, job.entry)
        .await
        .map_err(job_failure)?
        .ok_or(dbos::Error::Application(Failure))?;
    let case = store::cases::for_project(db, job.project)
        .await
        .map_err(job_failure)?
        .into_iter()
        .find(|case| case.id == entry.case_id)
        .ok_or(dbos::Error::Application(Failure))?;
    let context = case
        .docket_number
        .as_deref()
        .ok_or(dbos::Error::Application(Failure))?;
    if !store::cases::same_docket_number(context, &job.case_number) {
        return Err(dbos::Error::Application(Failure));
    }
    let context = &job.case_number;
    let number = entry
        .entry_number
        .as_deref()
        .ok_or(dbos::Error::Application(Failure))?;
    let contact = &job.contact;
    let person = match persons::find_by_any_email(db, &contact.email)
        .await
        .map_err(job_failure)?
    {
        Some(person) => person,
        None => {
            persons::find_or_create(db, &persons::NewPerson::new(&contact.name, &contact.email))
                .await
                .map_err(job_failure)?
        }
    };
    let (action, detail) = if let Some(party) = contact.represented_party.as_deref() {
        (
            "appears_for",
            format!(
                "{} appears for {party} in {context}, per D.I. {number}",
                contact.name
            ),
        )
    } else {
        (
            "on_service_list",
            format!(
                "{} is on the service list in {context}, per D.I. {number}",
                contact.name
            ),
        )
    };
    let input = relationship_logs::NewRelationshipLog {
        actor_person_id: None,
        subject_type: relationship_logs::PERSON_SUBJECT.into(),
        subject_id: person.id,
        action: action.into(),
        detail,
        project_id: Some(job.project),
    };
    let digest = Sha256::digest(key(job, &person.id.to_string()).as_bytes());
    let mut id = [0_u8; 16];
    id.copy_from_slice(&digest[..16]);
    id[6] = (id[6] & 0x0f) | 0x80;
    id[8] = (id[8] & 0x3f) | 0x80;
    relationship_logs::record_once(db, Uuid::from_bytes(id), &input)
        .await
        .map_err(job_failure)?;
    Ok(())
}

async fn require_lawyer(
    state: &ApiState,
    project: Uuid,
    session: &crate::SessionData,
) -> Result<(), ApiError> {
    let viewer = store::access::matter_viewer(
        &state.application_store,
        session.person_id,
        session.role,
        project,
    )
    .await
    .map_err(ApiError::Db)?;
    if !session.role.is_lawyer_tier() || !viewer.is_some_and(MatterViewer::is_firm_side) {
        return Err(ApiError::NotFound);
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    case_number: String,
    contacts: Vec<Contact>,
}

#[derive(Serialize, Default)]
pub(crate) struct Enqueued {
    enqueued: usize,
    already_queued: usize,
}

pub(crate) async fn enqueue(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, entry)): Path<(Uuid, Uuid)>,
    engine: Option<Extension<Work>>,
    Json(input): Json<Request>,
) -> Result<Json<Enqueued>, ApiError> {
    require_lawyer(&state, project, &session).await?;
    crate::docket_api::entry_on_project(&state, project, entry)
        .await?
        .entry_number
        .ok_or_else(|| {
            ApiError::DocketInvalid("the service list needs a numbered Docket Entry".into())
        })?;
    let Extension(engine) = engine.ok_or_else(unavailable)?;
    if input.contacts.len() > 1000 {
        return Err(ApiError::DocketInvalid(
            "send no more than 1000 contacts in one request".into(),
        ));
    }
    let case_number = input.case_number.trim();
    if case_number.is_empty() || case_number.len() > 160 {
        return Err(ApiError::DocketInvalid(
            "the service list needs its court case number".into(),
        ));
    }
    let contacts = input
        .contacts
        .into_iter()
        .map(Contact::normalize)
        .collect::<Result<Vec<_>, _>>()?;
    let mut report = Enqueued::default();
    for contact in contacts {
        let job = Job {
            project,
            entry,
            case_number: case_number.to_owned(),
            contact,
        };
        let key = key(&job, &job.contact.email);
        let outcome = engine
            .workflow
            .start_with(
                job,
                dbos::StartOptions {
                    workflow_id: Some(&key),
                    workflow_id_reuse_policy: WorkflowIdReusePolicy::Reject,
                    queue: Some(dbos::QueueRequest::new(QUEUE)),
                    ..Default::default()
                },
            )
            .lift::<Failure>()
            .await;
        match outcome {
            Ok(_) => report.enqueued += 1,
            Err(dbos::Error::SystemDatabase(dbos::sysdb::Error::WorkflowIdInUse { .. })) => {
                report.already_queued += 1;
            }
            Err(_) => return Err(unavailable()),
        }
    }
    Ok(Json(report))
}

#[derive(Serialize, Default)]
pub(crate) struct Status {
    written: usize,
    pending: usize,
    failed: usize,
}

pub(crate) async fn status(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    engine: Option<Extension<Work>>,
) -> Result<Json<Status>, ApiError> {
    require_lawyer(&state, project, &session).await?;
    let Extension(engine) = engine.ok_or_else(unavailable)?;
    let rows = engine
        .dbos
        .list_workflows(&WorkflowFilter {
            workflow_id_prefixes: vec![&prefix(project)],
            names: vec![WORKFLOW],
            load_input: false,
            load_output: false,
            ..Default::default()
        })
        .await
        .map_err(|_| unavailable())?;
    let mut counts = Status::default();
    for row in rows {
        if row.status == WorkflowState::Success {
            counts.written += 1;
        } else if row.status.is_active() {
            counts.pending += 1;
        } else {
            counts.failed += 1;
        }
    }
    Ok(Json(counts))
}

fn unavailable() -> ApiError {
    ApiError::Db("docket service-list queue unavailable; retry the same Docket Entry safely".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_failure_is_the_one_application_failure() {
        assert!(matches!(
            job_failure("synthetic store refusal"),
            dbos::Error::Application(Failure)
        ));
    }
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Method, Request as HttpRequest, StatusCode};
    use axum::Router;
    use serde_json::{json, Value};
    use sqlx::ConnectOptions as _;
    use store::test_support::{seed_project_on_firm, with_native_application_fixture};
    use tower::ServiceExt as _;

    async fn mounted_api(db: &ApplicationStore) -> Router {
        let state = crate::test_support::app_state(db.clone()).await;
        crate::api::routes().with_state(ApiState {
            application_store: db.clone(),
            email: state.email,
            bootstrap_owner_email: state.bootstrap_owner_email,
            bootstrap_company: "Synthetic Firm".into(),
            questionnaire_runtime: state.questionnaire_runtime,
            storage: state.storage,
            workflow_runtime: state.workflow_runtime,
            assets_storage: state.assets_storage,
            forms_registry: state.forms_registry,
            signature_provider: state.signature_provider,
            contract_reviewer: state.contract_reviewer,
            integration_providers: state.integration_providers,
            billing_provider: state.billing_provider,
            canonical_base_url: None,
            jev: None,
        })
    }

    async fn request(
        app: &Router,
        session: &crate::SessionData,
        method: Method,
        uri: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let response = app
            .clone()
            .oneshot(
                HttpRequest::builder()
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
        let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap())
    }

    async fn lawyer_session(db: &ApplicationStore, project: Uuid) -> crate::SessionData {
        let role = persons::Role::Lawyer;
        let lawyer = persons::create(
            db,
            &persons::NewPerson::with_role("Synthetic Counsel", "queue-counsel@example.test", role),
        )
        .await
        .unwrap();
        store::participation::add_participant(
            db,
            &store::participation::AddParticipantCommand {
                project_id: project,
                person_id: lawyer.id,
                dri: store::participation::DriRequest::Unchanged,
                actor: store::participation::DriActor::System,
            },
        )
        .await
        .unwrap();
        crate::SessionData {
            person_id: Some(lawyer.id),
            ..crate::SessionData::fresh("synthetic-service-list-lawyer", role)
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn exercise_queue(db: &ApplicationStore, pg: &store::postgres::PostgresDb, job: &Job) {
        let session = lawyer_session(db, job.project).await;
        let list = format!("/app/api/projects/{}/docket/service-list", job.project);
        let enqueue = format!(
            "/app/api/projects/{}/docket/{}/service-list",
            job.project, job.entry
        );
        let config = workflows::dbos_engine::config(
            pg.pool().connect_options().to_url_lossy().as_str(),
            "synthetic-service-list",
        );
        let runtime = dbos::DBOS::new(config);
        let work = register(&runtime, db.clone()).unwrap();
        assert!(
            register(&runtime, db.clone()).is_err(),
            "one workflow holds the name"
        );
        runtime.launch().await.unwrap();
        work.start_queue().await.unwrap();
        let unmounted = mounted_api(db).await;
        let (code, _) = request(&unmounted, &session, Method::GET, &list, Value::Null).await;
        assert!(code.is_server_error());
        let app = unmounted.layer(Extension(work));
        let mut denied = session.clone();
        denied.person_id = Some(Uuid::new_v4());
        let (code, _) = request(&app, &denied, Method::GET, &list, Value::Null).await;
        assert_eq!(code, StatusCode::NOT_FOUND);
        let (code, empty) = request(&app, &session, Method::GET, &list, Value::Null).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(empty, json!({"written": 0, "pending": 0, "failed": 0}));

        let mut body = json!({
            "case_number": "  SAMPLE-42  ",
            "contacts": [{
                "name": "  Synthetic recipient  ",
                "email": "  DOCKET-RECIPIENT@EXAMPLE.TEST  ",
                "represented_party": " "
            }, {
                "name": "Synthetic second recipient",
                "email": "second-recipient@example.test",
                "represented_party": " Synthetic party "
            }, {
                "name": "Synthetic recipient",
                "email": "docket-recipient@example.test",
                "represented_party": " Synthetic first party "
            }, {
                "name": "Synthetic recipient",
                "email": "docket-recipient@example.test",
                "represented_party": "Synthetic second party"
            }, {
                "name": "Synthetic recipient",
                "email": "primary-recipient@example.test",
                "represented_party": "Synthetic second party"
            }]
        });
        let mut bad_contact = body.clone();
        bad_contact["contacts"][1]["email"] = json!("no-address");
        let mut missing_case = body.clone();
        missing_case["case_number"] = json!(" ");
        let mut oversized = body.clone();
        oversized["contacts"] = json!(vec![body["contacts"][0].clone(); 1001]);
        sqlx::query("UPDATE case_docket_entry SET entry_number=NULL")
            .execute(pg.pool())
            .await
            .unwrap();
        let (code, unnumbered) =
            request(&app, &session, Method::POST, &enqueue, body.clone()).await;
        assert!(code.is_client_error());
        assert!(unnumbered.to_string().contains("numbered Docket Entry"));
        sqlx::query("UPDATE case_docket_entry SET entry_number='17'")
            .execute(pg.pool())
            .await
            .unwrap();
        for invalid in [bad_contact, missing_case, oversized] {
            let (code, _) = request(&app, &session, Method::POST, &enqueue, invalid).await;
            assert!(code.is_client_error());
        }
        let (code, queued) = request(&app, &session, Method::POST, &enqueue, body.clone()).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(queued, json!({"enqueued": 5, "already_queued": 0}));
        body["contacts"][0]["email"] = json!("docket-recipient@example.test");
        let retry = body.clone();
        let (code, replayed) = request(&app, &session, Method::POST, &enqueue, body).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(replayed, json!({"enqueued": 0, "already_queued": 5}));

        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let (code, status) = request(&app, &session, Method::GET, &list, Value::Null).await;
                assert_eq!(code, StatusCode::OK);
                assert_eq!(status["failed"], 0);
                if status["written"] == 5 {
                    assert_eq!(status["pending"], 0);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
        })
        .await
        .expect("accepted contacts finish writing");
        sqlx::query("UPDATE dbos.workflow_status SET status='ERROR'")
            .execute(pg.pool())
            .await
            .unwrap();
        let (code, status) = request(&app, &session, Method::GET, &list, Value::Null).await;
        assert_eq!(code, StatusCode::OK);
        assert_eq!(status, json!({"written": 0, "pending": 0, "failed": 5}));
        sqlx::query("ALTER TABLE dbos.workflow_status RENAME TO workflow_status_away")
            .execute(pg.pool())
            .await
            .unwrap();
        for (method, uri, sent) in [
            (Method::GET, &list, Value::Null),
            (Method::POST, &enqueue, retry),
        ] {
            let (code, _) = request(&app, &session, method, uri, sent).await;
            assert!(code.is_server_error());
        }
        runtime.shutdown().await;
    }

    async fn seed_numbered_entry(
        db: &ApplicationStore,
        project_id: Uuid,
        case_number: &str,
    ) -> Uuid {
        let case = store::cases::ensure_case(
            db,
            &store::cases::NewCase {
                project_id,
                caption: "Sample docket",
                forum: None,
                jurisdiction: None,
                docket_number: Some(case_number),
                judge: None,
                posture: "unknown",
            },
        )
        .await
        .unwrap();
        let entry = store::cases::ensure_entry(
            db,
            &store::cases::NewDocketEntry {
                case_id: case.id,
                entry_number: Some("17"),
                kind: store::cases::EntryKind::Notice,
                title: "Synthetic notice",
                party: None,
                filed_or_served_on: None,
                scheduled_on: None,
                supersedes: None,
                document_asset_id: None,
                notation_id: None,
            },
        )
        .await
        .unwrap();
        entry.id
    }

    #[tokio::test]
    async fn replayed_docket_service_contacts_keep_each_observation_on_the_existing_person() {
        with_native_application_fixture(|db, pg| async move {
            let project = seed_project_on_firm(&db, None, "Synthetic docket service").await;
            let case_number = "SAMPLE-42";
            let job = Job {
                project: project.id,
                entry: seed_numbered_entry(&db, project.id, case_number).await,
                case_number: case_number.to_owned(),
                contact: Contact {
                    name: "Synthetic recipient".into(),
                    email: "docket-recipient@example.test".into(),
                    represented_party: None,
                },
            };
            let person = persons::find_or_create(
                &db,
                &persons::NewPerson::new("Synthetic recipient", "primary-recipient@example.test"),
            )
            .await
            .unwrap();
            persons::add_alias(&db, person.id, &job.contact.email)
                .await
                .unwrap();
            exercise_queue(&db, &pg, &job).await;
            let mismatched = Job {
                case_number: "OTHER-42".into(),
                contact: Contact {
                    email: "unmatched-recipient@example.test".into(),
                    ..job.contact.clone()
                },
                ..job.clone()
            };
            assert!(persist(&db, &mismatched).await.is_err());
            assert!(persons::find_by_email_ci(&db, &mismatched.contact.email)
                .await
                .unwrap()
                .is_none());
            persist(&db, &job).await.unwrap();
            persist(&db, &job).await.unwrap();
            assert!(persons::find_by_email_ci(&db, &job.contact.email)
                .await
                .unwrap()
                .is_none());
            let entries = relationship_logs::for_subject(&db, "person", person.id)
                .await
                .unwrap();
            assert_eq!(entries.len(), 3);
            assert!(entries
                .iter()
                .all(|entry| entry.project_id == Some(project.id)));
            assert!(entries
                .iter()
                .any(|entry| entry.action == "on_service_list"));
            for party in ["Synthetic first party", "Synthetic second party"] {
                assert!(entries.iter().any(|entry| {
                    entry.action == "appears_for"
                        && entry.detail.contains(&format!("appears for {party} in"))
                }));
            }
            let second = persons::find_by_email_ci(&db, "second-recipient@example.test")
                .await
                .unwrap()
                .unwrap();
            let represented = relationship_logs::for_subject(&db, "person", second.id)
                .await
                .unwrap();
            assert_eq!(represented.len(), 1);
            assert_eq!(represented[0].action, "appears_for");
            assert!(represented[0].detail.contains("Synthetic party"));
            let participants = store::projects::participations_for_project(&db, project.id)
                .await
                .unwrap();
            assert!(participants.iter().all(|row| row.person_id != person.id));
        })
        .await;
    }
}
