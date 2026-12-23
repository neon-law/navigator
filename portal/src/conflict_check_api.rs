//! The signed-in lawyer's pre-intake Conflict Check door.

use axum::{
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use store::{
    conflict_checks,
    firm_capability::{self, FirmCapability},
};
use uuid::Uuid;

use crate::api::{bad_request, ApiError, ApiState, LawyerSession};

#[derive(Deserialize)]
pub(crate) struct CheckBody {
    firm_id: Option<Uuid>,
    query: conflict_checks::Query,
}

pub(crate) async fn check(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Json(body): Json<CheckBody>,
) -> Result<Response, ApiError> {
    if session.scope.is_some() || session.source == crate::session::SessionSource::Ci {
        return Err(ApiError::Forbidden);
    }
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    let firm = if let Some(id) = body.firm_id {
        id
    } else {
        let ids = firm_capability::allowed_firm_ids(
            &state.application_store,
            session.role,
            Some(actor),
            FirmCapability::ScreenConflicts,
        )
        .await
        .map_err(|_| ApiError::Db("could not resolve Firm access".into()))?;
        match ids.as_slice() {
            [id] => *id,
            [] => return Err(ApiError::Forbidden),
            _ => return Ok(bad_request("firm_required", "Select the Firm to check.")),
        }
    };
    match conflict_checks::record(
        &state.application_store,
        session.role,
        actor,
        firm,
        body.query,
    )
    .await
    {
        Ok(report) => Ok(Json(report).into_response()),
        Err(conflict_checks::Error::Forbidden) => Err(ApiError::Forbidden),
        Err(conflict_checks::Error::InvalidQuery) => Ok(bad_request(
            "invalid_query",
            "Supply up to 32 nonempty names, aliases, or email addresses.",
        )),
        Err(conflict_checks::Error::Unavailable) => Ok((
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "conflict_check_incomplete" })),
        )
            .into_response()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use store::firms::{self, FirmMembership, NewPersonFirmRole};
    use store::persons::{NewPerson, Role};

    fn body(firm_id: Option<Uuid>, names: &[&str]) -> CheckBody {
        serde_json::from_value(serde_json::json!({"firm_id": firm_id, "query": {"names": names}}))
            .unwrap()
    }

    #[tokio::test]
    async fn the_door_names_the_firm_before_it_searches() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let (first, _) = store::test_support::seed_firm_with_new_brand(&db, "screen-one").await;
            let (second, _) =
                store::test_support::seed_firm_with_new_brand(&db, "screen-two").await;
            let lawyer = store::persons::create(
                &db,
                &NewPerson::with_role("Screening Lawyer", "screening@example.test", Role::Lawyer),
            )
            .await
            .unwrap()
            .id;
            let session = crate::SessionData {
                person_id: Some(lawyer),
                ..crate::SessionData::fresh("synthetic-screening", Role::Lawyer)
            };
            let send = |session: &crate::SessionData, input: CheckBody| {
                check(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Json(input),
                )
            };
            let join = |firm_id| {
                let db = db.clone();
                async move {
                    let role = NewPersonFirmRole {
                        person_id: lawyer,
                        firm_id,
                        membership: FirmMembership::Lawyer,
                        is_dri: false,
                    };
                    firms::add_membership(&db, &role).await.unwrap();
                }
            };

            let outside = send(&session, body(None, &["Cruller"])).await;
            assert!(matches!(outside, Err(ApiError::Forbidden)));
            let other_firm = send(&session, body(Some(first), &["Cruller"])).await;
            assert!(matches!(other_firm, Err(ApiError::Forbidden)));

            join(first).await;
            let found = send(&session, body(None, &["Cruller"])).await.unwrap();
            assert_eq!(found.status(), StatusCode::OK);
            let empty = send(&session, body(Some(first), &[])).await.unwrap();
            assert_eq!(empty.status(), StatusCode::BAD_REQUEST);

            join(second).await;
            let ambiguous = send(&session, body(None, &["Cruller"])).await.unwrap();
            assert_eq!(ambiguous.status(), StatusCode::BAD_REQUEST);

            let mut ci = session.clone();
            ci.source = crate::session::SessionSource::Ci;
            assert!(matches!(
                send(&ci, body(Some(first), &["Cruller"])).await,
                Err(ApiError::Forbidden)
            ));
            let mut unlinked = session.clone();
            unlinked.person_id = None;
            assert!(matches!(
                send(&unlinked, body(Some(first), &["Cruller"])).await,
                Err(ApiError::Forbidden)
            ));
        })
        .await;
    }

    /// A screen that could not read every source says it is incomplete, never
    /// that nothing was found.
    #[tokio::test]
    async fn an_unfinished_screen_is_incomplete_rather_than_clear() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "screen-partial").await;
            let state = crate::expense_forms::tests::api_state(db).await;
            let session = crate::SessionData {
                person_id: Some(admin),
                ..crate::SessionData::fresh("synthetic-screening", Role::Admin)
            };
            let send = |firm_id| {
                check(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    Json(body(firm_id, &["Synthetic Party"])),
                )
            };
            store::test_support::hide_table(&pg, "entity").await;
            let unfinished = send(Some(firm)).await;
            store::test_support::restore_table(&pg, "entity").await;
            assert_eq!(
                unfinished.unwrap().status(),
                StatusCode::SERVICE_UNAVAILABLE
            );
            store::test_support::hide_table(&pg, "person_firm_role").await;
            let unresolved = send(None).await;
            store::test_support::restore_table(&pg, "person_firm_role").await;
            assert!(matches!(unresolved, Err(ApiError::Db(_))));
            assert_eq!(send(Some(firm)).await.unwrap().status(), StatusCode::OK);
        })
        .await;
    }
}
