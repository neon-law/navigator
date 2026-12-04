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
        let matched: Vec<_> = pending
            .iter()
            .map(|contact| consultation(&events, &title, contact))
            .collect();
        let mut counts = std::collections::HashMap::new();
        for (event, _) in matched.iter().flatten() {
            *counts.entry(&event.id).or_insert(0) += 1;
        }
        for (contact, booking) in pending.into_iter().zip(matched) {
            if let Some((event, at)) =
                booking.filter(|(event, _)| counts.get(&event.id) == Some(&1))
            {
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
            } else if contact.follow_up_at <= now {
                follow_up.push(contact);
            }
        }
    }
    Ok(Json(serde_json::json!({
        "calendar_checked": calendar_checked, "consult_booked": booked, "follow_up_due": follow_up,
    }))
    .into_response())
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
}
