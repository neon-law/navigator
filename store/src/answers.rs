//! One respondent's answer to one question, and every query against the
//! table.
//!
//! Commands use PostgreSQL whenever its host is configured; see
//! [storage models](../../docs/storage-models.md#matter-records).
//!
//! # Append-only
//!
//! Re-asks (verification) and corrections are **new rows, never updates**,
//! and latest-per-`(notation_id, state_name)` wins on read. There is no
//! unique constraint, and this module exports no update and no delete.
//! That is the guarantee's whole enforcement: the invariant lives in the
//! command seam's shape, the same way `store::sent_emails` carries it.
//! `no_update_or_delete_is_exported` pins it against a future edit.
//!
//! # Who answered, and who typed it
//!
//! `person_id` is the **respondent** — whose answer it is.
//! [`NewAnswer::source`] and [`NewAnswer::authored_by_person_id`] record
//! *who supplied it*: lawyer filling it in on the client's behalf, or the
//! client themselves through the magic link. A two-sided intake can
//! interleave both authorships on one notation, and the data lake can tell
//! them apart.
//!
//! `notation_id` scopes the answer to the Notation that collected it, and
//! `state_name` carries the full `<type>__<role>` questionnaire state
//! (`entity__company`, `entity__subsidiary`) so two records of the same type
//! stay distinct — the bare `question_id` alone would collapse them.
//!
//! A later Notation on the same Project reuses the latest still-valid answer
//! for that `state_name` and respondent ([`latest_for_project_state`]): the
//! walk shows it to confirm, and a correction appends on the current
//! Notation. An optional [`Answer::expires_at`] bounds freshness; an expired
//! answer is asked again. Reuse never reads another Project or respondent.
//!
//! # The `value` column is the ported JSONB
//!
//! It carries three shapes: primitives as `{"value": …}` ([`primitive`]),
//! singular record answers mirroring the row they create or select, and
//! aggregates as an array of that shape. PostgreSQL stores the payload as
//! non-null JSONB; `value_round_trips_all_three_shapes` and
//! `value_carries_arbitrary_nesting` cover its accepted shapes. Read a stored
//! value through [`primitive_str`] or [`display_value`] rather than
//! destructuring it at a call site.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value as Json};
use uuid::Uuid;

use crate::application_store::ApplicationStore;
use crate::postgres::matter;

/// The table these rows live in.
pub(crate) const TABLE: &str = "answer";

/// `answers.source` — lawyer entered the answer on the client's behalf.
pub const SOURCE_LAWYER: &str = "lawyer";
/// `answers.source` — the client self-entered the answer (magic link).
pub const SOURCE_CLIENT: &str = "client";
/// `answers.source` — machine-extracted from a recorded sitting's
/// transcript (Navigator MCP/Gemini), neither lawyer- nor client-typed. The distinct
/// value is the human-in-the-loop boundary: a machine-proposed answer is
/// visibly different from a confirmed one, so an attorney can see and
/// correct it before any draft is released to the client.
pub const SOURCE_EXTRACTED: &str = "extracted";

/// Wrap a scalar answer into the primitive JSON envelope `{"value": …}`.
#[must_use]
pub fn primitive(value: &str) -> Json {
    json!({ "value": value })
}

/// Read the inner string of a primitive envelope (`{"value": "…"}`),
/// `None` for a record/aggregate shape or a non-string `value`.
#[must_use]
pub fn primitive_str(value: &Json) -> Option<&str> {
    value.get("value").and_then(Json::as_str)
}

/// The string a template placeholder should render for this answer. A
/// primitive envelope unwraps to its inner scalar; a record/aggregate shape
/// (resolved by the evaluator) falls back to its compact JSON.
#[must_use]
pub fn display_value(value: &Json) -> String {
    match value.get("value") {
        Some(Json::String(s)) => s.clone(),
        Some(other) => other.to_string(),
        None => value.to_string(),
    }
}

/// One answer.
///
/// The application-facing shape: plain Rust types, no engine handles.
/// [`AnswerRow`] is the seam that turns it into (and back out of) what the
/// SDK reads and writes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub id: Uuid,
    pub question_id: Uuid,
    /// The **respondent** — whose answer this is.
    pub person_id: Uuid,
    /// The Notation that collected this answer. `None` for the
    /// person-scoped canonical-seed fixtures (`Answer.yaml`), which have no
    /// Notation behind them; every Notation-bound write site sets it.
    pub notation_id: Option<Uuid>,
    /// Full `<type>__<role>` questionnaire state this answer was given for
    /// (`entity__company`). `None` for bare/seed answers carrying no role.
    /// Render keys on this so two records of one type stay distinct.
    pub state_name: Option<String>,
    /// The ported JSONB payload — see the module header. Read it through
    /// [`primitive_str`] or [`display_value`].
    pub value: Json,
    /// `lawyer` | `client` | `extracted` — who supplied this answer. The
    /// schema ASSERTs the closed set.
    pub source: String,
    /// Who actually typed the answer. `None` for system answers.
    pub authored_by_person_id: Option<Uuid>,
    /// Instant after which this answer is no longer a Project Answer. `None`
    /// means it stays reusable until a later row supersedes it.
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    pub inserted_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Errors reading or writing an answer.
#[derive(Debug, thiserror::Error)]
pub enum AnswerError {
    #[error(transparent)]
    Postgres(#[from] matter::MatterAuthorityError),
    /// A database operation failed.
    /// A write reported success but returned no row, or returned one this
    /// module could not read back — see [`AnswerRow::into_answer`].
    #[error("writing an answer returned no usable row")]
    WriteReturnedNothing,
}

/// Everything [`record`] needs to append one answer.
#[derive(Debug, Clone)]
pub struct NewAnswer {
    pub question_id: Uuid,
    /// The respondent — whose answer this is.
    pub person_id: Uuid,
    pub notation_id: Option<Uuid>,
    pub state_name: Option<String>,
    pub value: Json,
    /// `lawyer` | `client` | `extracted`; anything else is refused by the
    /// schema ASSERT. [`NewAnswer::new`] defaults it to [`SOURCE_LAWYER`], so
    /// a writer that names no author records one written by a lawyer.
    pub source: String,
    pub authored_by_person_id: Option<Uuid>,
    pub expires_at: Option<DateTime<Utc>>,
}

impl NewAnswer {
    /// A lawyer-sourced answer with no notation scope — the bare shape the
    /// canonical seed's person-scoped fixtures use. Narrow it with the
    /// builders below.
    #[must_use]
    pub fn new(question_id: Uuid, person_id: Uuid, value: Json) -> Self {
        Self {
            question_id,
            person_id,
            notation_id: None,
            state_name: None,
            value,
            source: SOURCE_LAWYER.to_string(),
            authored_by_person_id: None,
            expires_at: None,
        }
    }

    /// Scope this answer to the Notation that collected it, under the full
    /// `<type>__<role>` questionnaire state.
    #[must_use]
    pub fn in_notation(mut self, notation_id: Uuid, state_name: impl Into<String>) -> Self {
        self.notation_id = Some(notation_id);
        self.state_name = Some(state_name.into());
        self
    }

    /// Record who supplied the answer, as distinct from whose answer it is.
    #[must_use]
    pub fn authored_by(mut self, source: impl Into<String>, person_id: Option<Uuid>) -> Self {
        self.source = source.into();
        self.authored_by_person_id = person_id;
        self
    }

    /// Bound how long this answer remains a Project Answer.
    #[must_use]
    pub fn expires_at(mut self, when: DateTime<Utc>) -> Self {
        self.expires_at = Some(when);
        self
    }
}

/// Append one answer.
///
/// The only writer. The record id is minted from a fresh v4 `Uuid`.
/// Chronology comes from `inserted_at`, floored to PostgreSQL's microsecond
/// precision, with the UUID as a deterministic tie-breaker. This keeps
/// submicrosecond Surreal timestamps ordered exactly as their mirrored rows.
///
/// Nothing here retries a transaction conflict. An append-only table with
/// no unique index has no row for two writers to contend over: each
/// [`record`] call creates its own key, so there is no race to lose.
///
/// # Errors
///
/// [`AnswerError::Db`] if the insert fails — including the schema ASSERT
/// refusing a `source` outside `lawyer`/`client`/`extracted`.
pub async fn record(_db: &ApplicationStore, new: &NewAnswer) -> Result<Answer, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let now = Utc::now();
    let row = Answer {
        id: Uuid::new_v4(),
        question_id: new.question_id,
        person_id: new.person_id,
        notation_id: new.notation_id,
        state_name: new.state_name.clone(),
        value: new.value.clone(),
        source: new.source.clone(),
        authored_by_person_id: new.authored_by_person_id,
        expires_at: new.expires_at,
        inserted_at: now,
        updated_at: now,
    };
    Ok(matter::upsert(&pg, TABLE, &row).await?)
}

/// The most recent answer one respondent gave for one question in one
/// questionnaire state of one Notation — the walker's per-step read.
///
/// "Most recent" is ordered by insertion time at PostgreSQL's microsecond
/// precision, then descending UUID to break timestamp ties consistently in
/// both stores.
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn latest_for_state(
    _db: &ApplicationStore,
    question_id: Uuid,
    state_name: &str,
    person_id: Uuid,
    notation_id: Uuid,
) -> Result<Option<Answer>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let rows = matter::select(&pg, TABLE, json!({"question_id": question_id, "state_name": state_name, "person_id": person_id, "notation_id": notation_id}), &["inserted_at DESC", "id DESC"]).await?;
    Ok(rows.into_iter().next())
}

/// A walk pre-fill: this Notation's latest answer, or a Project Answer from
/// another Notation on the same Project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkPrior {
    pub answer: Answer,
    /// Template title of the Notation that collected this value, when it is
    /// a Project Answer rather than this walk's own row.
    pub source_notation: Option<String>,
}

/// Latest still-valid answer for this `state_name` and respondent on any
/// other Notation in the same Project. Extracted proposals and expired
/// rows are not Project Answers. Matching is on `state_name`, not
/// `question_id`.
///
/// # Errors
///
/// [`AnswerError::Postgres`] if the lookup fails.
pub async fn latest_for_project_state(
    _db: &ApplicationStore,
    person_id: Uuid,
    state_name: &str,
    notation_id: Uuid,
) -> Result<Option<WalkPrior>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let row: Option<(Json, String)> = sqlx::query_as(
        "SELECT to_jsonb(a), t.title
         FROM answer a
         JOIN notation n ON n.id = a.notation_id
         JOIN notation current ON current.id = $3
         JOIN template t ON t.id = n.template_id
         WHERE n.project_id = current.project_id
           AND a.person_id = $1
           AND a.state_name = $2
           AND a.notation_id <> $3
           AND a.source <> 'extracted'
           AND NOT starts_with(COALESCE(n.template_source_commit_sha, ''), $4)
           AND (a.expires_at IS NULL OR a.expires_at > now())
         ORDER BY a.inserted_at DESC, a.id DESC
         LIMIT 1",
    )
    .bind(person_id)
    .bind(state_name)
    .bind(notation_id)
    .bind(crate::templates::COUNSEL_PREVIEW_PREFIX)
    .fetch_optional(pg.pool())
    .await
    .map_err(matter::MatterAuthorityError::from)?;
    row.map(|(value, source_notation)| {
        Ok::<_, matter::MatterAuthorityError>(WalkPrior {
            answer: serde_json::from_value(value)?,
            source_notation: Some(source_notation),
        })
    })
    .transpose()
    .map_err(AnswerError::from)
}

/// The walker's pre-fill: this Notation's latest answer for the state, else
/// the Project Answer for the same respondent and state.
///
/// # Errors
///
/// [`AnswerError::Postgres`] if either lookup fails.
pub async fn prior_for_walk(
    db: &ApplicationStore,
    question_id: Uuid,
    state_name: &str,
    person_id: Uuid,
    notation_id: Uuid,
) -> Result<Option<WalkPrior>, AnswerError> {
    if let Some(answer) =
        latest_for_state(db, question_id, state_name, person_id, notation_id).await?
    {
        return Ok(Some(WalkPrior {
            answer,
            source_notation: None,
        }));
    }
    latest_for_project_state(db, person_id, state_name, notation_id).await
}

/// A current questionnaire answer with its respondent and authorship.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatterAnswer {
    pub notation_id: Uuid,
    pub notation: String,
    pub respondent: String,
    pub question: String,
    pub step: Option<String>,
    pub value: String,
    pub source: String,
    pub author: Option<String>,
    pub recorded_at: DateTime<Utc>,
    /// Template title of the matching Project Answer available when this row
    /// was recorded.
    #[serde(default)]
    pub reused_from: Option<String>,
}

/// Read the latest answer per Notation and questionnaire step through the Project.
/// A replaced version's answers stay on its own review page and are not read here.
/// Review also shows the Person–Entity Role signers frozen when each Notation opened.
/// Person-scoped answers have no matter attribution.
pub async fn current_for_project(
    _db: &ApplicationStore,
    project_id: Uuid,
) -> Result<Vec<MatterAnswer>, AnswerError> {
    current_answers(project_id, None, None).await
}

/// The current answers one client respondent sees on their own matter: only
/// the steps they answer, and only those a person confirmed. A step whose
/// current answer is [`SOURCE_EXTRACTED`] stays hidden until a lawyer or the
/// client records over it, and no other respondent's answers or frozen
/// signer rows are read.
pub async fn current_for_respondent(
    _db: &ApplicationStore,
    project_id: Uuid,
    person_id: Uuid,
) -> Result<Vec<MatterAnswer>, AnswerError> {
    current_answers(project_id, None, Some(person_id)).await
}

/// Read the same current answers for one Notation belonging to this Project.
pub async fn current_for_notation(
    _db: &ApplicationStore,
    project_id: Uuid,
    notation_id: Uuid,
) -> Result<Vec<MatterAnswer>, AnswerError> {
    current_answers(project_id, Some(notation_id), None).await
}

type CurrentAnswerRow = (
    Uuid,
    String,
    String,
    String,
    Option<String>,
    Json,
    String,
    Option<String>,
    DateTime<Utc>,
    Option<String>,
);

const CURRENT_ANSWERS_SQL: &str = "WITH scoped_notations AS (
           SELECT n.id, n.person_id, n.questionnaire_snapshot, n.inserted_at, t.title
           FROM notation n JOIN template t ON t.id = n.template_id
           WHERE n.project_id = $1 AND ($2::uuid IS NULL OR n.id = $2)
             AND (($2::uuid IS NOT NULL AND $3::uuid IS NULL)
                  OR NOT starts_with(COALESCE(n.template_source_commit_sha, ''), $4))
             AND ($2::uuid IS NOT NULL OR NOT notation_is_prior_version(n.id))
         ), current_answers AS (
           SELECT DISTINCT ON (a.notation_id, a.state_name, CASE WHEN a.state_name IS NULL THEN a.question_id END) a.*
           FROM answer a JOIN scoped_notations n ON n.id = a.notation_id
           ORDER BY a.notation_id, a.state_name, CASE WHEN a.state_name IS NULL THEN a.question_id END,
                    a.inserted_at DESC, a.id DESC
         ), review_rows AS (
           SELECT n.id AS notation_id, n.title AS notation, p.name AS respondent,
                  q.prompt AS question, a.state_name AS step, a.value, a.source,
                  author.name AS author, a.inserted_at AS recorded_at, q.id AS question_id,
                  prior.title AS reused_from
           FROM current_answers a JOIN scoped_notations n ON n.id = a.notation_id
           JOIN person p ON p.id = a.person_id JOIN question q ON q.id = a.question_id
           LEFT JOIN person author ON author.id = a.authored_by_person_id
           LEFT JOIN LATERAL (
             SELECT t.title, earlier.value
             FROM answer earlier
             JOIN notation earlier_n ON earlier_n.id = earlier.notation_id
             JOIN template t ON t.id = earlier_n.template_id
             WHERE earlier_n.project_id = $1
               AND earlier.person_id = a.person_id
               AND earlier.state_name = a.state_name
               AND earlier.notation_id IS DISTINCT FROM a.notation_id
               AND earlier.source <> 'extracted'
               AND NOT starts_with(COALESCE(earlier_n.template_source_commit_sha, ''), $4)
               AND (earlier.expires_at IS NULL OR earlier.expires_at > a.inserted_at)
               AND (earlier.inserted_at, earlier.id) < (a.inserted_at, a.id)
             ORDER BY earlier.inserted_at DESC, earlier.id DESC
             LIMIT 1
           ) prior ON prior.value = a.value AND a.source <> 'extracted'
           WHERE $3::uuid IS NULL OR (a.person_id = $3 AND a.source <> 'extracted')
           UNION ALL
           SELECT n.id, n.title, p.name,
                  concat('Signer: ', signer->>'role', ' of ', signer->>'entity_name'),
                  NULL, jsonb_build_object('value', signer->>'name'), 'Person–Entity Role',
                  NULL, n.inserted_at, NULL, NULL
           FROM scoped_notations n JOIN person p ON p.id = n.person_id
           CROSS JOIN LATERAL jsonb_array_elements(
             CASE WHEN jsonb_typeof(n.questionnaire_snapshot->'entity_role_signers') = 'array'
                  THEN n.questionnaire_snapshot->'entity_role_signers' ELSE '[]'::jsonb END
           ) AS signer
           WHERE $3::uuid IS NULL
         )
         SELECT notation_id, notation, respondent, question, step, value, source, author, recorded_at, reused_from
         FROM review_rows
         ORDER BY notation, notation_id, question, question_id, step";

fn matter_answer_from_current_row(
    (
        notation_id,
        notation,
        respondent,
        question,
        step,
        value,
        source,
        author,
        recorded_at,
        reused_from,
    ): CurrentAnswerRow,
) -> MatterAnswer {
    MatterAnswer {
        notation_id,
        notation,
        respondent,
        question: step.as_deref().map_or_else(
            || question.clone(),
            |step| rules::questionnaire_hover::localize_prompt_for_state(&question, step),
        ),
        step,
        value: display_value(&value),
        source,
        author,
        recorded_at,
        reused_from,
    }
}

async fn current_answers(
    project_id: Uuid,
    notation_id: Option<Uuid>,
    respondent: Option<Uuid>,
) -> Result<Vec<MatterAnswer>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let rows = sqlx::query_as::<_, CurrentAnswerRow>(CURRENT_ANSWERS_SQL)
        .bind(project_id)
        .bind(notation_id)
        .bind(respondent)
        .bind(crate::templates::COUNSEL_PREVIEW_PREFIX)
        .fetch_all(pg.pool())
        .await
        .map_err(matter::MatterAuthorityError::from)?;
    Ok(rows
        .into_iter()
        .map(matter_answer_from_current_row)
        .collect())
}

/// Every answer collected by one Notation, oldest first — the transcript
/// read. Ascending because a later row supersedes an earlier one, so a
/// consumer folding this into a map ends holding the latest per key.
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn for_notation(
    _db: &ApplicationStore,
    notation_id: Uuid,
) -> Result<Vec<Answer>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let rows = matter::select(
        &pg,
        TABLE,
        json!({"notation_id": notation_id}),
        &["inserted_at", "id"],
    )
    .await?;
    Ok(rows)
}

/// Every answer one respondent gave in one Notation, oldest first — the
/// same fold as [`for_notation`], narrowed to one side of a two-sided
/// intake.
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn for_person_in_notation(
    _db: &ApplicationStore,
    person_id: Uuid,
    notation_id: Uuid,
) -> Result<Vec<Answer>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let rows = matter::select(
        &pg,
        TABLE,
        json!({"person_id": person_id, "notation_id": notation_id}),
        &["inserted_at", "id"],
    )
    .await?;
    Ok(rows)
}

/// Every answer one respondent gave to one question in one questionnaire
/// state, oldest first — the re-ask history behind a single step.
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn for_question_and_person(
    _db: &ApplicationStore,
    question_id: Uuid,
    person_id: Uuid,
    state_name: Option<&str>,
) -> Result<Vec<Answer>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let mut filter = json!({"question_id": question_id, "person_id": person_id});
    if let Some(state) = state_name {
        filter["state_name"] = json!(state);
    }
    Ok(matter::select(&pg, TABLE, filter, &["inserted_at", "id"]).await?)
}

/// The most recent answer one respondent gave, across every question and
/// notation. The read behind "what did they last say".
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn latest_for_person(
    _db: &ApplicationStore,
    person_id: Uuid,
) -> Result<Option<Answer>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let rows = matter::select(
        &pg,
        TABLE,
        json!({"person_id": person_id}),
        &["inserted_at DESC", "id DESC"],
    )
    .await?;
    Ok(rows.into_iter().next())
}

/// Whether this Notation already carries an answer for this questionnaire
/// state — the seed's idempotence check, which must not re-append on a
/// second boot.
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn exists_for_state(
    _db: &ApplicationStore,
    notation_id: Uuid,
    state_name: &str,
) -> Result<bool, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    Ok(matter::find::<Answer>(
        &pg,
        TABLE,
        json!({"notation_id": notation_id, "state_name": state_name}),
    )
    .await?
    .is_some())
}

/// Whether this respondent already gave exactly this value to this
/// question — the person-scoped seed fixture's idempotence check, which has
/// no Notation to key on.
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn exists_with_value(
    _db: &ApplicationStore,
    question_id: Uuid,
    person_id: Uuid,
    value: &Json,
) -> Result<bool, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    Ok(matter::find::<Answer>(
        &pg,
        TABLE,
        json!({"question_id": question_id, "person_id": person_id, "value": value}),
    )
    .await?
    .is_some())
}

/// Every answer, oldest first — the `/app/lawyer/answers` transparency listing.
///
/// # Errors
///
/// [`AnswerError::Db`] if the lookup fails.
pub async fn list_all(_db: &ApplicationStore) -> Result<Vec<Answer>, AnswerError> {
    let pg = matter::authority_for(TABLE).await?;
    let rows = matter::select(&pg, TABLE, json!({}), &["inserted_at", "id"]).await?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::{
        display_value, exists_for_state, exists_with_value, for_notation, for_person_in_notation,
        for_question_and_person, latest_for_person, latest_for_project_state, latest_for_state,
        list_all, primitive, primitive_str, prior_for_walk, record, NewAnswer, SOURCE_CLIENT,
        SOURCE_EXTRACTED, SOURCE_LAWYER,
    };
    use crate::application_store::ApplicationStore;
    use crate::persons::{self, NewPerson};
    use crate::questions::{self, NewQuestion};
    use chrono::{DateTime, Duration, Utc};
    use serde_json::{json, Value as Json};
    use uuid::Uuid;

    /// A question and a persisted respondent to hang answers off.
    async fn a_question(db: &ApplicationStore, code: &str) -> Uuid {
        questions::create(db, &NewQuestion::new(code, "?", "string"))
            .await
            .unwrap()
            .id
    }

    async fn a_person(db: &ApplicationStore) -> Uuid {
        persons::create(
            db,
            &NewPerson::new(
                "Synthetic answer respondent",
                format!("answer-{}@example.test", Uuid::now_v7()),
            ),
        )
        .await
        .unwrap()
        .id
    }

    async fn a_notation(db: &ApplicationStore, person_id: Uuid) -> Uuid {
        let project = crate::test_support::seed_project_on_firm(
            db,
            None,
            &format!("Synthetic answer project {}", Uuid::now_v7()),
        )
        .await;
        a_notation_on(db, person_id, project.id, "Synthetic answer template").await
    }

    async fn a_notation_on(
        db: &ApplicationStore,
        person_id: Uuid,
        project_id: Uuid,
        title: &str,
    ) -> Uuid {
        let template = crate::test_support::seed_unpinned_project_template(
            db,
            project_id,
            &format!("answer-{}", Uuid::now_v7()),
            title,
            "person",
            None,
        )
        .await;
        let id = Uuid::now_v7();
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        sqlx::query(
            "INSERT INTO notation (id, template_id, person_id, project_id, state) \
             VALUES ($1, $2, $3, $4, 'BEGIN')",
        )
        .bind(id)
        .bind(template.id)
        .bind(person_id)
        .bind(project_id)
        .execute(pg.pool())
        .await
        .unwrap();
        id
    }

    async fn answer_at(
        id: Uuid,
        question_id: Uuid,
        person_id: Uuid,
        notation_id: Uuid,
        inserted_at: &str,
        value: &str,
    ) {
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        let inserted_at = DateTime::parse_from_rfc3339(inserted_at)
            .unwrap()
            .with_timezone(&Utc);
        sqlx::query(
            "INSERT INTO answer \
             (id, question_id, person_id, notation_id, state_name, value, source, inserted_at, updated_at) \
             VALUES ($1, $2, $3, $4, 'person__client', $5, 'lawyer', $6, $6)",
        )
        .bind(id)
        .bind(question_id)
        .bind(person_id)
        .bind(notation_id)
        .bind(primitive(value))
        .bind(inserted_at)
        .execute(pg.pool())
        .await
        .unwrap();
    }

    async fn set_inserted_at(answer_id: Uuid, seconds_after_epoch: i64) {
        let pg = crate::postgres::PostgresDb::application().await.unwrap();
        sqlx::query(
            "UPDATE answer SET inserted_at = to_timestamp($2::double precision), updated_at = to_timestamp($2::double precision) WHERE id = $1",
        )
        .bind(answer_id)
        .bind(seconds_after_epoch)
        .execute(pg.pool())
        .await
        .unwrap();
    }

    #[test]
    fn the_primitive_envelope_wraps_and_unwraps() {
        let wrapped = primitive("Libra Jones");
        assert_eq!(wrapped, json!({ "value": "Libra Jones" }));
        assert_eq!(primitive_str(&wrapped), Some("Libra Jones"));
        assert_eq!(display_value(&wrapped), "Libra Jones");
    }

    #[test]
    fn display_value_falls_back_for_record_and_aggregate_shapes() {
        // A non-string inner value renders as its compact JSON.
        assert_eq!(display_value(&json!({ "value": 42 })), "42");
        // A record shape unwraps to its display string.
        let record_shape = json!({ "value": "Acme LLC", "name": "Acme LLC" });
        assert_eq!(display_value(&record_shape), "Acme LLC");
        // An aggregate has no `value` key at all, so the whole array renders.
        let aggregate = json!([{ "value": "A" }, { "value": "B" }]);
        assert_eq!(
            display_value(&aggregate),
            r#"[{"value":"A"},{"value":"B"}]"#
        );
        assert_eq!(primitive_str(&aggregate), None);
    }

    /// `answer.value` carries three distinct JSON shapes. This proves all
    /// three survive a PostgreSQL write and read — not just the primitive
    /// case.
    #[tokio::test]
    async fn value_round_trips_all_three_shapes() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let shapes: [(&str, Json); 3] = [
                ("primitive", primitive("Libra Jones")),
                (
                    "record",
                    json!({ "value": "Acme LLC", "name": "Acme LLC", "id": Uuid::now_v7() }),
                ),
                (
                    "aggregate",
                    json!([
                        { "value": "Libra Jones", "name": "Libra Jones" },
                        { "value": "Virgo Stone", "name": "Virgo Stone" },
                    ]),
                ),
            ];

            for (shape, value) in shapes {
                let person_id = a_person(&db).await;
                let written = record(&db, &NewAnswer::new(question_id, person_id, value.clone()))
                    .await
                    .unwrap_or_else(|e| panic!("the {shape} shape was refused: {e}"));
                assert_eq!(written.value, value, "the {shape} shape drifted on write");

                let read_back = latest_for_person(&db, person_id)
                    .await
                    .unwrap()
                    .expect("the answer just written");
                assert_eq!(
                    read_back.value, value,
                    "the {shape} shape drifted on read-back"
                );
            }
        })
        .await;
    }

    /// Deep nesting exercises JSONB's ability to retain arbitrary nested keys.
    #[tokio::test]
    async fn value_carries_arbitrary_nesting() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let deep = json!({
                "value": "Acme",
                "nested": { "deeper": { "deepest": [1, 2, { "leaf": true }] } },
            });

            let written = record(&db, &NewAnswer::new(question_id, person_id, deep.clone()))
                .await
                .unwrap();
            assert_eq!(written.value, deep);
        })
        .await;
    }

    #[tokio::test]
    async fn a_recorded_answer_reads_back_whole() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let notation_id = a_notation(&db, person_id).await;
            let typist = a_person(&db).await;

            let written = record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Jones"))
                    .in_notation(notation_id, "person__client")
                    .authored_by(SOURCE_CLIENT, Some(typist)),
            )
            .await
            .unwrap();

            assert_eq!(written.question_id, question_id);
            assert_eq!(written.person_id, person_id);
            assert_eq!(written.notation_id, Some(notation_id));
            assert_eq!(written.state_name.as_deref(), Some("person__client"));
            assert_eq!(written.source, SOURCE_CLIENT);
            assert_eq!(written.authored_by_person_id, Some(typist));
            assert_eq!(written.id.get_version_num(), 4);
            assert_eq!(list_all(&db).await.unwrap(), vec![written]);
        })
        .await;
    }

    /// The seed's person-scoped fixtures have no Notation behind them.
    #[tokio::test]
    async fn an_answer_may_carry_no_notation_and_no_typist() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;

            let written = record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Jones")),
            )
            .await
            .unwrap();
            assert_eq!(written.notation_id, None);
            assert_eq!(written.state_name, None);
            assert_eq!(written.authored_by_person_id, None);
            assert_eq!(
                written.source, SOURCE_LAWYER,
                "an answer defaults to lawyer-supplied"
            );
        })
        .await;
    }

    /// Append-only in practice: a correction is a new row, and the walker
    /// reads the newest one.
    #[tokio::test]
    async fn a_correction_appends_and_the_latest_wins() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let notation_id = a_notation(&db, person_id).await;

            let mut ids = Vec::new();
            for (index, value) in ["Libra Jones", "Libra Prime", "Libra Stone"]
                .into_iter()
                .enumerate()
            {
                let id = record(
                    &db,
                    &NewAnswer::new(question_id, person_id, primitive(value))
                        .in_notation(notation_id, "person__client"),
                )
                .await
                .unwrap()
                .id;
                set_inserted_at(id, 1_700_000_000 + i64::try_from(index).unwrap()).await;
                ids.push(id);
            }
            assert!(ids.iter().all(|id| id.get_version_num() == 4));
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), 3);

            let latest =
                latest_for_state(&db, question_id, "person__client", person_id, notation_id)
                    .await
                    .unwrap()
                    .expect("three answers were appended");
            assert_eq!(display_value(&latest.value), "Libra Stone");
            assert_eq!(
                for_notation(&db, notation_id).await.unwrap().len(),
                3,
                "every correction is kept — nothing is overwritten"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn chronology_orders_answers_independently_of_uuid_version_and_value_precision() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let notation_id = a_notation(&db, person_id).await;
            let older_v4 = Uuid::parse_str("f0000000-0000-4000-8000-000000000001").unwrap();
            let newer_v7 = Uuid::parse_str("00000000-0001-7000-8000-000000000001").unwrap();
            let tie_earlier_v7 = Uuid::parse_str("00000000-0002-7000-8000-000000000001").unwrap();
            let tie_later_v4 = Uuid::parse_str("f0000000-0000-4000-8000-000000000002").unwrap();

            answer_at(
                newer_v7,
                question_id,
                person_id,
                notation_id,
                "2026-01-02T00:00:00.000002Z",
                "newest",
            )
            .await;
            answer_at(
                older_v4,
                question_id,
                person_id,
                notation_id,
                "2026-01-01T00:00:00.000001Z",
                "oldest",
            )
            .await;
            answer_at(
                tie_later_v4,
                question_id,
                person_id,
                notation_id,
                "2026-01-03T00:00:00.123456900Z",
                "same microsecond, later nanosecond",
            )
            .await;
            answer_at(
                tie_earlier_v7,
                question_id,
                person_id,
                notation_id,
                "2026-01-03T00:00:00.123456100Z",
                "same microsecond, earlier nanosecond",
            )
            .await;

            // The chronology key is the persisted microsecond timestamp, then
            // UUID as a deterministic tie-breaker. Submicrosecond source values
            // that mirror to the same PostgreSQL timestamp therefore stay tied.
            let chronological = [older_v4, newer_v7, tie_earlier_v7, tie_later_v4];
            assert_eq!(
                for_notation(&db, notation_id)
                    .await
                    .unwrap()
                    .iter()
                    .map(|answer| answer.id)
                    .collect::<Vec<_>>(),
                chronological
            );
            assert_eq!(
                for_person_in_notation(&db, person_id, notation_id)
                    .await
                    .unwrap()
                    .iter()
                    .map(|answer| answer.id)
                    .collect::<Vec<_>>(),
                chronological
            );
            assert_eq!(
                for_question_and_person(&db, question_id, person_id, Some("person__client"))
                    .await
                    .unwrap()
                    .iter()
                    .map(|answer| answer.id)
                    .collect::<Vec<_>>(),
                chronological
            );
            assert_eq!(
                list_all(&db)
                    .await
                    .unwrap()
                    .iter()
                    .map(|answer| answer.id)
                    .collect::<Vec<_>>(),
                chronological
            );
            assert_eq!(
                latest_for_state(&db, question_id, "person__client", person_id, notation_id)
                    .await
                    .unwrap()
                    .unwrap()
                    .id,
                tie_later_v4
            );
            assert_eq!(
                latest_for_person(&db, person_id).await.unwrap().unwrap().id,
                tie_later_v4
            );
        })
        .await;
    }

    /// The state is what keeps two records of one type distinct; without
    /// it, `entity__company` and `entity__subsidiary` would collapse.
    #[tokio::test]
    async fn two_states_of_one_question_stay_distinct() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "entity").await;
            let person_id = a_person(&db).await;
            let notation_id = a_notation(&db, person_id).await;

            for (state, value) in [("entity__company", "Acme"), ("entity__subsidiary", "Beta")] {
                record(
                    &db,
                    &NewAnswer::new(question_id, person_id, primitive(value))
                        .in_notation(notation_id, state),
                )
                .await
                .unwrap();
            }

            for (state, expected) in [("entity__company", "Acme"), ("entity__subsidiary", "Beta")] {
                let found = latest_for_state(&db, question_id, state, person_id, notation_id)
                    .await
                    .unwrap()
                    .expect("each state holds its own answer");
                assert_eq!(display_value(&found.value), expected);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn matter_fields_show_current_answers_only_from_this_project() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let person = a_person(&db).await;
            let question = a_question(&db, "matter_fields_question").await;
            let notation = a_notation(&db, person).await;
            let other = a_notation(&db, person).await;
            for (id, value) in [
                (notation, "Earlier"),
                (other, "Elsewhere"),
                (notation, "Current"),
            ] {
                record(
                    &db,
                    &NewAnswer::new(question, person, primitive(value)).in_notation(id, "name"),
                )
                .await
                .unwrap();
            }
            let project = crate::notations::find_by_id(&db, notation)
                .await
                .unwrap()
                .unwrap()
                .project_id;
            let lawyer = a_person(&db).await;
            let newest = record(
                &db,
                &NewAnswer::new(question, lawyer, primitive("Corrected by the lawyer"))
                    .in_notation(notation, "name")
                    .authored_by(SOURCE_LAWYER, Some(lawyer)),
            )
            .await
            .unwrap();
            let current = super::current_for_project(&db, project).await.unwrap();
            assert_eq!(current.len(), 1);
            assert_eq!(current[0].value, "Corrected by the lawyer");
            assert_eq!(current[0].source, SOURCE_LAWYER);
            assert_eq!(current[0].notation_id, notation);
            assert_eq!(current[0].recorded_at, newest.inserted_at);
            assert_eq!(
                current[0].author,
                crate::persons::find_by_id(&db, lawyer)
                    .await
                    .unwrap()
                    .map(|row| row.name),
            );
            assert_eq!(
                super::current_for_notation(&db, project, notation)
                    .await
                    .unwrap(),
                current,
            );
            assert!(super::current_for_notation(&db, project, other)
                .await
                .unwrap()
                .is_empty());
        })
        .await;
    }

    #[test]
    fn an_answer_names_its_question_as_the_respondent_saw_it() {
        let row = |step: Option<&str>| {
            super::matter_answer_from_current_row((
                Uuid::nil(),
                "Onboarding letter".into(),
                "Synthetic".into(),
                "Which jurisdiction is {{for_label}}?".into(),
                step.map(str::to_owned),
                primitive("Nevada"),
                SOURCE_CLIENT.into(),
                None,
                Utc::now(),
                None,
            ))
            .question
        };
        assert_eq!(
            row(Some("jurisdiction__governing_law")),
            "Which jurisdiction is governing law?"
        );
        assert_eq!(row(None), "Which jurisdiction is {{for_label}}?");
    }

    #[tokio::test]
    async fn a_respondent_reads_only_their_own_confirmed_answers() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let name = a_question(&db, "client_name").await;
            let phone = a_question(&db, "client_phone").await;
            let spouse = a_question(&db, "spouse_name").await;
            let client = a_person(&db).await;
            let other = a_person(&db).await;
            let lawyer = a_person(&db).await;
            let notation = a_notation(&db, client).await;
            let project = crate::notations::find_by_id(&db, notation)
                .await
                .unwrap()
                .unwrap()
                .project_id;
            let answers = [
                NewAnswer::new(name, client, primitive("Libra"))
                    .in_notation(notation, "name")
                    .authored_by(SOURCE_CLIENT, Some(client)),
                NewAnswer::new(phone, client, primitive("555-0100"))
                    .in_notation(notation, "phone")
                    .authored_by(SOURCE_LAWYER, Some(lawyer)),
                // The current answer for `phone` is machine-proposed: hidden
                // until a person confirms it, not replaced by the older one.
                NewAnswer::new(phone, client, primitive("heard on the call"))
                    .in_notation(notation, "phone")
                    .authored_by(SOURCE_EXTRACTED, None),
                NewAnswer::new(spouse, other, primitive("Another respondent"))
                    .in_notation(notation, "spouse")
                    .authored_by(SOURCE_CLIENT, Some(other)),
            ];
            for answer in &answers {
                record(&db, answer).await.unwrap();
            }

            let own = super::current_for_respondent(&db, project, client)
                .await
                .unwrap();
            assert_eq!(own.len(), 1, "{own:?}");
            assert_eq!(own[0].value, "Libra");
            assert_eq!(own[0].source, SOURCE_CLIENT);
            assert_eq!(
                super::current_for_project(&db, project)
                    .await
                    .unwrap()
                    .len(),
                3,
                "the firm still reads every current answer"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn matter_fields_show_frozen_entity_role_without_a_questionnaire_answer() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let person = a_person(&db).await;
            let notation_id = a_notation(&db, person).await;
            let notation = crate::notations::update_questionnaire_snapshot(
                &db,
                notation_id,
                json!({ "entity_role_signers": [{
                    "role": "manager",
                    "entity_state": "entity__company",
                    "entity_id": Uuid::new_v4(),
                    "entity_name": "Example Holdings LLC",
                    "person_id": person,
                    "name": "Example Manager",
                    "email": "manager@example.test"
                }] }),
            )
            .await
            .unwrap();

            let rows = super::current_for_project(&db, notation.project_id)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].notation_id, notation_id);
            assert_eq!(rows[0].question, "Signer: manager of Example Holdings LLC");
            assert_eq!(rows[0].value, "Example Manager");
            assert_eq!(rows[0].source, "Person–Entity Role");
            assert_eq!(rows[0].step, None);
            assert_eq!(
                super::current_for_notation(&db, notation.project_id, notation_id)
                    .await
                    .unwrap(),
                rows,
            );
            assert!(for_notation(&db, notation_id).await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_notation_transcript_reads_oldest_first() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let notation_id = a_notation(&db, person_id).await;
            let other_notation = a_notation(&db, person_id).await;

            for (index, value) in ["first", "second", "third"].into_iter().enumerate() {
                let answer = record(
                    &db,
                    &NewAnswer::new(question_id, person_id, primitive(value))
                        .in_notation(notation_id, "person__client"),
                )
                .await
                .unwrap();
                set_inserted_at(answer.id, 1_700_000_000 + i64::try_from(index).unwrap()).await;
            }
            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("elsewhere"))
                    .in_notation(other_notation, "person__client"),
            )
            .await
            .unwrap();

            let rendered: Vec<String> = for_notation(&db, notation_id)
                .await
                .unwrap()
                .iter()
                .map(|a| display_value(&a.value))
                .collect();
            assert_eq!(rendered, ["first", "second", "third"]);
        })
        .await;
    }

    /// A two-sided intake interleaves both authorships on one notation, and
    /// the read has to be able to separate them again.
    #[tokio::test]
    async fn a_two_sided_intake_separates_its_respondents() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let client = a_person(&db).await;
            let lawyer = a_person(&db).await;
            let notation_id = a_notation(&db, client).await;

            record(
                &db,
                &NewAnswer::new(question_id, client, primitive("from the client"))
                    .in_notation(notation_id, "person__client")
                    .authored_by(SOURCE_CLIENT, Some(client)),
            )
            .await
            .unwrap();
            record(
                &db,
                &NewAnswer::new(question_id, lawyer, primitive("from lawyer"))
                    .in_notation(notation_id, "person__lawyer")
                    .authored_by(SOURCE_LAWYER, Some(lawyer)),
            )
            .await
            .unwrap();

            assert_eq!(for_notation(&db, notation_id).await.unwrap().len(), 2);
            let just_client = for_person_in_notation(&db, client, notation_id)
                .await
                .unwrap();
            assert_eq!(just_client.len(), 1);
            assert_eq!(display_value(&just_client[0].value), "from the client");
            assert_eq!(just_client[0].source, SOURCE_CLIENT);
        })
        .await;
    }

    #[tokio::test]
    async fn an_extracted_answer_is_visibly_machine_proposed() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;

            let written = record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("heard on the call"))
                    .authored_by(SOURCE_EXTRACTED, None),
            )
            .await
            .unwrap();
            assert_eq!(written.source, SOURCE_EXTRACTED);
            assert_eq!(
                written.authored_by_person_id, None,
                "no human typed a machine-extracted answer"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_source_outside_the_closed_set_is_refused_by_the_schema() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let refused = record(
                &db,
                &NewAnswer::new(question_id, a_person(&db).await, primitive("x"))
                    .authored_by("robot", None),
            )
            .await;
            assert!(refused.is_err(), "the engine accepted source `robot`");
        })
        .await;
    }

    #[tokio::test]
    async fn the_re_ask_history_of_one_step_reads_in_order() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let notation_id = a_notation(&db, person_id).await;

            for (index, value) in ["first", "corrected"].into_iter().enumerate() {
                let answer = record(
                    &db,
                    &NewAnswer::new(question_id, person_id, primitive(value))
                        .in_notation(notation_id, "person__client"),
                )
                .await
                .unwrap();
                set_inserted_at(answer.id, 1_700_000_000 + i64::try_from(index).unwrap()).await;
            }
            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("other state"))
                    .in_notation(notation_id, "person__other"),
            )
            .await
            .unwrap();

            let scoped =
                for_question_and_person(&db, question_id, person_id, Some("person__client"))
                    .await
                    .unwrap();
            let rendered: Vec<String> = scoped.iter().map(|a| display_value(&a.value)).collect();
            assert_eq!(rendered, ["first", "corrected"]);

            let unscoped = for_question_and_person(&db, question_id, person_id, None)
                .await
                .unwrap();
            assert_eq!(unscoped.len(), 3, "no state filter reads every state");
        })
        .await;
    }

    /// The seed runs on every boot, so both idempotence checks have to say
    /// "already there" on the second pass.
    #[tokio::test]
    async fn the_seed_idempotence_checks_see_an_existing_answer() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let notation_id = a_notation(&db, person_id).await;
            let value = primitive("Libra Jones");

            assert!(!exists_for_state(&db, notation_id, "person__client")
                .await
                .unwrap());
            assert!(!exists_with_value(&db, question_id, person_id, &value)
                .await
                .unwrap());

            record(
                &db,
                &NewAnswer::new(question_id, person_id, value.clone())
                    .in_notation(notation_id, "person__client"),
            )
            .await
            .unwrap();

            assert!(exists_for_state(&db, notation_id, "person__client")
                .await
                .unwrap());
            assert!(exists_with_value(&db, question_id, person_id, &value)
                .await
                .unwrap());
            assert!(
                !exists_with_value(&db, question_id, person_id, &primitive("something else"))
                    .await
                    .unwrap(),
                "the value check compares the whole envelope, not just the question"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_project_answer_is_the_latest_same_state_on_the_same_project() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let first = a_notation(&db, person_id).await;
            let project_id = crate::notations::find_by_id(&db, first)
                .await
                .unwrap()
                .unwrap()
                .project_id;
            let second = a_notation_on(&db, person_id, project_id, "Later petition").await;

            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Jones"))
                    .in_notation(first, "person__client"),
            )
            .await
            .unwrap();

            let prior = latest_for_project_state(&db, person_id, "person__client", second)
                .await
                .unwrap()
                .expect("the first Notation's answer is a Project Answer");
            assert_eq!(display_value(&prior.answer.value), "Libra Jones");
            assert_eq!(
                prior.source_notation.as_deref(),
                Some("Synthetic answer template")
            );
            assert_eq!(prior.answer.notation_id, Some(first));

            let walk = prior_for_walk(&db, question_id, "person__client", person_id, second)
                .await
                .unwrap()
                .expect("the second walk shows the first value to confirm");
            assert_eq!(display_value(&walk.answer.value), "Libra Jones");
            assert_eq!(
                walk.source_notation.as_deref(),
                Some("Synthetic answer template")
            );

            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Stone"))
                    .in_notation(second, "person__client"),
            )
            .await
            .unwrap();
            let corrected = prior_for_walk(&db, question_id, "person__client", person_id, second)
                .await
                .unwrap()
                .expect("a correction lives on the current Notation");
            assert_eq!(display_value(&corrected.answer.value), "Libra Stone");
            assert_eq!(corrected.source_notation, None);
            assert_eq!(corrected.answer.notation_id, Some(second));
            assert_eq!(for_notation(&db, second).await.unwrap().len(), 1);
        })
        .await;
    }

    #[tokio::test]
    async fn a_project_answer_does_not_leave_its_project_or_respondent() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let other_person = a_person(&db).await;
            let first = a_notation(&db, person_id).await;
            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Jones"))
                    .in_notation(first, "person__client"),
            )
            .await
            .unwrap();

            let other_project = a_notation(&db, person_id).await;
            assert!(
                latest_for_project_state(&db, person_id, "person__client", other_project)
                    .await
                    .unwrap()
                    .is_none(),
                "a different Project never sees the answer"
            );

            let project_id = crate::notations::find_by_id(&db, first)
                .await
                .unwrap()
                .unwrap()
                .project_id;
            let same_project_other_respondent =
                a_notation_on(&db, other_person, project_id, "Other respondent").await;
            assert!(
                latest_for_project_state(
                    &db,
                    other_person,
                    "person__client",
                    same_project_other_respondent
                )
                .await
                .unwrap()
                .is_none(),
                "a different respondent never sees the answer"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_expired_project_answer_is_asked_again() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let first = a_notation(&db, person_id).await;
            let project_id = crate::notations::find_by_id(&db, first)
                .await
                .unwrap()
                .unwrap()
                .project_id;
            let second = a_notation_on(&db, person_id, project_id, "Later petition").await;

            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("expired wage"))
                    .in_notation(first, "custom_usd__offered_wage")
                    .expires_at(Utc::now() - Duration::hours(1)),
            )
            .await
            .unwrap();
            assert!(
                latest_for_project_state(&db, person_id, "custom_usd__offered_wage", second)
                    .await
                    .unwrap()
                    .is_none(),
                "an expired answer is asked again"
            );

            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("current wage"))
                    .in_notation(first, "custom_usd__offered_wage")
                    .expires_at(Utc::now() + Duration::hours(1)),
            )
            .await
            .unwrap();
            let fresh =
                latest_for_project_state(&db, person_id, "custom_usd__offered_wage", second)
                    .await
                    .unwrap()
                    .expect("a still-valid answer is reused");
            assert_eq!(display_value(&fresh.answer.value), "current wage");
        })
        .await;
    }

    #[tokio::test]
    async fn review_marks_a_reused_answer_with_its_source_notation() {
        crate::test_support::with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let question_id = a_question(&db, "client_name").await;
            let person_id = a_person(&db).await;
            let first = a_notation(&db, person_id).await;
            let project_id = crate::notations::find_by_id(&db, first)
                .await
                .unwrap()
                .unwrap()
                .project_id;
            let second = a_notation_on(&db, person_id, project_id, "Later petition").await;

            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Jones"))
                    .in_notation(first, "person__client"),
            )
            .await
            .unwrap();
            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Jones"))
                    .in_notation(second, "person__client"),
            )
            .await
            .unwrap();

            let rows = super::current_for_notation(&db, project_id, second)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].value, "Libra Jones");
            assert_eq!(
                rows[0].reused_from.as_deref(),
                Some("Synthetic answer template")
            );

            let project_rows = super::current_for_project(&db, project_id).await.unwrap();
            let first_row = project_rows
                .iter()
                .find(|row| row.notation_id == first)
                .expect("the collecting Notation still lists its own answer");
            assert_eq!(first_row.reused_from, None);
            let second_row = project_rows
                .iter()
                .find(|row| row.notation_id == second)
                .expect("the confirming Notation lists the reused answer");
            assert_eq!(
                second_row.reused_from.as_deref(),
                Some("Synthetic answer template")
            );

            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Stone"))
                    .in_notation(second, "person__client"),
            )
            .await
            .unwrap();
            let third = a_notation_on(&db, person_id, project_id, "Third petition").await;
            record(
                &db,
                &NewAnswer::new(question_id, person_id, primitive("Libra Jones"))
                    .in_notation(third, "person__client"),
            )
            .await
            .unwrap();

            let rows = super::current_for_notation(&db, project_id, third)
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].reused_from, None,
                "an older matching answer was no longer the Project Answer"
            );
        })
        .await;
    }

    /// Append-only is carried by this module's *shape*, not by the engine —
    /// SurrealDB has no trigger to raise on an UPDATE. So the guarantee is
    /// that no update and no delete is reachable through the seam, and this
    /// is what fails if one is added.
    #[test]
    fn no_update_or_delete_is_exported() {
        // Only the half above `mod tests` is the seam. Scanning the whole
        // file would match the needles in this test's own literals.
        let source = include_str!("answers.rs");
        let seam = source
            .split_once("#[cfg(test)]")
            .map_or(source, |(above, _)| above);

        for verb in ["update", "delete", "remove", "set_"] {
            let forbidden = format!("pub async fn {verb}");
            assert!(
                !seam.contains(&forbidden),
                "`{forbidden}` would break the append-only guarantee this table \
                 carries at the command seam; see the module header"
            );
        }
    }
}
