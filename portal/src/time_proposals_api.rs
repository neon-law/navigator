//! `navigator project time`: record, review, and backfill time from the CLI
//! (LAW-583, LAW-584). Time Entry Proposals wait for a lawyer's approval,
//! which prices them into Time Entries; staged Jujutsu time is reviewed
//! through the same doors.
//!
//! Admission is lawyer tier plus an embedded-Rego `route_allow` rule; the
//! matter question is asked once through [`store::access::matter_viewer`], so
//! a caller without firm-side participation gets the non-disclosing 404.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use chrono::NaiveDate;
use serde::Deserialize;
use store::time_proposals::{
    self, Approval, NewProposal, ProposalEdit, ProposalError, StatusFilter,
};
use uuid::Uuid;

use crate::api::{ApiError, ApiState, LawyerSession};
use crate::session::SessionData;

fn refusal(error: &ProposalError, operation: &'static str, project: Uuid) -> Response {
    use store::time_entries::TimeEntryError;
    let status = match error {
        ProposalError::Invalid(_)
        | ProposalError::NotParticipant
        | ProposalError::Time(TimeEntryError::Invalid(_) | TimeEntryError::NotParticipant) => {
            StatusCode::UNPROCESSABLE_ENTITY
        }
        ProposalError::NotFound | ProposalError::Time(TimeEntryError::NotFound) => {
            StatusCode::NOT_FOUND
        }
        ProposalError::Decided(_)
        | ProposalError::RequestReused
        | ProposalError::Time(TimeEntryError::Conflict) => StatusCode::CONFLICT,
        ProposalError::Time(TimeEntryError::Postgres(_)) => StatusCode::SERVICE_UNAVAILABLE,
        ProposalError::Time(TimeEntryError::Database(_)) | ProposalError::Database(_) => {
            StatusCode::INTERNAL_SERVER_ERROR
        }
    };
    let message = if status.is_server_error() {
        tracing::warn!(
            event = "time_proposal_operation_failed",
            operation,
            project_id = %project,
            store_error = %error
        );
        "time storage failed".to_owned()
    } else {
        error.to_string()
    };
    (status, Json(serde_json::json!({ "error": message }))).into_response()
}

/// The matter's firm-side lawyer.
async fn authorize(
    state: &ApiState,
    session: &SessionData,
    project: Uuid,
) -> Result<Uuid, ApiError> {
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    let viewer =
        store::access::matter_viewer(&state.application_store, Some(actor), session.role, project)
            .await
            .map_err(ApiError::Db)?;
    match viewer {
        Some(viewer) if viewer.is_firm_side() => Ok(actor),
        _ => Err(ApiError::NotFound),
    }
}

async fn store(
    operation: &'static str,
    project: Uuid,
) -> Result<store::postgres::PostgresDb, Response> {
    crate::time_tracking_api::postgres(operation, Some(project)).await
}

fn reply<T: serde::Serialize>(
    result: Result<T, ProposalError>,
    created: bool,
    operation: &'static str,
    project: Uuid,
) -> Response {
    match result {
        Ok(value) if created => (StatusCode::CREATED, Json(value)).into_response(),
        Ok(value) => Json(value).into_response(),
        Err(error) => refusal(&error, operation, project),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct ListQuery {
    status: Option<StatusFilter>,
}

/// `GET .../time-entry-proposals` — pending proposals and staged Jujutsu
/// time, discarded proposals, and approved Time Entries, oldest work first.
pub(crate) async fn list(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    Query(query): Query<ListQuery>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    let pg = match store("list_time", project).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(reply(
        time_proposals::list(&pg, project, query.status).await,
        false,
        "list_time",
        project,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AddInput {
    request_id: Uuid,
    performed_on: NaiveDate,
    minutes: i32,
    narrative: String,
    /// A Person UUID or email. Defaults to the caller.
    #[serde(default)]
    timekeeper: Option<String>,
    /// The kind of work (Research, Drafting, …), apart from the narrative.
    #[serde(default)]
    activity: Option<String>,
    /// `bill` or `no_charge` saves the time as a Time Entry at once, the way a lawyer's own entry is saved (Waleed,
    /// 2026-12-05: the review happens before the invoice, not at entry). Absent, the time waits for review.
    #[serde(default)]
    charge: Option<store::billing_annotations::Decision>,
    /// An hourly rate for this one entry, in cents, in place of the timekeeper's rate on the matter.
    #[serde(default)]
    rate_cents: Option<i32>,
}

async fn timekeeper(
    state: &ApiState,
    actor: Uuid,
    named: Option<&str>,
) -> Result<Result<Uuid, Response>, ApiError> {
    let Some(named) = named.map(str::trim).filter(|named| !named.is_empty()) else {
        return Ok(Ok(actor));
    };
    if let Ok(id) = Uuid::parse_str(named) {
        return Ok(Ok(id));
    }
    let person = store::persons::find_by_email_ci(&state.application_store, named)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    Ok(person.map(|person| person.id).ok_or_else(|| {
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error": "no Person has that timekeeper email"})),
        )
            .into_response()
    }))
}

/// `POST .../time-entry-proposals` — record time for review, past dates
/// allowed. A replayed `request_id` returns the first row.
pub(crate) async fn add(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    Json(input): Json<AddInput>,
) -> Result<Response, ApiError> {
    let actor = authorize(&state, &session, project).await?;
    // A rate on one entry overrides the matter's and the default; only the firm's principals set one.
    if input.rate_cents.is_some()
        && !store::firm_principals::may_price_entry(actor, project)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?
    {
        return Ok((
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({"error": "only the firm's principals set a rate on an entry; leave rate_cents out to use the rate that applies"})),
        )
            .into_response());
    }
    let timekeeper_id = match timekeeper(&state, actor, input.timekeeper.as_deref()).await? {
        Ok(id) => id,
        Err(response) => return Ok(response),
    };
    let pg = match store("add_time", project).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    let proposal = NewProposal {
        request_id: input.request_id,
        timekeeper_id,
        performed_on: input.performed_on,
        minutes: input.minutes,
        narrative: input.narrative,
        activity: input.activity,
    };
    let added = time_proposals::add(&pg, project, actor, &proposal).await;
    let Some(decision) = input.charge else {
        return Ok(reply(added, true, "add_time", project));
    };
    if matches!(
        decision,
        store::billing_annotations::Decision::PlanClaim
            | store::billing_annotations::Decision::Deny
    ) {
        return Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(serde_json::json!({"error": "charge is bill or no_charge; plan-claim time is approved with its claim"})),
        )
            .into_response());
    }
    let row = match added {
        Ok(row) => row,
        Err(error) => {
            return Ok(reply(
                Err::<time_proposals::TimeRow, _>(error),
                true,
                "add_time",
                project,
            ))
        }
    };
    let approval = store::time_proposals::Approval {
        decision,
        claim_id: None,
        narrative: None,
        minutes: None,
        rate_cents: input.rate_cents,
    };
    Ok(reply(
        time_proposals::approve(&pg, project, actor, row.id, &approval).await,
        true,
        "add_time",
        project,
    ))
}

/// `PATCH .../time-entry-proposals/{proposal_id}` — change a pending
/// proposal's date, minutes, or narrative.
pub(crate) async fn edit(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
    Json(change): Json<ProposalEdit>,
) -> Result<Response, ApiError> {
    authorize(&state, &session, project).await?;
    let pg = match store("edit_time", project).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(reply(
        time_proposals::edit(&pg, project, id, &change).await,
        false,
        "edit_time",
        project,
    ))
}

/// `POST .../time-entry-proposals/{proposal_id}/approve` — price and record
/// the reviewed time as a Time Entry.
pub(crate) async fn approve(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
    Json(approval): Json<Approval>,
) -> Result<Response, ApiError> {
    let actor = authorize(&state, &session, project).await?;
    let pg = match store("approve_time", project).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(reply(
        time_proposals::approve(&pg, project, actor, id, &approval).await,
        false,
        "approve_time",
        project,
    ))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiscardInput {
    #[serde(default)]
    reason: Option<String>,
}

/// `POST .../time-entry-proposals/{proposal_id}/discard` — discard a pending
/// proposal or deny staged Jujutsu time.
pub(crate) async fn discard(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path((project, id)): Path<(Uuid, Uuid)>,
    Json(input): Json<DiscardInput>,
) -> Result<Response, ApiError> {
    let actor = authorize(&state, &session, project).await?;
    let pg = match store("discard_time", project).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(reply(
        time_proposals::discard(&pg, project, actor, id, input.reason.as_deref()).await,
        false,
        "discard_time",
        project,
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BackfillInput {
    #[serde(default)]
    since: Option<NaiveDate>,
    #[serde(default)]
    dry_run: bool,
}

/// `POST .../time-entry-proposals/backfill` — propose Time Entries from the
/// Project's dated record. Never approves.
pub(crate) async fn backfill(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Path(project): Path<Uuid>,
    Json(input): Json<BackfillInput>,
) -> Result<Response, ApiError> {
    let actor = authorize(&state, &session, project).await?;
    let pg = match store("backfill_time", project).await {
        Ok(pg) => pg,
        Err(response) => return Ok(response),
    };
    Ok(reply(
        time_proposals::backfill(&pg, project, actor, input.since, input.dry_run).await,
        false,
        "backfill_time",
        project,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::postgres::PostgresError;
    use store::time_entries::TimeEntryError;

    async fn body(response: Response) -> (StatusCode, String) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("body");
        let value: serde_json::Value = serde_json::from_slice(&bytes).expect("json");
        (
            status,
            value["error"].as_str().unwrap_or_default().to_owned(),
        )
    }

    #[tokio::test]
    async fn refusal_maps_each_proposal_error_to_its_status_and_hides_storage_detail() {
        let project = Uuid::nil();
        let cases = [
            (
                ProposalError::Invalid("minutes must be positive"),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                ProposalError::NotParticipant,
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                ProposalError::Time(TimeEntryError::Invalid("bad")),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                ProposalError::Time(TimeEntryError::NotParticipant),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (ProposalError::NotFound, StatusCode::NOT_FOUND),
            (
                ProposalError::Time(TimeEntryError::NotFound),
                StatusCode::NOT_FOUND,
            ),
            (
                ProposalError::Decided("already approved"),
                StatusCode::CONFLICT,
            ),
            (ProposalError::RequestReused, StatusCode::CONFLICT),
            (
                ProposalError::Time(TimeEntryError::Conflict),
                StatusCode::CONFLICT,
            ),
            (
                ProposalError::Time(TimeEntryError::Postgres(PostgresError::Connection)),
                StatusCode::SERVICE_UNAVAILABLE,
            ),
            (
                ProposalError::Time(TimeEntryError::Database(sqlx::Error::RowNotFound)),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
            (
                ProposalError::Database(sqlx::Error::PoolTimedOut),
                StatusCode::INTERNAL_SERVER_ERROR,
            ),
        ];
        for (error, expected) in cases {
            let described = error.to_string();
            let (status, message) = body(refusal(&error, "add_time", project)).await;
            assert_eq!(status, expected, "{described}");
            if expected.is_server_error() {
                assert_eq!(message, "time storage failed");
            } else {
                assert_eq!(message, described);
            }
        }
    }

    #[tokio::test]
    async fn reply_distinguishes_created_ok_and_refused_results() {
        let project = Uuid::nil();
        let created = reply(
            Ok::<_, ProposalError>(serde_json::json!({"id": 1})),
            true,
            "add_time",
            project,
        );
        assert_eq!(created.status(), StatusCode::CREATED);
        let listed = reply(
            Ok::<_, ProposalError>(Vec::<u8>::new()),
            false,
            "list_time",
            project,
        );
        assert_eq!(listed.status(), StatusCode::OK);
        let refused = reply(
            Err::<(), _>(ProposalError::NotFound),
            false,
            "edit_time",
            project,
        );
        assert_eq!(refused.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn inputs_refuse_unknown_fields_and_default_optional_ones() {
        let add: AddInput = serde_json::from_value(serde_json::json!({
            "request_id": Uuid::nil(),
            "performed_on": "2026-01-02",
            "minutes": 30,
            "narrative": "Drafted the response",
        }))
        .expect("minimal add input");
        assert!(add.timekeeper.is_none() && add.charge.is_none() && add.rate_cents.is_none());
        assert!(serde_json::from_value::<AddInput>(serde_json::json!({
            "request_id": Uuid::nil(),
            "performed_on": "2026-01-02",
            "minutes": 30,
            "narrative": "x",
            "billable": true,
        }))
        .is_err());
        let backfill: BackfillInput =
            serde_json::from_value(serde_json::json!({})).expect("empty backfill");
        assert!(backfill.since.is_none() && !backfill.dry_run);
        let discard: DiscardInput =
            serde_json::from_value(serde_json::json!({"reason": "duplicate"})).expect("discard");
        assert_eq!(discard.reason.as_deref(), Some("duplicate"));
        assert!(serde_json::from_value::<DiscardInput>(serde_json::json!({"why": "x"})).is_err());
    }

    async fn json(response: Response) -> (StatusCode, serde_json::Value) {
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .expect("body");
        (status, serde_json::from_slice(&bytes).expect("json"))
    }

    fn add_input(value: serde_json::Value) -> Json<AddInput> {
        Json(serde_json::from_value(value).expect("add input"))
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // One matter walks every door and its refusals.
    async fn the_matters_lawyer_records_reviews_and_discards_time_through_each_door() {
        store::test_support::with_native_application_fixture(|db, _pg| async move {
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Synthetic time matter",
                "time-lawyer@example.test",
            )
            .await;
            let project = project.id;
            let lawyer = session.person_id.unwrap();
            let session = || LawyerSession(session.clone());
            let today = chrono::Utc::now().date_naive().to_string();

            let mut stranger = session().0;
            stranger.person_id = Some(Uuid::new_v4());
            assert!(matches!(
                list(
                    State(state.clone()),
                    LawyerSession(stranger),
                    Path(project),
                    Query(ListQuery { status: None }),
                )
                .await,
                Err(ApiError::NotFound)
            ));
            let mut anonymous = session().0;
            anonymous.person_id = None;
            assert!(matches!(
                backfill(
                    State(state.clone()),
                    LawyerSession(anonymous),
                    Path(project),
                    Json(BackfillInput {
                        since: None,
                        dry_run: true,
                    }),
                )
                .await,
                Err(ApiError::Forbidden)
            ));

            let (status, refused) = json(
                add(
                    State(state.clone()),
                    session(),
                    Path(project),
                    add_input(serde_json::json!({
                        "request_id": Uuid::new_v4(), "performed_on": today, "minutes": 30,
                        "narrative": "Priced call", "rate_cents": 1,
                    })),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN);
            assert!(refused["error"].as_str().unwrap().contains("principals"));

            let (status, _) = json(
                add(
                    State(state.clone()),
                    session(),
                    Path(project),
                    add_input(serde_json::json!({
                        "request_id": Uuid::new_v4(), "performed_on": today, "minutes": 30,
                        "narrative": "Unknown timekeeper", "timekeeper": "nobody@example.test",
                    })),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

            let (status, _) = json(
                add(
                    State(state.clone()),
                    session(),
                    Path(project),
                    add_input(serde_json::json!({
                        "request_id": Uuid::new_v4(), "performed_on": today, "minutes": 30,
                        "narrative": "Plan time", "charge": "plan_claim",
                    })),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

            let (status, _) = json(
                add(
                    State(state.clone()),
                    session(),
                    Path(project),
                    add_input(serde_json::json!({
                        "request_id": Uuid::new_v4(), "performed_on": today, "minutes": 30,
                        "narrative": "   ", "charge": "no_charge",
                    })),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

            let (status, pending) = json(
                add(
                    State(state.clone()),
                    session(),
                    Path(project),
                    add_input(serde_json::json!({
                        "request_id": Uuid::new_v4(), "performed_on": today, "minutes": 30,
                        "narrative": "Synthetic review", "timekeeper": lawyer.to_string(),
                    })),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{pending}");
            assert_eq!(pending["status"], "pending_review");
            let id: Uuid = serde_json::from_value(pending["id"].clone()).unwrap();

            let (status, edited) = json(
                edit(
                    State(state.clone()),
                    session(),
                    Path((project, id)),
                    Json(ProposalEdit {
                        minutes: Some(18),
                        ..ProposalEdit::default()
                    }),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert_eq!(edited["minutes"], 18);

            let (status, _) = json(
                discard(
                    State(state.clone()),
                    session(),
                    Path((project, id)),
                    Json(DiscardInput {
                        reason: Some("duplicate".into()),
                    }),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            let (status, _) = json(
                approve(
                    State(state.clone()),
                    session(),
                    Path((project, id)),
                    Json(serde_json::from_value(serde_json::json!({})).unwrap()),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::CONFLICT, "discarded time is decided");

            let (status, entry) = json(
                add(
                    State(state.clone()),
                    session(),
                    Path(project),
                    add_input(serde_json::json!({
                        "request_id": Uuid::new_v4(), "performed_on": today, "minutes": 12,
                        "narrative": "Courtesy call", "charge": "no_charge",
                    })),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::CREATED, "{entry}");
            assert_eq!(entry["status"], "approved");

            let (status, listed) = json(
                list(
                    State(state.clone()),
                    session(),
                    Path(project),
                    Query(ListQuery { status: None }),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
            assert!(listed.as_array().is_some_and(|rows| !rows.is_empty()));
            let (status, _) = json(
                backfill(
                    State(state.clone()),
                    session(),
                    Path(project),
                    Json(BackfillInput {
                        since: None,
                        dry_run: true,
                    }),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(status, StatusCode::OK);
        })
        .await;
    }

    /// A store that cannot name the timekeeper or the Firm's principals is an
    /// error, and records no time.
    #[tokio::test]
    async fn a_lost_store_records_no_time() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Timed matter",
                "timed-lawyer@example.test",
            )
            .await;
            sqlx::query(
                "UPDATE project SET firm_id=(SELECT firm_id FROM firm_brand WHERE brand_key=brand) WHERE id=$1",
            )
            .bind(project.id)
            .execute(pg.pool())
            .await
            .unwrap();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let record = |extra: &str, value: serde_json::Value| {
                let mut input = serde_json::json!({
                    "request_id": Uuid::now_v7(), "performed_on": "2026-01-05",
                    "minutes": 30, "narrative": "Synthetic call",
                });
                input[extra] = value;
                add(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Path(project.id),
                    add_input(input),
                )
            };
            for (table, extra, value) in [
                (
                    "person",
                    "timekeeper",
                    serde_json::json!("sample@example.test"),
                ),
                ("person_firm_role", "rate_cents", serde_json::json!(1)),
            ] {
                store::test_support::hide_table(&pg, table).await;
                let lost = record(extra, value).await;
                store::test_support::restore_table(&pg, table).await;
                assert!(matches!(lost, Err(ApiError::Db(_))));
            }
            let away = Box::pin(async {
                let door = || (State(state.clone()), LawyerSession(session.clone()));
                let one = || Path((project.id, Uuid::now_v7()));
                let listed = {
                    let (state, lawyer) = door();
                    let query = Query(ListQuery { status: None });
                    list(state, lawyer, Path(project.id), query).await
                };
                let recorded = record("minutes", serde_json::json!(30)).await;
                let edited = {
                    let (state, lawyer) = door();
                    let change = serde_json::from_value(serde_json::json!({"minutes": 12}));
                    edit(state, lawyer, one(), Json(change.unwrap())).await
                };
                let approved = {
                    let (state, lawyer) = door();
                    let approval = serde_json::from_value(serde_json::json!({"decision": "bill"}));
                    approve(state, lawyer, one(), Json(approval.unwrap())).await
                };
                let discarded = {
                    let (state, lawyer) = door();
                    discard(state, lawyer, one(), Json(DiscardInput::default())).await
                };
                let filled = {
                    let (state, lawyer) = door();
                    let input = BackfillInput {
                        since: None,
                        dry_run: true,
                    };
                    backfill(state, lawyer, Path(project.id), Json(input)).await
                };
                [listed, recorded, edited, approved, discarded, filled]
                    .into_iter()
                    .all(|answer| answer.unwrap().status() == StatusCode::SERVICE_UNAVAILABLE)
            });
            assert!(store::faulty_postgres::refused_while_unconfigured(&pg, away).await);
        })
        .await;
    }
}
