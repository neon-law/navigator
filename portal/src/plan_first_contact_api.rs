//! Draft-only first-contact processing for verified Legal Plan referrals.

use axum::{
    extract::State,
    response::{IntoResponse, Response},
    Json,
};
use chrono::{Duration, Utc};
use serde::Deserialize;
use store::plan_first_contacts::{self, Error, Outcome};
use uuid::Uuid;

use crate::{
    api::{bad_request, ApiError, ApiState, LawyerSession},
    session::{SessionData, SessionSource},
};

fn interactive(session: &SessionData) -> bool {
    session.scope.is_none() && session.source != SessionSource::Ci
}

impl From<Error> for ApiError {
    fn from(error: Error) -> Self {
        match error {
            Error::Forbidden => Self::NotFound,
            Error::Unavailable => Self::Db("plan first contact is unavailable".into()),
        }
    }
}

pub(crate) async fn prepare(
    state: &ApiState,
    session: &SessionData,
    actor: Uuid,
    row: &store::inbox::UnprocessedRow,
) -> Result<Option<Outcome>, ApiError> {
    if !interactive(session) {
        return Ok(None);
    }
    match plan_first_contacts::prepare(
        &state.application_store,
        session.role,
        actor,
        row,
        views::brand::consultation_url(),
    )
    .await
    {
        Ok(outcome) => Ok(outcome),
        Err(Error::Forbidden) => Err(ApiError::NotFound),
        Err(Error::Unavailable) => Ok(Some(Outcome::NeedsReview {
            reason: "The Conflict Check or first-contact record could not be completed.",
            conflict_check_id: None,
        })),
    }
}

#[derive(Deserialize)]
pub(crate) struct DraftRequest {
    id: Uuid,
    attempt: Option<Uuid>,
    gmail_draft_id: Option<String>,
}

pub(crate) async fn draft(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    Json(request): Json<DraftRequest>,
) -> Result<Response, ApiError> {
    if !interactive(&session) {
        return Err(ApiError::Forbidden);
    }
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    match (request.attempt, request.gmail_draft_id.as_deref()) {
        (None, None) => {
            let attempt = plan_first_contacts::reserve_draft(
                &state.application_store,
                session.role,
                actor,
                request.id,
            )
            .await?;
            Ok(Json(serde_json::json!({ "attempt": attempt })).into_response())
        }
        (Some(attempt), Some(id))
            if !id.is_empty() && id.len() <= 256 && id.bytes().all(|b| b.is_ascii_graphic()) =>
        {
            plan_first_contacts::record_draft(
                &state.application_store,
                session.role,
                actor,
                request.id,
                attempt,
                id,
            )
            .await?;
            Ok(Json(serde_json::json!({ "accepted": true })).into_response())
        }
        _ => Ok(bad_request(
            "invalid_draft_receipt",
            "Supply the draft attempt and the Gmail draft ID together.",
        )),
    }
}

pub(crate) async fn reconcile(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
) -> Result<Response, ApiError> {
    if !interactive(&session) {
        return Err(ApiError::Forbidden);
    }
    let actor = session.person_id.ok_or(ApiError::Forbidden)?;
    let pending =
        plan_first_contacts::pending(&state.application_store, session.role, actor).await?;
    let now = Utc::now();
    let from = pending.iter().map(|contact| contact.accepted_at).min();
    let mut booked = Vec::new();
    let mut follow_up = Vec::new();
    let mut calendar_checked = from.is_none();
    let title = std::env::var("NAVIGATOR_PLAN_CONSULTATION_TITLE")
        .unwrap_or_else(|_| "Consultation".into());
    let events = if let Some(from) = from {
        crate::attorney_calendars_api::own_events(
            &state,
            &session,
            from.fixed_offset(),
            (now + Duration::days(90)).fixed_offset(),
        )
        .await
    } else {
        None
    };
    if let Some(events) = events {
        calendar_checked = true;
        let (bookings, due) = bookings(&events, &title, pending, now);
        follow_up = due;
        for (contact, event, at) in bookings {
            plan_first_contacts::record_booking(
                &state.application_store,
                session.role,
                actor,
                contact.id,
                &event.id,
                at,
            )
            .await?;
            booked.push(contact.id);
        }
    }
    Ok(Json(serde_json::json!({
        "calendar_checked": calendar_checked, "consult_booked": booked, "follow_up_due": follow_up,
    }))
    .into_response())
}

/// Each pending contact's consultation, when exactly one contact claims that
/// event, and the contacts still unbooked whose follow-up is due by `now`.
#[allow(clippy::type_complexity)]
fn bookings<'a>(
    events: &'a [cloud::ProjectCalendarEvent],
    title: &str,
    pending: Vec<plan_first_contacts::PendingContact>,
    now: chrono::DateTime<Utc>,
) -> (
    Vec<(
        plan_first_contacts::PendingContact,
        &'a cloud::ProjectCalendarEvent,
        chrono::DateTime<Utc>,
    )>,
    Vec<plan_first_contacts::PendingContact>,
) {
    let matched: Vec<_> = pending
        .iter()
        .map(|contact| consultation(events, title, contact))
        .collect();
    let mut counts = std::collections::HashMap::new();
    for (event, _) in matched.iter().flatten() {
        *counts.entry(&event.id).or_insert(0) += 1;
    }
    let mut booked = Vec::new();
    let mut follow_up = Vec::new();
    for (contact, booking) in pending.into_iter().zip(matched) {
        if let Some((event, at)) = booking.filter(|(event, _)| counts.get(&event.id) == Some(&1)) {
            booked.push((contact, event, at));
        } else if contact.follow_up_at <= now {
            follow_up.push(contact);
        }
    }
    (booked, follow_up)
}

fn consultation<'a>(
    events: &'a [cloud::ProjectCalendarEvent],
    title: &str,
    contact: &plan_first_contacts::PendingContact,
) -> Option<(&'a cloud::ProjectCalendarEvent, chrono::DateTime<Utc>)> {
    events
        .iter()
        .filter_map(|event| {
            let start = event
                .start
                .date_time
                .as_deref()?
                .parse::<chrono::DateTime<Utc>>()
                .ok()?;
            (start >= contact.accepted_at
                && event
                    .summary
                    .as_deref()
                    .is_some_and(|summary| summary.eq_ignore_ascii_case(title))
                && event.is_own_confirmed_event_for(&contact.email, contact.accepted_at))
            .then_some((event, start))
        })
        .min_by_key(|(_, start)| *start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn booking_requires_confirmed_consultation_and_the_members_exact_address() {
        let contact = plan_first_contacts::PendingContact {
            id: Uuid::nil(),
            email: "member@example.test".into(),
            accepted_at: "2026-12-01T00:00:00Z".parse().unwrap(),
            follow_up_at: "2026-12-03T00:00:00Z".parse().unwrap(),
        };
        let event = |status: &str, email: &str| {
            serde_json::from_value(serde_json::json!({
                "id": "synthetic-event", "summary": "Consultation", "status": status,
                "created": "2026-12-02T00:00:00Z",
                "organizer": { "self": true }, "attendees": [{ "email": email }],
                "start": { "dateTime": "2026-12-09T14:00:00-08:00" },
                "end": { "dateTime": "2026-12-09T14:30:00-08:00" }
            }))
            .unwrap()
        };
        let unrelated = [
            event("cancelled", "member@example.test"),
            event("confirmed", "other@example.test"),
        ];
        assert!(consultation(&unrelated, "Consultation", &contact).is_none());
        let confirmed = [event("confirmed", "MEMBER@example.test")];
        assert_eq!(
            consultation(&confirmed, "Consultation", &contact)
                .map(|(matched, _)| matched.id.as_str()),
            Some("synthetic-event")
        );
    }

    #[test]
    fn a_consultation_claimed_by_one_contact_books_it_and_the_rest_wait_or_follow_up() {
        let contact =
            |id: u128, email: &str, follow_up_at: &str| plan_first_contacts::PendingContact {
                id: Uuid::from_u128(id),
                email: email.into(),
                accepted_at: "2026-12-01T00:00:00Z".parse().unwrap(),
                follow_up_at: follow_up_at.parse().unwrap(),
            };
        let event = |id: &str, email: &str| -> cloud::ProjectCalendarEvent {
            serde_json::from_value(serde_json::json!({
                "id": id, "summary": "consultation", "status": "confirmed",
                "created": "2026-12-02T00:00:00Z",
                "organizer": { "self": true }, "attendees": [{ "email": email }],
                "start": { "dateTime": "2026-12-09T14:00:00-08:00" },
                "end": { "dateTime": "2026-12-09T14:30:00-08:00" }
            }))
            .unwrap()
        };
        let events = [
            event("shared-event", "shared@example.test"),
            event("own-event", "booked@example.test"),
        ];
        let pending = vec![
            contact(1, "shared@example.test", "2026-12-03T00:00:00Z"),
            contact(2, "shared@example.test", "2026-12-30T00:00:00Z"),
            contact(3, "booked@example.test", "2026-12-03T00:00:00Z"),
            contact(4, "unbooked@example.test", "2026-12-03T00:00:00Z"),
            contact(5, "later@example.test", "2026-12-30T00:00:00Z"),
        ];
        let now = "2026-12-10T00:00:00Z".parse().unwrap();
        let (booked, follow_up) = bookings(&events, "Consultation", pending, now);
        let booked: Vec<_> = booked
            .iter()
            .map(|(contact, event, at)| (contact.id, event.id.as_str(), at.to_rfc3339()))
            .collect();
        assert_eq!(
            booked,
            [(
                Uuid::from_u128(3),
                "own-event",
                "2026-12-09T22:00:00+00:00".to_owned()
            )]
        );
        let due: Vec<_> = follow_up.iter().map(|contact| contact.id).collect();
        assert_eq!(due, [Uuid::from_u128(1), Uuid::from_u128(4)]);
    }

    /// The reviewer's own calendar holds one confirmed consultation with the member.
    struct BookedCalendar;

    #[async_trait::async_trait]
    impl cloud::AttorneyCalendars for BookedCalendar {
        async fn free_busy(
            &self,
            _: &str,
            _: &[String],
            _: chrono::DateTime<chrono::FixedOffset>,
            _: chrono::DateTime<chrono::FixedOffset>,
        ) -> Result<Vec<cloud::CalendarWindow>, cloud::CalendarError> {
            Ok(Vec::new())
        }

        async fn events(
            &self,
            _: &str,
            _: &str,
            _: chrono::DateTime<chrono::FixedOffset>,
            _: chrono::DateTime<chrono::FixedOffset>,
        ) -> Result<cloud::EventRead, cloud::CalendarError> {
            let start = Utc::now() + Duration::days(3);
            let event = serde_json::from_value(serde_json::json!({
                "id": "booked-consultation", "summary": "Consultation", "status": "confirmed",
                "created": Utc::now().to_rfc3339(),
                "organizer": { "self": true }, "attendees": [{ "email": "juniper@example.test" }],
                "start": { "dateTime": start.to_rfc3339() },
                "end": { "dateTime": (start + Duration::minutes(30)).to_rfc3339() }
            }))
            .unwrap();
            Ok(cloud::EventRead::Events(vec![event]))
        }
    }

    #[async_trait::async_trait]
    impl crate::integrations::IntegrationProviders for BookedCalendar {
        async fn notion(
            &self,
            _: &store::application_store::ApplicationStore,
            _: Uuid,
        ) -> Result<std::sync::Arc<dyn cloud::NotionService>, crate::integrations::IntegrationError>
        {
            Err(crate::integrations::IntegrationError::CredentialUnusable)
        }

        async fn slack(
            &self,
            _: &store::application_store::ApplicationStore,
            _: Uuid,
        ) -> Result<std::sync::Arc<dyn cloud::SlackService>, crate::integrations::IntegrationError>
        {
            Err(crate::integrations::IntegrationError::CredentialUnusable)
        }

        async fn attorney_calendars(
            &self,
        ) -> Result<
            std::sync::Arc<dyn cloud::AttorneyCalendars>,
            crate::integrations::IntegrationError,
        > {
            Ok(std::sync::Arc::new(Self))
        }
    }

    /// A staged ARAG assignment and the member's direct first-contact email, for an Owner.
    async fn seed_first_contact(
        pg: &store::postgres::PostgresDb,
    ) -> (Uuid, store::inbox::UnprocessedRow) {
        let firm: Uuid = sqlx::query_scalar(
            "INSERT INTO firm (name, slug, status) VALUES ('Saffron Firm', 'saffron-firm', 'active') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let actor: Uuid = sqlx::query_scalar(
            "INSERT INTO person (name, email, role)
             VALUES ('Reviewer', 'saffron-reviewer@example.test', 'owner') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let member: Uuid = sqlx::query_scalar(
            "INSERT INTO person (name, email) VALUES ('Juniper Orbit', 'juniper@example.test') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let entity: Uuid = sqlx::query_scalar(
            "WITH jurisdiction AS (INSERT INTO jurisdiction (name) VALUES ('Synthetic State') RETURNING id),
                  entity_type AS (INSERT INTO entity_type (name) VALUES ('Synthetic Type') RETURNING id)
             INSERT INTO entity (name, entity_type_id, jurisdiction_id)
             SELECT 'Juniper Orbit', entity_type.id, jurisdiction.id FROM entity_type, jurisdiction RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let conversation = Uuid::new_v4();
        let message = Uuid::new_v4();
        let inserted = Utc::now();
        let subject = "Re: ARAG CaseAssist #4900000-002";
        let body = "Hello, I would like to book a consultation.";
        sqlx::query(
            "INSERT INTO inbox_conversation
             (id, firm_id, channel, external_address, subject, provider_account, person_id, inserted_at, updated_at)
             VALUES ($1, $2, 'email', 'juniper@example.test', $4, 'saffron-reviewer@example.test', $3, now(), now())",
        )
        .bind(conversation)
        .bind(firm)
        .bind(member)
        .bind(subject)
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO message
             (id, conversation_id, direction, body, provider_message_id, delivery_state, occurred_at, inserted_at, updated_at)
             VALUES ($1, $2, 'inbound', $3, '<saffron@example.test>', 'received', $4, now(), now())",
        )
        .bind(message)
        .bind(conversation)
        .bind(body)
        .bind(inserted.to_rfc3339())
        .execute(pg.pool())
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO plan_intake
             (id, firm_id, conversation_id, source_message_id, provider, member_name, member_email, member_person_id,
              member_entity_id, plan_case_number, plan_matter_type, assigned_at, plan_portal_only, conflict_summary,
              conflict_blocking, conflict_checked, status)
             VALUES (gen_random_uuid(), $1, $2, $3, 'arag', 'Juniper Orbit', 'juniper@example.test', $4, $5,
                     '4900000-002', 'will', now(), false, '[]', false, false, 'staged')",
        )
        .bind(firm)
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .bind(member)
        .bind(entity)
        .execute(pg.pool())
        .await
        .unwrap();
        let row = store::inbox::UnprocessedRow {
            id: message,
            conversation_id: conversation,
            firm_id: firm,
            project_id: None,
            channel: "email".into(),
            provider_message_id: Some("<saffron@example.test>".into()),
            external_address: "juniper@example.test".into(),
            external_name: None,
            subject: Some(subject.into()),
            body: body.into(),
            occurred_at: inserted.to_rfc3339(),
            inserted_at: inserted,
        };
        (actor, row)
    }

    fn owner(person: Option<Uuid>) -> SessionData {
        let mut session = SessionData::fresh("owner", store::persons::Role::Owner);
        session.person_id = person;
        session
    }

    async fn body(response: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_first_contact_drafts_once_records_the_receipt_and_waits_for_a_booking() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (actor, row) = seed_first_contact(&pg).await;
            let session = owner(Some(actor));

            // Automation and scoped sessions never draft.
            let mut ci = session.clone();
            ci.source = SessionSource::Ci;
            assert!(prepare(&state, &ci, actor, &row).await.unwrap().is_none());
            let request = |id: Uuid, attempt: Option<Uuid>, gmail: Option<&str>| {
                Json(DraftRequest {
                    id,
                    attempt,
                    gmail_draft_id: gmail.map(str::to_string),
                })
            };
            assert!(matches!(
                draft(
                    State(state.clone()),
                    LawyerSession(ci.clone()),
                    request(Uuid::nil(), None, None)
                )
                .await,
                Err(ApiError::Forbidden)
            ));
            assert!(matches!(
                draft(
                    State(state.clone()),
                    LawyerSession(owner(None)),
                    request(Uuid::nil(), None, None)
                )
                .await,
                Err(ApiError::Forbidden)
            ));
            assert!(matches!(
                reconcile(State(state.clone()), LawyerSession(ci)).await,
                Err(ApiError::Forbidden)
            ));
            assert!(matches!(
                reconcile(State(state.clone()), LawyerSession(owner(None))).await,
                Err(ApiError::Forbidden)
            ));

            // Nothing accepted yet: the calendar needs no check.
            let idle = body(
                reconcile(State(state.clone()), LawyerSession(session.clone()))
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(idle["calendar_checked"], true);

            let Some(Outcome::Draft { id, .. }) =
                prepare(&state, &session, actor, &row).await.unwrap()
            else {
                panic!("a direct first contact prepares a draft")
            };
            // A foreign receipt reads as not found.
            assert!(matches!(
                draft(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    request(Uuid::now_v7(), None, None)
                )
                .await,
                Err(ApiError::NotFound)
            ));
            let reserved = body(
                draft(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    request(id, None, None),
                )
                .await
                .unwrap(),
            )
            .await;
            let attempt: Uuid = serde_json::from_value(reserved["attempt"].clone()).unwrap();
            for bad in [
                request(id, Some(attempt), None),
                request(id, None, Some("draft")),
                request(id, Some(attempt), Some("")),
                request(id, Some(attempt), Some("has space")),
            ] {
                assert_eq!(
                    draft(State(state.clone()), LawyerSession(session.clone()), bad)
                        .await
                        .unwrap()
                        .status(),
                    axum::http::StatusCode::BAD_REQUEST
                );
            }
            assert!(matches!(
                draft(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    request(id, Some(Uuid::now_v7()), Some("r-synthetic"))
                )
                .await,
                Err(ApiError::NotFound)
            ));
            let accepted = body(
                draft(
                    State(state.clone()),
                    LawyerSession(session.clone()),
                    request(id, Some(attempt), Some("r-synthetic")),
                )
                .await
                .unwrap(),
            )
            .await;
            assert_eq!(accepted["accepted"], true);

            // Accepted and awaiting a consultation; no calendar is connected, so none is checked.
            let waiting = body(
                reconcile(State(state.clone()), LawyerSession(session.clone()))
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(waiting["calendar_checked"], false);
            assert_eq!(waiting["consult_booked"], serde_json::json!([]));

            store::attorney_calendars::register(
                &pg,
                actor,
                "saffron-reviewer@example.test",
                store::attorney_calendars::CalendarKind::Primary,
            )
            .await
            .unwrap();
            let mut connected = state.clone();
            connected.integration_providers = std::sync::Arc::new(BookedCalendar);
            let mut session = session;
            session.email = Some("saffron-reviewer@example.test".into());
            store::test_support::refuse_writes(&pg, "plan_first_contact").await;
            let unsaved = reconcile(State(connected.clone()), LawyerSession(session.clone())).await;
            assert!(matches!(unsaved, Err(ApiError::Db(_))));
            store::test_support::accept_writes(&pg, "plan_first_contact").await;
            let booked = body(
                reconcile(State(connected.clone()), LawyerSession(session.clone()))
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(booked["calendar_checked"], true);
            assert_eq!(booked["consult_booked"], serde_json::json!([id]));
            assert_eq!(booked["follow_up_due"], serde_json::json!([]));
            // A recorded booking no longer waits.
            let settled = body(
                reconcile(State(connected), LawyerSession(session))
                    .await
                    .unwrap(),
            )
            .await;
            assert_eq!(settled["consult_booked"], serde_json::json!([]));
        })
        .await;
    }

    #[test]
    fn store_refusals_map_to_not_found_and_unavailable() {
        assert!(matches!(
            ApiError::from(Error::Forbidden),
            ApiError::NotFound
        ));
        assert!(matches!(
            ApiError::from(Error::Unavailable),
            ApiError::Db(_)
        ));
    }

    /// A first-contact record that cannot be read asks for a review instead of
    /// drafting, and a lawyer without the Firm's access learns nothing.
    #[tokio::test]
    async fn an_unreadable_record_asks_for_review_and_a_stranger_finds_nothing() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (actor, row) = seed_first_contact(&pg).await;
            let state = crate::expense_forms::tests::api_state(db.clone()).await;
            let session = owner(Some(actor));
            store::test_support::hide_table(&pg, "plan_first_contact").await;
            let unread = prepare(&state, &session, actor, &row).await.unwrap();
            store::test_support::restore_table(&pg, "plan_first_contact").await;
            assert!(matches!(unread, Some(Outcome::NeedsReview { .. })));

            let stranger = Uuid::now_v7();
            let mut session = owner(Some(stranger));
            session.role = store::persons::Role::Lawyer;
            assert!(matches!(
                prepare(&state, &session, stranger, &row).await,
                Err(ApiError::NotFound)
            ));
            let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM plan_first_contact")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(kept, 0);
        })
        .await;
    }
}
