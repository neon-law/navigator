//! The [Matter Workspace](../../docs/glossary/matter-workspace.md): a
//! Project's shared transcript with the assistant and the model usage it
//! passes through to the client.
//!
//! The transcript belongs to the Project, not to the Person who typed: every
//! participant on the matter reads the same conversation, which is how the
//! lawyer sees what the client asked and corrects what the model got wrong.
//! The caller decides who may read it (`store::access::matter_viewer`); this
//! module only scopes every read and write to one Project.
//!
//! Usage is one row per completion, carrying its token counts, the rates the
//! provider charged in USD micros per million tokens, and its cost rounded up
//! once to the whole micro.

use chrono::{DateTime, Utc};
use sqlx::{postgres::PgRow, Row};
use std::str::FromStr;
use uuid::Uuid;

pub use crate::assistant_turns::TurnKind;
use crate::postgres::PostgresDb;

/// How many turns a page and a completion read back, newest kept.
pub const HISTORY_LIMIT: i64 = 200;

/// The Brands whose matters offer a Matter Workspace. The workspace is a
/// term of the Brand's engagement letter, so it is on for every matter of an
/// offering Brand and off for every other.
pub const WORKSPACE_BRANDS: [&str; 1] = ["daybridge"];

/// The skills each offering Brand's workspace loads, by id in the
/// `sandbox-skills` workspace catalog. The model reads them as context; they
/// add no tools. A declared id the catalog does not hold stops every answer.
pub const WORKSPACE_SKILLS: [(&str, &[&str]); 1] = [("daybridge", &["divorce-client-questions"])];

/// Whether a Project of `brand` offers the workspace.
#[must_use]
pub fn offered_for_brand(brand: &str) -> bool {
    WORKSPACE_BRANDS.contains(&brand)
}

/// The workspace's address on matter `code`.
#[must_use]
pub fn path(code: &str) -> String {
    format!("/app/projects/{code}/workspace")
}

/// Errors reading or writing a Matter Workspace.
#[derive(Debug, thiserror::Error)]
pub enum MatterWorkspaceError {
    #[error("PostgreSQL: {0}")]
    Postgres(#[from] crate::postgres::PostgresError),
    #[error("PostgreSQL query: {0}")]
    Sql(#[from] sqlx::Error),
    #[error("token usage does not fit the ledger")]
    UsageOverflow,
}

/// One entry in a Project's workspace transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkspaceTurn {
    pub id: Uuid,
    pub project_id: Uuid,
    /// Who typed the prompt, or who the assistant answered.
    pub person_id: Uuid,
    pub kind: TurnKind,
    pub content: String,
    pub tool_name: Option<String>,
    pub inserted_at: DateTime<Utc>,
}

/// A turn to append.
#[derive(Clone, Debug)]
pub struct NewWorkspaceTurn {
    pub project_id: Uuid,
    pub person_id: Uuid,
    pub kind: TurnKind,
    pub content: String,
    pub tool_name: Option<String>,
}

/// The rates one completion was charged at, in USD micros per million tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageRates {
    pub input: u64,
    pub output: u64,
    pub cache_write_5m: u64,
    pub cache_write_1h: u64,
    pub cache_read: u64,
}

/// One completion's usage, at the rates the provider charged for it.
#[derive(Clone, Debug)]
pub struct NewWorkspaceUsage {
    pub project_id: Uuid,
    pub person_id: Uuid,
    /// The billing month, `YYYY-MM` (`sandbox_usage::billing_period`).
    pub period: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_write_5m_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub cache_read_tokens: u64,
    pub rates: UsageRates,
    /// The completion's cost in USD micros, rounded up once.
    pub cost_micros: u64,
}

/// A Project's model usage for one billing month.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsageStatement {
    pub completions: i64,
    pub input_tokens: i64,
    pub output_tokens: i64,
    /// The month's pass-through cost: each completion's cost in micros,
    /// summed, rounded up to the whole cent once.
    pub cents: i64,
}

fn turn(row: &PgRow) -> Result<Option<WorkspaceTurn>, sqlx::Error> {
    let kind: String = row.try_get("kind")?;
    let Ok(kind) = TurnKind::from_str(&kind) else {
        return Ok(None);
    };
    Ok(Some(WorkspaceTurn {
        id: row.try_get("id")?,
        project_id: row.try_get("project_id")?,
        person_id: row.try_get("person_id")?,
        kind,
        content: row.try_get("content")?,
        tool_name: row.try_get("tool_name")?,
        inserted_at: row.try_get("inserted_at")?,
    }))
}

const SELECT: &str = "id, project_id, person_id, kind, content, tool_name, inserted_at";

/// Append one turn to a Project's transcript.
///
/// # Errors
///
/// [`MatterWorkspaceError::Sql`] when the insert fails.
pub async fn append(
    pg: &PostgresDb,
    new: &NewWorkspaceTurn,
) -> Result<WorkspaceTurn, MatterWorkspaceError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO matter_workspace_turn (id, project_id, person_id, kind, content, tool_name) \
         VALUES ($1, $2, $3, $4, $5, $6) RETURNING {SELECT}"
    )))
    .bind(Uuid::now_v7())
    .bind(new.project_id)
    .bind(new.person_id)
    .bind(new.kind.to_string())
    .bind(&new.content)
    .bind(&new.tool_name)
    .fetch_one(&pg.0)
    .await?;
    Ok(turn(&row)?.expect("the table's check admits only known kinds"))
}

/// A Project's transcript, oldest first, capped at [`HISTORY_LIMIT`] of the
/// newest turns.
///
/// # Errors
///
/// [`MatterWorkspaceError::Sql`] when the read fails.
pub async fn history(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Vec<WorkspaceTurn>, MatterWorkspaceError> {
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        "SELECT {SELECT} FROM matter_workspace_turn WHERE project_id = $1 \
         ORDER BY id DESC LIMIT $2"
    )))
    .bind(project_id)
    .bind(HISTORY_LIMIT)
    .fetch_all(&pg.0)
    .await?;
    let mut turns = Vec::with_capacity(rows.len());
    for row in rows.iter().rev() {
        turns.extend(turn(row)?);
    }
    Ok(turns)
}

/// Record one completion's usage.
///
/// # Errors
///
/// [`MatterWorkspaceError::UsageOverflow`] when a count exceeds the column;
/// [`MatterWorkspaceError::Sql`] when the insert fails, including a period
/// that is not `YYYY-MM`.
pub async fn record_usage(
    pg: &PostgresDb,
    usage: &NewWorkspaceUsage,
) -> Result<(), MatterWorkspaceError> {
    let big = |value: u64| i64::try_from(value).map_err(|_| MatterWorkspaceError::UsageOverflow);
    sqlx::query(
        "INSERT INTO matter_workspace_usage (id, project_id, person_id, period, model, \
         input_tokens, output_tokens, cache_write_5m_tokens, cache_write_1h_tokens, \
         cache_read_tokens, input_rate_micros_per_mtok, output_rate_micros_per_mtok, \
         cache_write_5m_rate_micros_per_mtok, cache_write_1h_rate_micros_per_mtok, \
         cache_read_rate_micros_per_mtok, cost_micros) \
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
    )
    .bind(Uuid::now_v7())
    .bind(usage.project_id)
    .bind(usage.person_id)
    .bind(&usage.period)
    .bind(&usage.model)
    .bind(big(usage.input_tokens)?)
    .bind(big(usage.output_tokens)?)
    .bind(big(usage.cache_write_5m_tokens)?)
    .bind(big(usage.cache_write_1h_tokens)?)
    .bind(big(usage.cache_read_tokens)?)
    .bind(big(usage.rates.input)?)
    .bind(big(usage.rates.output)?)
    .bind(big(usage.rates.cache_write_5m)?)
    .bind(big(usage.rates.cache_write_1h)?)
    .bind(big(usage.rates.cache_read)?)
    .bind(big(usage.cost_micros)?)
    .execute(&pg.0)
    .await?;
    Ok(())
}

/// A Project's usage for `period`, priced once.
///
/// # Errors
///
/// [`MatterWorkspaceError::Sql`] when the read fails.
pub async fn statement(
    pg: &PostgresDb,
    project_id: Uuid,
    period: &str,
) -> Result<UsageStatement, MatterWorkspaceError> {
    // Ten thousand micros is one cent.
    let row = sqlx::query(
        "SELECT count(*) AS completions, \
                coalesce(sum(input_tokens), 0)::BIGINT AS input_tokens, \
                coalesce(sum(output_tokens), 0)::BIGINT AS output_tokens, \
                ceil(coalesce(sum(cost_micros), 0) / 10000.0)::BIGINT AS cents \
         FROM matter_workspace_usage WHERE project_id = $1 AND period = $2",
    )
    .bind(project_id)
    .bind(period)
    .fetch_one(&pg.0)
    .await?;
    Ok(UsageStatement {
        completions: row.try_get("completions")?,
        input_tokens: row.try_get("input_tokens")?,
        output_tokens: row.try_get("output_tokens")?,
        cents: row.try_get("cents")?,
    })
}

/// The cost of the Project's latest completion, in micros, if any.
///
/// # Errors
///
/// [`MatterWorkspaceError::Sql`] when the read fails.
pub async fn last_cost_micros(
    pg: &PostgresDb,
    project_id: Uuid,
) -> Result<Option<i64>, MatterWorkspaceError> {
    Ok(sqlx::query_scalar(
        "SELECT cost_micros FROM matter_workspace_usage WHERE project_id = $1 \
         ORDER BY inserted_at DESC, id DESC LIMIT 1",
    )
    .bind(project_id)
    .fetch_optional(&pg.0)
    .await?)
}

/// How long a Matter Workspace turn is kept after it is written.
pub const TRANSCRIPT_RETENTION: chrono::TimeDelta = chrono::TimeDelta::days(30);

/// Delete every turn written [`TRANSCRIPT_RETENTION`] or more before `now`,
/// except on a Project under a Legal Hold (any Document on it held). Usage
/// rows and Workspace Credit movements carry no prompt text and are kept.
/// Returns how many turns this call deleted; concurrent calls delete each
/// row once.
///
/// # Errors
///
/// [`MatterWorkspaceError::Sql`] when the delete fails.
pub async fn purge_expired_turns(
    pg: &PostgresDb,
    now: DateTime<Utc>,
) -> Result<u64, MatterWorkspaceError> {
    Ok(sqlx::query(
        "DELETE FROM matter_workspace_turn t WHERE t.inserted_at <= $1 \
         AND NOT EXISTS (SELECT 1 FROM asset a \
                         WHERE a.project_id = t.project_id AND a.legal_hold_at IS NOT NULL)",
    )
    .bind(now - TRANSCRIPT_RETENTION)
    .execute(&pg.0)
    .await?
    .rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::fixtures::{connect, fresh_schema};

    async fn database() -> Option<PostgresDb> {
        let (options, database) = fresh_schema().await?;
        Some(connect(&options, &database).await)
    }

    async fn person(pg: &PostgresDb) -> Uuid {
        crate::assistant_turns::postgres_tests::person(pg).await
    }

    async fn project(pg: &PostgresDb) -> Uuid {
        let tag = Uuid::new_v4().simple().to_string();
        let jurisdiction: Uuid = sqlx::query_scalar(
            "INSERT INTO jurisdiction (id, name, code) VALUES ($1, $2, $3) RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(format!("Synthetic Jurisdiction {tag}"))
        .bind(&tag[..6])
        .fetch_one(&pg.0)
        .await
        .unwrap();
        let entity_type: Uuid =
            sqlx::query_scalar("INSERT INTO entity_type (id, name) VALUES ($1, $2) RETURNING id")
                .bind(Uuid::new_v4())
                .bind(format!("Synthetic Type {tag}"))
                .fetch_one(&pg.0)
                .await
                .unwrap();
        let entity: Uuid = sqlx::query_scalar(
            "INSERT INTO entity (id, name, entity_type_id, jurisdiction_id) \
             VALUES ($1, 'Synthetic Entity', $2, $3) RETURNING id",
        )
        .bind(Uuid::new_v4())
        .bind(entity_type)
        .bind(jurisdiction)
        .fetch_one(&pg.0)
        .await
        .unwrap();
        sqlx::query_scalar(
            "INSERT INTO project (id, code, name, status, entity_id) \
             VALUES ($1, $2, 'Synthetic Matter', 'open', $3) RETURNING id",
        )
        .bind(Uuid::now_v7())
        .bind(format!("synthetic-{tag}"))
        .bind(entity)
        .fetch_one(&pg.0)
        .await
        .unwrap()
    }

    fn usage(project_id: Uuid, person_id: Uuid, input: u64, output: u64) -> NewWorkspaceUsage {
        NewWorkspaceUsage {
            project_id,
            person_id,
            period: "2026-12".into(),
            model: "stub-model".into(),
            input_tokens: input,
            output_tokens: output,
            cache_write_5m_tokens: 0,
            cache_write_1h_tokens: 0,
            cache_read_tokens: 0,
            rates: UsageRates {
                input: 2_000_000,
                output: 10_000_000,
                ..UsageRates::default()
            },
            // Whole micros at $2 / $10 per million tokens.
            cost_micros: (input * 2_000_000 + output * 10_000_000).div_ceil(1_000_000),
        }
    }

    #[tokio::test]
    async fn history_reads_only_its_projects_turns_in_order() {
        let Some(pg) = database().await else { return };
        let client = person(&pg).await;
        let matter = project(&pg).await;
        let other = project(&pg).await;
        for (kind, content) in [
            (TurnKind::Prompt, "When is my hearing?"),
            (TurnKind::Reply, "The order sets it."),
        ] {
            append(
                &pg,
                &NewWorkspaceTurn {
                    project_id: matter,
                    person_id: client,
                    kind,
                    content: content.into(),
                    tool_name: None,
                },
            )
            .await
            .unwrap();
        }
        append(
            &pg,
            &NewWorkspaceTurn {
                project_id: other,
                person_id: client,
                kind: TurnKind::Prompt,
                content: "elsewhere".into(),
                tool_name: None,
            },
        )
        .await
        .unwrap();

        let turns = history(&pg, matter).await.unwrap();
        assert_eq!(
            turns
                .iter()
                .map(|t| (t.kind, t.content.as_str()))
                .collect::<Vec<_>>(),
            [
                (TurnKind::Prompt, "When is my hearing?"),
                (TurnKind::Reply, "The order sets it.")
            ]
        );
    }

    #[tokio::test]
    async fn the_statement_rounds_the_month_once() {
        let Some(pg) = database().await else { return };
        let client = person(&pg).await;
        let matter = project(&pg).await;
        // Each completion alone costs 4,000 micros (0.4¢) and would round
        // up to 1¢; three of them cost 1.2¢ and round up to 2¢, not 3¢.
        for _ in 0..3 {
            record_usage(&pg, &usage(matter, client, 2_000, 0))
                .await
                .unwrap();
        }
        let mut stray = usage(matter, client, 9_000_000, 0);
        stray.period = "2026-11".into();
        record_usage(&pg, &stray).await.unwrap();

        let month = statement(&pg, matter, "2026-12").await.unwrap();
        assert_eq!(
            month,
            UsageStatement {
                completions: 3,
                input_tokens: 6_000,
                output_tokens: 0,
                cents: 2
            }
        );
        assert_eq!(
            statement(&pg, matter, "2027-01").await.unwrap(),
            UsageStatement::default()
        );
    }

    #[tokio::test]
    async fn a_malformed_period_is_refused() {
        let Some(pg) = database().await else { return };
        let client = person(&pg).await;
        let matter = project(&pg).await;
        let mut bad = usage(matter, client, 1, 1);
        bad.period = "2026-13".into();
        assert!(record_usage(&pg, &bad).await.is_err());
    }

    #[tokio::test]
    async fn the_purge_deletes_turns_past_thirty_days_except_under_a_legal_hold() {
        let Some(pg) = database().await else { return };
        let client = person(&pg).await;
        let (matter, held) = (project(&pg).await, project(&pg).await);
        let say = |project_id: Uuid, content: &'static str| NewWorkspaceTurn {
            project_id,
            person_id: client,
            kind: TurnKind::Prompt,
            content: content.into(),
            tool_name: None,
        };
        for (project_id, content) in [(matter, "old"), (matter, "new"), (held, "held")] {
            append(&pg, &say(project_id, content)).await.unwrap();
        }
        sqlx::query(
            "UPDATE matter_workspace_turn SET inserted_at = now() - interval '31 days' \
             WHERE content IN ('old', 'held')",
        )
        .execute(&pg.0)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO asset (storage_key, content_type, byte_size, sha256_hex, project_id, legal_hold_at) \
             VALUES ('synthetic/held', 'text/plain', 1, '00', $1, now())",
        )
        .bind(held)
        .execute(&pg.0)
        .await
        .unwrap();
        record_usage(&pg, &usage(matter, client, 2_000, 0))
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO workspace_credit_movement (id, project_id, kind, amount_micros, idempotency_key) \
             VALUES ($1, $2, 'top_up', 10000000, 'synthetic')",
        )
        .bind(Uuid::now_v7())
        .bind(matter)
        .execute(&pg.0)
        .await
        .unwrap();

        let now = Utc::now();
        let (first, second) =
            tokio::join!(purge_expired_turns(&pg, now), purge_expired_turns(&pg, now));
        assert_eq!(first.unwrap() + second.unwrap(), 1);
        for (project_id, expected) in [(matter, "new"), (held, "held")] {
            let turns = history(&pg, project_id).await.unwrap();
            assert_eq!(
                turns
                    .iter()
                    .map(|turn| turn.content.as_str())
                    .collect::<Vec<_>>(),
                [expected]
            );
        }
        let survivors: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM matter_workspace_usage WHERE project_id = $1), \
                    (SELECT count(*) FROM workspace_credit_movement WHERE project_id = $1)",
        )
        .bind(matter)
        .fetch_one(&pg.0)
        .await
        .unwrap();
        assert_eq!(survivors, (1, 1));
    }
}
