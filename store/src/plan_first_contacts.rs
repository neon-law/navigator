//! Conflict screening and draft receipts for direct Legal Plan member inquiries.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use crate::{
    application_store::ApplicationStore,
    conflict_checks,
    firm_capability::FirmCapability,
    inbox::UnprocessedRow,
    persons::Role,
    plan_assignment::{self, PlanProvider},
    postgres::PostgresDb,
};

const REPLY_TEMPLATE_VERSION: i32 = 1;
const REPLY_TEMPLATE: &str = "Thank you for reaching out. You can book a consultation here:\n\n\
    {{consultation_url}}\n\nWe do not represent you until you sign an engagement letter.";

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    NeedsReview {
        reason: &'static str,
        conflict_check_id: Option<Uuid>,
    },
    Draft {
        id: Uuid,
        conflict_check_id: Uuid,
        body: String,
        mailbox: String,
        gmail_draft_id: Option<String>,
    },
}

impl Outcome {
    #[must_use]
    pub const fn awaits_review(&self) -> bool {
        matches!(
            self,
            Self::NeedsReview { .. }
                | Self::Draft {
                    gmail_draft_id: None,
                    ..
                }
        )
    }
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("plan first contact is unavailable")]
    Unavailable,
    #[error("plan first contact is outside the caller's scope")]
    Forbidden,
}

impl From<sqlx::Error> for Error {
    fn from(_: sqlx::Error) -> Self {
        Self::Unavailable
    }
}

fn held(reason: &'static str, conflict_check_id: Option<Uuid>) -> Outcome {
    Outcome::NeedsReview {
        reason,
        conflict_check_id,
    }
}

fn subject_case(subject: &str) -> Option<(PlanProvider, String)> {
    let spelling = subject.to_ascii_lowercase();
    let mut candidates = PlanProvider::ALL
        .into_iter()
        .filter(|provider| match provider {
            PlanProvider::Arag => true,
            PlanProvider::LegalEase => {
                spelling.contains("legalease") || spelling.contains("member case")
            }
            PlanProvider::LegalShield => spelling.contains("legalshield"),
        })
        .filter_map(|provider| Some((provider, plan_assignment::case_number(provider, subject)?)));
    let first = candidates.next()?;
    candidates.next().is_none().then_some(first)
}

async fn authority() -> Result<PostgresDb, Error> {
    PostgresDb::application()
        .await
        .map_err(|_| Error::Unavailable)
}

async fn authorize(
    db: &ApplicationStore,
    role: Role,
    actor: Uuid,
    firm: Uuid,
) -> Result<(), Error> {
    if !role.is_lawyer_tier() {
        return Err(Error::Forbidden);
    }
    let decision = FirmCapability::ScreenConflicts
        .resolve(db, role, Some(actor), firm)
        .await
        .map_err(|_| Error::Unavailable)?;
    if !decision.is_allowed() {
        return Err(Error::Forbidden);
    }
    Ok(())
}

/// Prepare one unsent booking reply for direct first contact from the verified member on
/// a matching Staged Assignment. A notice from a plan or a subject marker alone is insufficient.
///
/// # Errors
/// Refuses when the store or the caller's Firm access is unavailable.
pub async fn prepare(
    db: &ApplicationStore,
    role: Role,
    actor: Uuid,
    row: &UnprocessedRow,
    consultation_url: &str,
) -> Result<Option<Outcome>, Error> {
    if row.channel != "email"
        || row.project_id.is_some()
        || plan_assignment::provider_for_sender(&row.external_address).is_some()
    {
        return Ok(None);
    }
    let Some((provider, case)) = row.subject.as_deref().and_then(subject_case) else {
        return Ok(None);
    };
    authorize(db, role, actor, row.firm_id).await?;
    let pg = authority().await?;
    let messages = sqlx::query_as::<_, (String, Option<Uuid>)>(
        "SELECT c.provider_account, c.person_id
         FROM message m JOIN inbox_conversation c ON c.id = m.conversation_id
         WHERE m.id = $1 AND c.firm_id = $2 AND m.direction = 'inbound'
           AND c.project_id IS NULL AND c.trashed_at IS NULL
           AND m.provider_message_id IS NOT NULL
           AND NOT EXISTS (
               SELECT FROM message prior WHERE prior.conversation_id = c.id
                 AND prior.direction IN ('inbound', 'outbound')
                 AND (prior.inserted_at, prior.id) < (m.inserted_at, m.id)
           )",
    )
    .bind(row.id)
    .bind(row.firm_id)
    .fetch_optional(pg.pool())
    .await?;
    let Some((mailbox, Some(person))) = messages else {
        return Ok(Some(held(
            "Confirm the member and the first inbound message.",
            None,
        )));
    };
    if crate::conflicts::is_screened_client(db, row.firm_id, person)
        .await
        .map_err(|_| Error::Unavailable)?
    {
        return Ok(None);
    }
    let Some((assignment, member_name, entity)) =
        matching_assignment(&pg, row, provider, &case, person).await?
    else {
        return Ok(Some(held(
            "Confirm which referral and member this message belongs to.",
            None,
        )));
    };

    if let Some(outcome) = prepared(&pg, assignment, row.id, actor, &mailbox).await? {
        return Ok(Some(outcome));
    }
    let aliases = row
        .external_name
        .iter()
        .filter(|name| name.as_str() != member_name)
        .cloned()
        .collect();
    let query = conflict_checks::Query {
        names: vec![member_name],
        aliases,
        emails: vec![row.external_address.clone()],
    };
    let report = conflict_checks::record_lookup(
        db,
        role,
        actor,
        row.firm_id,
        query,
        Some(conflict_checks::Prospect {
            person_id: person,
            entity_id: entity,
            correspondence: &row.body,
        }),
    )
    .await
    .map_err(|_| Error::Unavailable)?;
    if !report.matches.is_empty() || !report.graph_findings.is_empty() {
        return Ok(Some(held(
            "The Conflict Check needs Lawyer Review.",
            Some(report.id),
        )));
    }
    sqlx::query(
        "INSERT INTO plan_first_contact
         (id, firm_id, assignment_id, message_id, conflict_check_id, actor_person_id, reply_template_version, reply_body)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT (assignment_id) DO NOTHING",
    )
    .bind(Uuid::now_v7())
    .bind(row.firm_id)
    .bind(assignment)
    .bind(row.id)
    .bind(report.id)
    .bind(actor)
    .bind(REPLY_TEMPLATE_VERSION)
    .bind(REPLY_TEMPLATE.replace("{{consultation_url}}", consultation_url))
    .execute(pg.pool())
    .await?;
    prepared(&pg, assignment, row.id, actor, &mailbox).await
}

async fn matching_assignment(
    pg: &PostgresDb,
    row: &UnprocessedRow,
    provider: PlanProvider,
    case: &str,
    person: Uuid,
) -> Result<Option<(Uuid, String, Uuid)>, Error> {
    let assignments = sqlx::query_as::<_, (Uuid, Option<String>, Option<Uuid>)>(
        "SELECT id, member_name, member_entity_id FROM plan_intake
         WHERE firm_id = $1 AND provider = $2 AND lower(plan_case_number) = lower($3)
           AND lower(member_email) = lower($4) AND status = 'staged' AND project_id IS NULL
           AND (member_person_id IS NULL OR member_person_id = $5)
         ORDER BY id LIMIT 2",
    )
    .bind(row.firm_id)
    .bind(provider.as_str())
    .bind(case)
    .bind(&row.external_address)
    .bind(person)
    .fetch_all(pg.pool())
    .await?;
    Ok(match assignments.as_slice() {
        [(assignment, Some(name), Some(entity))] => Some((*assignment, name.clone(), *entity)),
        _ => None,
    })
}

async fn prepared(
    pg: &PostgresDb,
    assignment: Uuid,
    message: Uuid,
    actor: Uuid,
    mailbox: &str,
) -> Result<Option<Outcome>, Error> {
    let saved = sqlx::query_as::<_, (Uuid, Uuid, Uuid, Uuid, String, Option<String>)>(
        "SELECT id, message_id, actor_person_id, conflict_check_id, reply_body, gmail_draft_id
         FROM plan_first_contact WHERE assignment_id = $1",
    )
    .bind(assignment)
    .fetch_optional(pg.pool())
    .await?;
    Ok(saved.map(
        |(id, source, owner, conflict_check_id, body, gmail_draft_id)| {
            if message != source || owner != actor {
                Outcome::NeedsReview {
                    reason: "This referral already has a first-contact review.",
                    conflict_check_id: None,
                }
            } else {
                Outcome::Draft {
                    id,
                    conflict_check_id,
                    body,
                    gmail_draft_id,
                    mailbox: mailbox.into(),
                }
            }
        },
    ))
}

/// Reserve a provider draft attempt. A lost response leaves a bounded lease for retry.
///
/// # Errors
/// Refuses a foreign receipt or an unavailable store.
pub async fn reserve_draft(
    db: &ApplicationStore,
    role: Role,
    actor: Uuid,
    id: Uuid,
) -> Result<Option<Uuid>, Error> {
    let pg = authority().await?;
    let firm = contact_firm(&pg, actor, id).await?;
    authorize(db, role, actor, firm).await?;
    let attempt = Uuid::now_v7();
    let reserved = sqlx::query_scalar(
        "UPDATE plan_first_contact SET draft_attempt = $4, draft_attempted_at = now()
         WHERE id = $1 AND actor_person_id = $2 AND firm_id = $3 AND gmail_draft_id IS NULL
           AND (draft_attempted_at IS NULL OR draft_attempted_at < now() - interval '5 minutes')
           AND EXISTS (
               SELECT FROM plan_intake a JOIN message m ON m.id = plan_first_contact.message_id
               JOIN inbox_conversation c ON c.id = m.conversation_id
               WHERE a.id = plan_first_contact.assignment_id AND a.status = 'staged'
                 AND a.firm_id = $3 AND c.firm_id = $3
                 AND a.project_id IS NULL AND c.project_id IS NULL AND c.trashed_at IS NULL
           )
         RETURNING draft_attempt",
    )
    .bind(id)
    .bind(actor)
    .bind(firm)
    .bind(attempt)
    .fetch_optional(pg.pool())
    .await?;
    Ok(reserved)
}

/// Record an unsent provider draft and when to follow up if there is no consultation.
///
/// # Errors
/// Refuses a foreign receipt, stale attempt, or unavailable store.
pub async fn record_draft(
    db: &ApplicationStore,
    role: Role,
    actor: Uuid,
    id: Uuid,
    attempt: Uuid,
    draft: &str,
) -> Result<(), Error> {
    let pg = authority().await?;
    let firm = contact_firm(&pg, actor, id).await?;
    authorize(db, role, actor, firm).await?;
    let result = sqlx::query(
        "UPDATE plan_first_contact
         SET gmail_draft_id = $5, accepted_at = coalesce(accepted_at, now()),
             follow_up_at = coalesce(follow_up_at, now() + interval '2 days')
         WHERE id = $1 AND actor_person_id = $2 AND firm_id = $3 AND draft_attempt = $4
           AND (gmail_draft_id IS NULL OR gmail_draft_id = $5)",
    )
    .bind(id)
    .bind(actor)
    .bind(firm)
    .bind(attempt)
    .bind(draft)
    .execute(pg.pool())
    .await?;
    if result.rows_affected() == 0 {
        return Err(Error::Forbidden);
    }
    Ok(())
}

async fn contact_firm(pg: &PostgresDb, actor: Uuid, id: Uuid) -> Result<Uuid, Error> {
    sqlx::query_scalar(
        "SELECT firm_id FROM plan_first_contact WHERE id = $1 AND actor_person_id = $2",
    )
    .bind(id)
    .bind(actor)
    .fetch_optional(pg.pool())
    .await?
    .ok_or(Error::Forbidden)
}

#[derive(Serialize)]
pub struct PendingContact {
    pub id: Uuid,
    #[serde(skip)]
    pub email: String,
    pub accepted_at: DateTime<Utc>,
    pub follow_up_at: DateTime<Utc>,
}

/// The signed-in lawyer's accepted first contacts still waiting for a booked consultation.
///
/// # Errors
/// Refuses when the store or Firm access cannot be checked.
pub async fn pending(
    db: &ApplicationStore,
    role: Role,
    actor: Uuid,
) -> Result<Vec<PendingContact>, Error> {
    let pg = authority().await?;
    let firms = crate::firm_capability::allowed_firm_ids(
        db,
        role,
        Some(actor),
        FirmCapability::ScreenConflicts,
    )
    .await
    .map_err(|_| Error::Unavailable)?;
    let rows = sqlx::query_as::<_, (Uuid, String, DateTime<Utc>, DateTime<Utc>)>(
        "SELECT fc.id, c.external_address, fc.accepted_at, fc.follow_up_at
         FROM plan_first_contact fc JOIN message m ON m.id = fc.message_id
         JOIN inbox_conversation c ON c.id = m.conversation_id AND c.firm_id = fc.firm_id
         WHERE fc.actor_person_id = $1 AND fc.firm_id = ANY($2) AND c.trashed_at IS NULL
           AND fc.calendar_event_id IS NULL AND fc.accepted_at IS NOT NULL
         ORDER BY fc.follow_up_at, fc.id",
    )
    .bind(actor)
    .bind(firms)
    .fetch_all(pg.pool())
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, email, accepted_at, follow_up_at)| PendingContact {
            id,
            email,
            accepted_at,
            follow_up_at,
        })
        .collect())
}

/// File a verified Calendar event match against the lawyer's first-contact receipt.
///
/// # Errors
/// Refuses when the receipt is outside the caller's scope or the store is unavailable.
pub async fn record_booking(
    db: &ApplicationStore,
    role: Role,
    actor: Uuid,
    id: Uuid,
    event: &str,
    at: DateTime<Utc>,
) -> Result<(), Error> {
    let pg = authority().await?;
    let firm = contact_firm(&pg, actor, id).await?;
    authorize(db, role, actor, firm).await?;
    sqlx::query(
        "UPDATE plan_first_contact SET calendar_event_id = $4, calendar_event_at = $5
         WHERE id = $1 AND actor_person_id = $2 AND firm_id = $3
           AND calendar_event_id IS NULL AND accepted_at IS NOT NULL AND $5 >= accepted_at",
    )
    .bind(id)
    .bind(actor)
    .bind(firm)
    .bind(event)
    .bind(at)
    .execute(pg.pool())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_held_outcomes_and_unsaved_drafts_await_review() {
        let draft = |gmail_draft_id: Option<&str>| Outcome::Draft {
            id: Uuid::nil(),
            conflict_check_id: Uuid::nil(),
            body: "Synthetic reply".into(),
            mailbox: "intake@example.com".into(),
            gmail_draft_id: gmail_draft_id.map(str::to_owned),
        };
        assert!(held("Confirm the member.", None).awaits_review());
        assert!(draft(None).awaits_review());
        assert!(!draft(Some("synthetic-draft")).awaits_review());
        assert!(matches!(
            Error::from(sqlx::Error::RowNotFound),
            Error::Unavailable
        ));
    }

    async fn seed_first_contact(pg: &PostgresDb) -> (Uuid, Uuid, UnprocessedRow) {
        let firm: Uuid = sqlx::query_scalar(
            "INSERT INTO firm (name, slug, status) VALUES ('Cerulean Firm', 'cerulean-firm', 'active') RETURNING id",
        ).fetch_one(pg.pool()).await.unwrap();
        let actor: Uuid = sqlx::query_scalar(
            "INSERT INTO person (name, email, role)
             VALUES ('Reviewer', 'reviewer@example.test', 'owner') RETURNING id",
        )
        .fetch_one(pg.pool())
        .await
        .unwrap();
        let people: Vec<Uuid> = sqlx::query_scalar(
            "INSERT INTO person (name, email, originating_firm_id) VALUES
             ('Juniper Orbit', 'juniper@example.test', $1),
             ('Cobalt Compass', 'cobalt@example.test', $1) RETURNING id",
        )
        .bind(firm)
        .fetch_all(pg.pool())
        .await
        .unwrap();
        let entity: Uuid = sqlx::query_scalar(
            "WITH jurisdiction AS (INSERT INTO jurisdiction (name) VALUES ('Synthetic State') RETURNING id),
                  entity_type AS (INSERT INTO entity_type (name) VALUES ('Synthetic Type') RETURNING id)
             INSERT INTO entity (name, entity_type_id, jurisdiction_id)
             SELECT 'Juniper Orbit', entity_type.id, jurisdiction.id FROM entity_type, jurisdiction RETURNING id",
        ).fetch_one(pg.pool()).await.unwrap();
        let conversation = Uuid::new_v4();
        let message = Uuid::new_v4();
        let inserted = Utc::now();
        let subject = "Re: ARAG CaseAssist #4900000-001";
        let body = "The other party is Cobalt Compass.";
        sqlx::query(
            "INSERT INTO inbox_conversation
             (id, firm_id, channel, external_address, subject, provider_account, person_id, inserted_at, updated_at)
             VALUES ($1, $2, 'email', 'juniper@example.test', $4, 'reviewer@example.test', $3, now(), now())",
        ).bind(conversation).bind(firm).bind(people[0]).bind(subject).execute(pg.pool()).await.unwrap();
        sqlx::query(
            "INSERT INTO message
             (id, conversation_id, direction, body, provider_message_id, delivery_state, occurred_at, inserted_at, updated_at)
             VALUES ($1, $2, 'inbound', $3, '<synthetic@example.test>', 'received', $4, now(), now())",
        ).bind(message).bind(conversation).bind(body).bind(inserted.to_rfc3339()).execute(pg.pool()).await.unwrap();
        sqlx::query(
            "INSERT INTO plan_intake
             (id, firm_id, conversation_id, source_message_id, provider, member_name, member_email, member_person_id,
              member_entity_id, plan_case_number, plan_matter_type, assigned_at, plan_portal_only, conflict_summary,
              conflict_blocking, conflict_checked, status)
             VALUES (gen_random_uuid(), $1, $2, $3, 'arag', 'Juniper Orbit', 'juniper@example.test', $4, $5,
                     '4900000-001', 'will', now(), false, '[]', false, false, 'staged')",
        ).bind(firm).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(people[0]).bind(entity)
        .execute(pg.pool()).await.unwrap();
        let row = UnprocessedRow {
            id: message,
            conversation_id: conversation,
            firm_id: firm,
            project_id: None,
            channel: "email".into(),
            provider_message_id: Some("<synthetic@example.test>".into()),
            external_address: "juniper@example.test".into(),
            external_name: None,
            subject: Some(subject.into()),
            body: body.into(),
            occurred_at: inserted.to_rfc3339(),
            inserted_at: inserted,
        };
        (actor, people[1], row)
    }

    fn drafted(outcome: Option<Outcome>) -> Option<(Uuid, String)> {
        match outcome {
            Some(Outcome::Draft { id, body, .. }) => Some((id, body)),
            _ => None,
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn direct_contact_with_a_match_never_reserves_a_draft_and_a_retry_reuses_the_receipt() {
        let (options, _) = crate::postgres::fixtures::test_postgres();
        let fixture = crate::test_support::PostgresFixture::create(options)
            .await
            .unwrap();
        let pg = fixture.postgres();
        let db = ApplicationStore::from(pg.clone());
        let (actor, other_party, row) = seed_first_contact(pg).await;
        PostgresDb::with_application_db(pg.clone(), async {
            let url = "https://example.test/consultation";
            // Only a first email naming one plan case reaches the Firm's reviewer.
            let mut text = row.clone();
            text.channel = "sms".into();
            let skipped = prepare(&db, Role::Owner, actor, &text, url).await.unwrap();
            assert!(skipped.is_none());
            let mut unmarked = row.clone();
            unmarked.subject = None;
            let skipped = prepare(&db, Role::Owner, actor, &unmarked, url).await.unwrap();
            assert!(skipped.is_none());
            let client = prepare(&db, Role::Client, actor, &row, url).await;
            assert!(matches!(client, Err(Error::Forbidden)));
            let outsider = prepare(&db, Role::Lawyer, actor, &row, url).await;
            assert!(matches!(outsider, Err(Error::Forbidden)));
            let mut later = row.clone();
            later.id = Uuid::new_v4();
            let held_message = prepare(&db, Role::Owner, actor, &later, url).await.unwrap();
            assert!(matches!(
                held_message,
                Some(Outcome::NeedsReview { reason: "Confirm the member and the first inbound message.", .. })
            ));
            let mut another = row.clone();
            another.subject = Some("Re: ARAG CaseAssist #4900000-002".into());
            let held_referral = prepare(&db, Role::Owner, actor, &another, url).await.unwrap();
            assert!(matches!(
                held_referral,
                Some(Outcome::NeedsReview { reason: "Confirm which referral and member this message belongs to.", .. })
            ));

            let mut signed = row.clone();
            signed.external_name = Some("J. Orbit".into());
            let blocked = prepare(&db, Role::Owner, actor, &signed, url).await.unwrap();
            assert!(matches!(
                blocked,
                Some(Outcome::NeedsReview {
                    conflict_check_id: Some(_),
                    ..
                })
            ));
            assert_eq!(drafted(blocked), None);
            let drafts = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM plan_first_contact")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(drafts, 0);

            // The Firm corrected a mistaken directory attribution.
            sqlx::query("UPDATE person SET originating_firm_id = NULL WHERE id = $1")
                .bind(other_party)
                .execute(pg.pool())
                .await
                .unwrap();
            let prepared = prepare(&db, Role::Owner, actor, &row, url).await.unwrap();
            let (id, body) = drafted(prepared).expect("a first contact is drafted");
            assert!(body.contains(url));
            assert!(matches!(
                prepare(&db, Role::Owner, actor, &row, url).await.unwrap(),
                Some(Outcome::Draft { id: retried, .. }) if retried == id
            ));
            let colleague: Uuid = sqlx::query_scalar(
                "INSERT INTO person (name, email, role) VALUES ('Colleague', 'colleague@example.test', 'owner') RETURNING id",
            )
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let taken = prepare(&db, Role::Owner, colleague, &row, url).await.unwrap();
            assert!(matches!(
                taken,
                Some(Outcome::NeedsReview { reason: "This referral already has a first-contact review.", .. })
            ));
            let attempt = reserve_draft(&db, Role::Owner, actor, id)
                .await
                .unwrap()
                .unwrap();
            let stale = record_draft(&db, Role::Owner, actor, id, Uuid::new_v4(), "synthetic-draft").await;
            assert!(matches!(stale, Err(Error::Forbidden)));
            assert_eq!(
                reserve_draft(&db, Role::Owner, actor, id).await.unwrap(),
                None
            );
            record_draft(&db, Role::Owner, actor, id, attempt, "synthetic-draft")
                .await
                .unwrap();
            let contacts = pending(&db, Role::Owner, actor).await.unwrap();
            assert_eq!(contacts.len(), 1);
            assert_eq!(
                contacts[0].follow_up_at - contacts[0].accepted_at,
                chrono::Duration::days(2)
            );
            record_booking(
                &db,
                Role::Owner,
                actor,
                id,
                "synthetic-booking",
                contacts[0].accepted_at + chrono::Duration::hours(4),
            )
            .await
            .unwrap();
            assert!(pending(&db, Role::Owner, actor).await.unwrap().is_empty());

            // The Firm already represents this member, so the message is not a first contact.
            let open = "Synthetic open matter";
            let open = crate::test_support::seed_project_on_firm(&db, Some(row.firm_id), open).await;
            sqlx::query(
                "INSERT INTO person_project_role (project_id,person_id,participation,is_client_dri)
                 SELECT $1,person_id,'client',true FROM inbox_conversation WHERE id=$2",
            )
            .bind(open.id)
            .bind(row.conversation_id)
            .execute(pg.pool())
            .await
            .unwrap();
            let represented = prepare(&db, Role::Owner, actor, &row, url).await.unwrap();
            assert!(represented.is_none());
        })
        .await
        .unwrap();
        fixture.close().await.unwrap();
    }

    #[test]
    fn recognizes_one_plan_case_without_treating_subject_as_consent() {
        assert_eq!(
            subject_case("Re: CaseAssist #4900000-001"),
            Some((PlanProvider::Arag, "4900000-001".into()))
        );
        assert_eq!(
            subject_case("Re: CaseAssist #4900000-001 and Member Case #400001"),
            None
        );
        assert_eq!(subject_case("Re: Case #400001"), None);
        assert_eq!(subject_case("Is my employer's legal plan available?"), None);
    }
}
