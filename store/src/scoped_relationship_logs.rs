//! Manually recorded observations for the three relationship graph views.
//!
//! Lawyers write observations on a Project only. The lawyer and Firm graphs
//! read `derived_relationship_log`, which [`derive`] keeps equal to the
//! Project rows' anchors; the DBOS `RelationshipGraph` schedule runs it.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Project,
    Attorney,
    Firm,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Attorney => "attorney",
            Self::Firm => "firm",
        }
    }
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Subject {
    Person,
    Entity,
}

impl Subject {
    fn as_str(self) -> &'static str {
        match self {
            Self::Person => "person",
            Self::Entity => "entity",
        }
    }
}

pub struct Append<'a> {
    pub request_id: Uuid,
    pub firm_id: Uuid,
    pub project_id: Uuid,
    pub actor_id: Uuid,
    pub subject: Subject,
    pub subject_id: Uuid,
    pub action: &'a str,
    pub detail: &'a str,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AppendResult {
    Recorded,
    ScopeOrSubjectUnavailable,
    RequestIdInUse,
}

/// Append a Project observation. A retry with the same request id and payload
/// returns the original receipt. The Project's current owner is checked at write.
pub async fn append(pg: &PostgresDb, input: &Append<'_>) -> Result<AppendResult, sqlx::Error> {
    let mut tx = pg.0.begin().await?;
    sqlx::query(
        "SELECT set_config('navigator.observation_firm', $1, true),
                set_config('navigator.observation_actor', $2, true)",
    )
    .bind(input.firm_id.to_string())
    .bind(input.actor_id.to_string())
    .execute(&mut *tx)
    .await?;
    // Authorize retries as well as new observations. A stored receipt no longer
    // belongs to this caller after membership or Project ownership changes.
    let permitted: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM project WHERE id = $1 AND firm_id = $2 FOR SHARE)
            AND EXISTS (SELECT 1 FROM person_firm_role
                WHERE firm_id = $2 AND person_id = $3 AND membership IN ('lawyer', 'admin') FOR SHARE)
            AND (($4 = 'person' AND EXISTS (SELECT 1 FROM firm_visible_person WHERE person_id = $5 AND firm_id = $2))
              OR ($4 = 'entity' AND EXISTS (SELECT 1 FROM firm_visible_entity WHERE entity_id = $5 AND firm_id = $2)))",
    )
    .bind(input.project_id)
    .bind(input.firm_id)
    .bind(input.actor_id)
    .bind(input.subject.as_str())
    .bind(input.subject_id)
    .fetch_one(&mut *tx)
    .await?;
    if !permitted {
        return Ok(AppendResult::ScopeOrSubjectUnavailable);
    }
    let inserted = sqlx::query(
        "INSERT INTO relationship_log \
            (id, graph_scope, firm_id, project_id, actor_person_id, subject_type, subject_id, action, detail) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(input.request_id)
    .bind(Scope::Project.as_str())
    .bind(input.firm_id)
    .bind(input.project_id)
    .bind(input.actor_id)
    .bind(input.subject.as_str())
    .bind(input.subject_id)
    .bind(input.action)
    .bind(input.detail)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    let result = if inserted == 1 {
        AppendResult::Recorded
    } else {
        let matches = sqlx::query_scalar::<_, bool>(
            "SELECT graph_scope = $2 AND firm_id = $3 AND project_id IS NOT DISTINCT FROM $4 \
                 AND actor_person_id = $5 AND subject_type = $6 AND subject_id = $7 \
                 AND action = $8 AND detail = $9 \
             FROM relationship_log WHERE id = $1 AND firm_id = $3 AND actor_person_id = $5 AND graph_scope IS NOT NULL",
        )
        .bind(input.request_id)
        .bind(Scope::Project.as_str())
        .bind(input.firm_id)
        .bind(input.project_id)
        .bind(input.actor_id)
        .bind(input.subject.as_str())
        .bind(input.subject_id)
        .bind(input.action)
        .bind(input.detail)
        .fetch_optional(&mut *tx)
        .await?;
        match matches {
            Some(true) => AppendResult::Recorded,
            Some(false) => AppendResult::RequestIdInUse,
            None => AppendResult::ScopeOrSubjectUnavailable,
        }
    };
    tx.commit().await?;
    Ok(result)
}

/// An observation attached to a graph seed. The free-form detail remains in
/// the audit entry. Only the scope and contact label are needed by the graph.
#[derive(Debug, Serialize)]
pub struct Observation {
    pub id: Uuid,
    pub source: Uuid,
    pub source_name: String,
    pub source_kind: String,
    pub subject_id: Uuid,
    pub subject_name: String,
    pub subject_kind: String,
    pub action: String,
    /// The Project the observation was recorded on, its provenance.
    pub project_id: Option<Uuid>,
}

/// Return recent observations for an authorized graph seed. A Project
/// observation reaches a lawyer or Firm graph through its derived rows. An
/// attorney or Firm observation recorded before writes became Project-only
/// stays in its own graph. A Project that moves Firms hides its rows.
pub async fn for_graph(
    pg: &PostgresDb,
    scope: Scope,
    seed: Uuid,
    viewer: Uuid,
) -> Result<Vec<Observation>, sqlx::Error> {
    let rows = sqlx::query_as(
        "SELECT log.id, $2 AS source, seed.name AS source_name, seed.kind AS source_kind, \
                log.subject_id, COALESCE(person.name, entity.name) AS subject_name, \
                CASE log.subject_type WHEN 'person' THEN 'Person' ELSE 'Entity' END AS subject_kind, \
                log.action, log.project_id \
         FROM relationship_log AS log \
         JOIN (SELECT id, name, 'Project' AS kind FROM project WHERE $1 = 'project' AND id = $2 \
               UNION ALL SELECT id, name, 'Person' FROM person WHERE $1 = 'attorney' AND id = $2 \
               UNION ALL SELECT id, name, 'Firm' FROM firm WHERE $1 = 'firm' AND id = $2) AS seed \
           ON seed.id = $2 \
         LEFT JOIN person ON log.subject_type = 'person' AND person.id = log.subject_id \
         LEFT JOIN entity ON log.subject_type = 'entity' AND entity.id = log.subject_id \
         LEFT JOIN project ON project.id = log.project_id \
         WHERE ((person.id IS NOT NULL AND EXISTS (SELECT 1 FROM firm_visible_person
                       WHERE firm_id = log.firm_id AND person_id = person.id))
                OR (entity.id IS NOT NULL AND EXISTS (SELECT 1 FROM firm_visible_entity
                       WHERE firm_id = log.firm_id AND entity_id = entity.id))) \
           AND (log.project_id IS NULL OR project.firm_id = log.firm_id) \
           AND EXISTS (SELECT 1 FROM person_firm_role
                       WHERE person_id = $3 AND firm_id = log.firm_id AND membership IN ('lawyer', 'admin')) \
           AND (($1 = 'project' AND log.graph_scope = 'project' AND log.project_id = $2) \
             OR ($1 = 'attorney' AND $2 = $3 AND log.graph_scope = 'attorney' AND log.actor_person_id = $2) \
             OR ($1 = 'firm' AND log.graph_scope = 'firm' AND log.firm_id = $2) \
             OR ($1 <> 'project' AND ($1 = 'firm' OR $2 = $3) AND log.graph_scope = 'project' \
                 AND EXISTS (SELECT 1 FROM derived_relationship_log AS derived \
                             WHERE derived.source_log_id = log.id AND derived.graph_scope = $1 \
                               AND derived.project_id = log.project_id AND derived.anchor_id = $2)
                 AND (($1 = 'firm' AND $2 = log.firm_id)
                   OR ($1 = 'attorney' AND (log.actor_person_id = $3 OR EXISTS (
                       SELECT 1 FROM person_project_role AS role
                        WHERE role.project_id = log.project_id AND role.person_id = $3
                          AND (role.is_lawyer_dri OR role.participation NOT IN ('client', 'counterparty')))))))) \
         ORDER BY log.inserted_at DESC, log.id DESC LIMIT 100",
    )
    .bind(scope.as_str())
    .bind(seed)
    .bind(viewer)
    .fetch_all(&pg.0)
    .await?;
    Ok(rows
        .into_iter()
        .map(
            |(
                id,
                source,
                source_name,
                source_kind,
                subject_id,
                subject_name,
                subject_kind,
                action,
                project_id,
            )| Observation {
                id,
                source,
                source_name,
                source_kind,
                subject_id,
                subject_name,
                subject_kind,
                action,
                project_id,
            },
        )
        .collect())
}

/// The graphs every Project row belongs in: its Firm's, and the graph of each
/// lawyer or admin of that Firm who wrote it, is the Project's Lawyer DRI, or
/// participates firm-side. `$1` narrows to one Project; NULL takes every one.
macro_rules! anchors {
    () => {
        "WITH anchor AS ( \
    SELECT log.id AS source_log_id, log.project_id, 'firm'::text AS graph_scope, log.firm_id AS anchor_id \
    FROM relationship_log AS log \
    JOIN project ON project.id = log.project_id AND project.firm_id = log.firm_id \
    WHERE log.graph_scope = 'project' AND ($1::uuid IS NULL OR log.project_id = $1) \
    UNION \
    SELECT log.id, log.project_id, 'attorney', member.person_id \
    FROM relationship_log AS log \
    JOIN project ON project.id = log.project_id AND project.firm_id = log.firm_id \
    JOIN person_firm_role AS member \
      ON member.firm_id = log.firm_id AND member.membership IN ('lawyer', 'admin') \
    WHERE log.graph_scope = 'project' AND ($1::uuid IS NULL OR log.project_id = $1) \
      AND (member.person_id = log.actor_person_id \
           OR EXISTS (SELECT 1 FROM person_project_role AS role \
                      WHERE role.project_id = log.project_id AND role.person_id = member.person_id \
                        AND (role.is_lawyer_dri OR role.participation NOT IN ('client', 'counterparty'))))) "
    };
}

/// Projects whose derived rows differ from their anchors, in id order.
pub async fn drifted_projects(pg: &PostgresDb) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(concat!(
        anchors!(),
        "SELECT DISTINCT project_id FROM ( \
            (SELECT source_log_id, project_id, graph_scope, anchor_id FROM anchor \
             EXCEPT SELECT source_log_id, project_id, graph_scope, anchor_id FROM derived_relationship_log) \
            UNION ALL \
            (SELECT source_log_id, project_id, graph_scope, anchor_id FROM derived_relationship_log \
             EXCEPT SELECT source_log_id, project_id, graph_scope, anchor_id FROM anchor)) AS drift \
         ORDER BY project_id"
    ))
    .bind(None::<Uuid>)
    .fetch_all(&pg.0)
    .await
}

/// What one Project's derivation changed.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Derivation {
    pub added: i64,
    pub removed: i64,
}

/// Make one Project's derived rows equal its anchors in one statement: add
/// the missing rows and remove those whose source, Project, Firm, or anchor
/// no longer holds. A second run changes nothing.
pub async fn derive(pg: &PostgresDb, project_id: Uuid) -> Result<Derivation, sqlx::Error> {
    let (added, removed) = sqlx::query_as(concat!(
        anchors!(),
        ", removed AS ( \
            DELETE FROM derived_relationship_log AS derived \
            WHERE derived.project_id = $1 AND NOT EXISTS ( \
                SELECT 1 FROM anchor WHERE anchor.source_log_id = derived.source_log_id \
                  AND anchor.graph_scope = derived.graph_scope AND anchor.anchor_id = derived.anchor_id) \
            RETURNING 1), \
         added AS ( \
            INSERT INTO derived_relationship_log (source_log_id, project_id, graph_scope, anchor_id) \
            SELECT source_log_id, project_id, graph_scope, anchor_id FROM anchor \
            ON CONFLICT (graph_scope, anchor_id, source_log_id) DO NOTHING \
            RETURNING 1) \
         SELECT (SELECT count(*) FROM added), (SELECT count(*) FROM removed)"
    ))
    .bind(project_id)
    .fetch_one(&pg.0)
    .await?;
    Ok(Derivation { added, removed })
}
