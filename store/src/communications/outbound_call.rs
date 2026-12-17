//! The Project Communication reserved for an explicitly requested provider call.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sqlx::postgres::PgRow;
use sqlx::types::Json;
use sqlx::{FromRow, Row};
use uuid::Uuid;

use crate::postgres::PostgresDb;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bridge {
    pub firm: Uuid,
    pub caller_id: String,
    pub lawyer_phone: String,
    pub destination: String,
    pub record: bool,
    pub subject: Option<String>,
}

#[derive(Debug)]
pub struct Attempt {
    pub id: Uuid,
    pub bridge: Json<Bridge>,
    pub call_sid: Option<String>,
    pub status: Option<String>,
}

impl FromRow<'_, PgRow> for Attempt {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            bridge: row.try_get("bridge")?,
            call_sid: row.try_get("call_sid")?,
            status: row.try_get("status")?,
        })
    }
}

/// Reserve one Communication per Project, lawyer, and request before contacting Twilio.
/// The insert winner alone may originate the call.
pub async fn reserve(
    pg: &PostgresDb,
    project: Uuid,
    actor: Uuid,
    request: Uuid,
    bridge: &Bridge,
) -> Result<(Attempt, bool), sqlx::Error> {
    let source = format!("twilio-voice:{project}:{actor}:{request}");
    let call = serde_json::json!({
        "direction":"outbound", "counterparty_role":"other", "client_visible":false,
        "recorded":"none", "meet_and_confer":null, "provider_bridge":bridge,
    });
    let inserted = sqlx::query_as::<_, Attempt>(
        "INSERT INTO communication (id,project_id,channel,direction,author_person_id,
          counterparty,subject,body,source_ref,occurred_at,call,counterparty_role,inserted_at,updated_at)
         VALUES ($1,$2,'call','outbound',$3,$4,$5,'Outbound call requested.',$6,now(),$7,'other',now(),now())
         ON CONFLICT DO NOTHING RETURNING id, call->'provider_bridge' AS bridge,
           call->>'provider_call_sid' AS call_sid, call->>'provider_status' AS status",
    )
    .bind(Uuid::now_v7())
    .bind(project)
    .bind(actor)
    .bind(&bridge.destination)
    .bind(&bridge.subject)
    .bind(&source)
    .bind(call)
    .fetch_optional(pg.pool())
    .await?;
    if let Some(attempt) = inserted {
        return Ok((attempt, true));
    }
    let attempt = sqlx::query_as::<_, Attempt>(
        "SELECT id, call->'provider_bridge' AS bridge, call->>'provider_call_sid' AS call_sid,
           call->>'provider_status' AS status FROM communication WHERE project_id=$1
         AND author_person_id=$2 AND channel='call' AND source_ref=$3 AND retired_at IS NULL",
    )
    .bind(project)
    .bind(actor)
    .bind(&source)
    .fetch_one(pg.pool())
    .await?;
    Ok((attempt, false))
}

/// Find an active call attempt by the opaque identifier registered in the callback URL.
pub async fn find(pg: &PostgresDb, id: Uuid) -> Result<Option<Attempt>, sqlx::Error> {
    sqlx::query_as::<_, Attempt>(
        "SELECT id, call->'provider_bridge' AS bridge, call->>'provider_call_sid' AS call_sid,
           call->>'provider_status' AS status FROM communication WHERE id=$1
         AND channel='call' AND call ? 'provider_bridge' AND retired_at IS NULL",
    )
    .bind(id)
    .fetch_optional(pg.pool())
    .await
}

/// Bind the first verified provider call identifier. The callback can beat the HTTP response.
pub async fn record_sid(pg: &PostgresDb, id: Uuid, sid: &str) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        "UPDATE communication SET call=jsonb_set(call,'{provider_call_sid}',to_jsonb($2::text)),updated_at=now()
         WHERE id=$1 AND call ? 'provider_bridge' AND retired_at IS NULL
           AND COALESCE(call->>'provider_call_sid',$2)=$2",
    )
    .bind(id)
    .bind(sid)
    .execute(pg.pool())
    .await?;
    Ok(result.rows_affected() == 1)
}

#[derive(Debug)]
pub struct Terminal<'a> {
    pub sid: &'a str,
    pub status: &'a str,
    pub at: Option<DateTime<Utc>>,
    pub duration_seconds: Option<i64>,
}

/// Apply a verified terminal provider observation once, retaining the original request.
pub async fn complete(pg: &PostgresDb, id: Uuid, event: &Terminal<'_>) -> Result<(), sqlx::Error> {
    let minutes = event
        .duration_seconds
        .filter(|seconds| *seconds >= 0)
        .map(|seconds| seconds.saturating_add(59) / 60);
    let details = serde_json::json!({
        "provider_call_sid":event.sid, "provider_status":event.status,
        "provider_duration_seconds":event.duration_seconds, "duration_minutes":minutes,
    });
    let body = format!("Outbound call {} ({}).", event.status, event.sid);
    sqlx::query(
        "UPDATE communication SET call=call || $3,body=$4,occurred_at=COALESCE($5,occurred_at),updated_at=now()
         WHERE id=$1 AND call ? 'provider_bridge' AND retired_at IS NULL
           AND call->>'provider_status' IS NULL AND COALESCE(call->>'provider_call_sid',$2)=$2",
    )
    .bind(id)
    .bind(event.sid)
    .bind(details)
    .bind(body)
    .bind(event.at)
    .execute(pg.pool())
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_reserved_call_decodes_the_same_receipt_on_retry_and_completion() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let (actor, notation, _) = crate::postgres::fixtures::workflow_fixture(&pg).await;
            let project = sqlx::query_scalar("SELECT project_id FROM notation WHERE id=$1")
                .bind(notation)
                .fetch_one(pg.pool())
                .await
                .unwrap();
            let bridge = Bridge {
                firm: Uuid::new_v4(),
                caller_id: "+12025550100".into(),
                lawyer_phone: "+12025550101".into(),
                destination: "+12025550102".into(),
                record: false,
                subject: None,
            };
            let request = Uuid::new_v4();
            let (attempt, fresh) = reserve(&pg, project, actor, request, &bridge)
                .await
                .unwrap();
            assert!(fresh);
            assert_eq!(attempt.bridge.0, bridge);
            assert!(attempt.call_sid.is_none());
            let (retry, fresh) = reserve(&pg, project, actor, request, &bridge)
                .await
                .unwrap();
            assert!(!fresh);
            assert_eq!(retry.id, attempt.id);
            assert_eq!(retry.bridge.0, bridge);

            assert!(record_sid(&pg, attempt.id, "provider-synthetic")
                .await
                .unwrap());
            assert!(!record_sid(&pg, attempt.id, "provider-other").await.unwrap());
            let event = Terminal {
                sid: "provider-synthetic",
                status: "completed",
                at: None,
                duration_seconds: Some(61),
            };
            complete(&pg, attempt.id, &event).await.unwrap();
            let late = Terminal {
                status: "failed",
                ..event
            };
            complete(&pg, attempt.id, &late).await.unwrap();
            let completed = find(&pg, attempt.id).await.unwrap().unwrap();
            assert_eq!(completed.bridge.0, bridge);
            assert_eq!(completed.status.as_deref(), Some("completed"));
            assert_eq!(completed.call_sid.as_deref(), Some("provider-synthetic"));
            assert!(find(&pg, Uuid::new_v4()).await.unwrap().is_none());
        })
        .await;
    }
}
