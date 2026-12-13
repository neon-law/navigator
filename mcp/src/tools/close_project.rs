//! `close_project` MCP tool.
//!
//! Closes an existing Project through the shared lifecycle command. The
//! attestation is explicit because closing is a firm-policy decision, and the
//! store derives the coupled `closed_at` from the transition and optional
//! effective time.

use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::ToolError;

#[must_use]
pub fn descriptor() -> Value {
    json!({
        "name": "close_project",
        "description": "Close an existing Project (matter) in Neon Law Navigator. Preview-then-confirm: when the matter still holds open Tasks or Deadlines, the first call returns the closeout preview (each open item with its proposed disposition) without closing; re-invoke with deadline_decisions, actor_person_id, and attestation=true to confirm. The dispositions and the close commit in one transaction and receipted records retire the open work. The closing attorney must explicitly attest that the matter is ready to close.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Uuid of the existing Project to close."
                },
                "attestation": {
                    "type": "boolean",
                    "description": "The closing attorney's explicit attestation that the matter is ready to close. Must be true to confirm a close."
                },
                "reason": {
                    "type": "string",
                    "enum": ["pitch_declined", "pitch_lapsed", "pitch_withdrawn", "pitch_superseded", "engagement_completed", "client_terminated", "firm_withdrew"],
                    "description": "Why the matter closed. The allowed values depend on whether onboarding was on file before the close."
                },
                "effective_at": {
                    "type": "string",
                    "format": "date-time",
                    "description": "Optional RFC 3339 time when the matter actually closed. Must not be in the future or precede matter-open."
                },
                "deadline_decisions": {
                    "type": "array",
                    "description": "One decision per open Deadline, from the preview. Each open Deadline needs exactly one decision; open Tasks are retired by the closeout (completed work is never retired).",
                    "items": {
                        "type": "object",
                        "properties": {
                            "deadline_id": { "type": "string", "format": "uuid" },
                            "decision": {
                                "type": "string",
                                "enum": ["complete", "cancel", "keep", "retire"],
                                "description": "complete and cancel set the Deadline's status; retire records the closeout receipt and leaves the row cancelled; keep records the receipt and leaves the row open and untouched."
                            }
                        },
                        "required": ["deadline_id", "decision"],
                        "additionalProperties": false
                    }
                },
                "actor_person_id": {
                    "type": "string",
                    "format": "uuid",
                    "description": "Uuid of the Person whose name the disposition receipts and retired audit events carry. Required to confirm a close that retires open items."
                }
            },
            "required": ["project_id", "attestation", "reason"],
            "additionalProperties": false
        }
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeadlineDecisionArg {
    deadline_id: Uuid,
    decision: store::projects::DeadlineCloseoutDecision,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    project_id: Uuid,
    #[serde(default)]
    attestation: Option<bool>,
    reason: store::projects::ClosureReason,
    effective_at: Option<chrono::DateTime<chrono::Utc>>,
    #[serde(default)]
    deadline_decisions: Option<Vec<DeadlineDecisionArg>>,
    #[serde(default)]
    actor_person_id: Option<Uuid>,
}

/// The preview-then-confirm surface: a close of a matter with open items
/// returns the preview and confirms nothing until the caller re-invokes with
/// decisions. A matter with nothing open closes on the attested call.
pub async fn call(
    application_store: &store::application_store::ApplicationStore,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: Args = super::decode_args(arguments)?;

    let preview = store::projects::preview_closeout(application_store, args.project_id)
        .await
        .map_err(|error| match error {
            store::projects::ProjectCommandError::NotFound => {
                ToolError::NotFound(format!("project_id={}", args.project_id))
            }
            store::projects::ProjectCommandError::Db(message) => ToolError::Database(message),
            store::projects::ProjectCommandError::Invalid(message) => {
                ToolError::InvalidArguments(message.into())
            }
            store::projects::ProjectCommandError::Referenced(detail) => ToolError::Internal(detail),
            store::projects::ProjectCommandError::CloseoutPlanRequired(preview) => {
                ToolError::Internal(store::projects::render_closeout_refusal(&preview))
            }
        })?;

    let has_open_items = !preview.tasks.is_empty() || !preview.deadlines.is_empty();

    // Preview: open items without decisions return the table and change
    // nothing — the confirm is the re-invocation with decisions.
    if has_open_items && args.deadline_decisions.is_none() {
        let summary = format!(
            "This matter holds {} open Task(s) and {} open Deadline(s). Nothing was closed. \
             Review the preview, decide every open Deadline, and confirm by calling close_project \
             again with deadline_decisions, actor_person_id, and attestation=true.",
            preview.tasks.len(),
            preview.deadlines.len()
        );
        return Ok(json!({
            "content": [{ "type": "text", "text": summary }],
            "structuredContent": {
                "requires_confirmation": true,
                "preview": preview,
            }
        }));
    }
    confirm_close(application_store, args, preview, has_open_items).await
}

/// Confirm a reviewed close: validate decisions and attestation, then apply
/// the dispositions the decisions name and close the Project.
async fn confirm_close(
    application_store: &store::application_store::ApplicationStore,
    args: Args,
    preview: store::projects::CloseoutPreview,
    has_open_items: bool,
) -> Result<Value, ToolError> {
    let decisions = args.deadline_decisions.unwrap_or_default();

    if !args.attestation.unwrap_or(false) {
        return Err(ToolError::InvalidArguments(
            "this matter close requires attestation — pass attestation=true to affirm the matter is ready to close".into(),
        ));
    }
    if has_open_items && decisions.is_empty() {
        return Err(ToolError::InvalidArguments(
            "the preview proposed dispositions for open items; every open Deadline needs a decision".into(),
        ));
    }
    if !preview.deadlines.is_empty() && decisions.len() != preview.deadlines.len() {
        return Err(ToolError::InvalidArguments(format!(
            "the preview holds {} open Deadline(s) but {} decision(s) were named",
            preview.deadlines.len(),
            decisions.len()
        )));
    }
    let actor = if has_open_items {
        args.actor_person_id.ok_or_else(|| {
            ToolError::InvalidArguments(
                "confirming a close that retires open items requires actor_person_id — the Person the disposition receipts and audit events name".into(),
            )
        })?
    } else {
        // No dispositions are written; the close alone needs no actor and
        // keeps its pre-closeout shape.
        return close_without_dispositions(
            application_store,
            args.project_id,
            args.reason,
            args.effective_at,
        )
        .await
        .map(|closed| closed_summary(&closed))
        .map_err(|error| match error {
            store::projects::ProjectCommandError::NotFound => {
                ToolError::NotFound(format!("project_id={}", args.project_id))
            }
            store::projects::ProjectCommandError::Invalid(message) => {
                ToolError::InvalidArguments(message.into())
            }
            store::projects::ProjectCommandError::Db(message) => ToolError::Database(message),
            store::projects::ProjectCommandError::Referenced(detail) => ToolError::Internal(detail),
            store::projects::ProjectCommandError::CloseoutPlanRequired(preview) => {
                ToolError::InvalidArguments(store::projects::render_closeout_refusal(&preview))
            }
        });
    };

    let plan = store::projects::CloseoutPlan {
        closeout_id: Uuid::now_v7(),
        closeout_reason: None,
        actor_person_id: actor,
        deadlines: decisions
            .into_iter()
            .map(|decision| store::projects::CloseoutDeadlineDecision {
                deadline_id: decision.deadline_id,
                decision: decision.decision,
            })
            .collect(),
        expected_open_task_ids: preview.tasks.iter().map(|task| task.id).collect(),
    };

    let (closed, _) = store::projects::close_with_dispositions_attested(
        application_store,
        args.project_id,
        args.reason,
        plan,
        actor,
        args.effective_at,
    )
    .await
    .map_err(close_store_error)?;

    Ok(closed_summary(&closed))
}

/// The pre-closeout close shape, for a matter with nothing open: no
/// dispositions, no actor, no attesting person on the ledger event.
async fn close_without_dispositions(
    application_store: &store::application_store::ApplicationStore,
    project_id: Uuid,
    reason: store::projects::ClosureReason,
    effective_at: Option<chrono::DateTime<chrono::Utc>>,
) -> Result<store::projects::Project, store::projects::ProjectCommandError> {
    store::projects::transition_project_with_reason(
        application_store,
        project_id,
        store::projects::Transition::Close,
        Some(reason),
        effective_at,
    )
    .await
}

fn close_store_error(error: store::projects::ProjectCommandError) -> ToolError {
    match error {
        store::projects::ProjectCommandError::NotFound => {
            ToolError::NotFound("project_id=<unavailable>".into())
        }
        store::projects::ProjectCommandError::Invalid(message) => {
            ToolError::InvalidArguments(message.into())
        }
        store::projects::ProjectCommandError::Db(message) => ToolError::Database(message),
        store::projects::ProjectCommandError::Referenced(detail) => ToolError::Internal(detail),
        store::projects::ProjectCommandError::CloseoutPlanRequired(preview) => {
            ToolError::InvalidArguments(store::projects::render_closeout_refusal(&preview))
        }
    }
}

fn closed_summary(closed: &store::projects::Project) -> Value {
    let summary = format!(
        "Closed project id={} ({}, status={}, closed_at={}).",
        closed.id,
        closed.name,
        closed.status,
        closed.closed_at.as_deref().unwrap_or("unknown")
    );
    json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": {
            "id": closed.id,
            "name": closed.name,
            "status": closed.status,
            "closed_at": closed.closed_at,
            "closure_reason": closed.closure_reason,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::{call, descriptor};
    use crate::tools::ToolError;
    use serde_json::json;
    use store::projects::{create, NewProject};
    use store::test_support::seed_entity;
    use uuid::Uuid;

    async fn project(application_store: &store::application_store::ApplicationStore) -> Uuid {
        crate::test_fixtures::seed_brands(application_store).await;
        let id = create(
            application_store,
            &NewProject {
                code: format!("close-{}", Uuid::now_v7().simple()),
                name: "Closeable matter".into(),
                status: "open".into(),
                entity_id: seed_entity(application_store).await,
                ..Default::default()
            },
        )
        .await
        .expect("create project")
        .id;
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        sqlx::query(
            "INSERT INTO asset(id,project_id,storage_key,content_type,byte_size,sha256_hex,kind,visibility) \
             VALUES ($1,$2,$3,'application/pdf',1,$4,'offboarding','internal')",
        )
        .bind(Uuid::new_v4())
        .bind(id)
        .bind(format!("projects/{id}/documents/test"))
        .bind(store::assets::sha256_hex(format!("synthetic-{id}").as_bytes()))
        .execute(pg.pool())
        .await
        .expect("offboarding asset");
        id
    }

    #[test]
    fn descriptor_requires_project_attestation_and_reason() {
        let d = descriptor();
        assert_eq!(d["name"], "close_project");
        assert_eq!(
            d["inputSchema"]["required"],
            json!(["project_id", "attestation", "reason"])
        );
        assert_eq!(d["inputSchema"]["additionalProperties"], false);
        assert_eq!(
            d["inputSchema"]["properties"]["effective_at"]["format"],
            "date-time"
        );
    }

    #[tokio::test]
    async fn closes_project_and_stamps_date() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let id = project(&application_store).await;
            let effective_at = chrono::Utc::now();

            let result = call(
                &application_store,
                &json!({
                    "project_id": id,
                    "attestation": true,
                    "reason": "pitch_declined",
                    "effective_at": effective_at,
                }),
            )
            .await
            .expect("close project");

            assert_eq!(result["structuredContent"]["status"], "closed");
            assert_eq!(
                result["structuredContent"]["closure_reason"],
                "pitch_declined"
            );
            let closed_at: chrono::DateTime<chrono::Utc> = result["structuredContent"]["closed_at"]
                .as_str()
                .expect("close time")
                .parse()
                .expect("RFC 3339 close time");
            assert_eq!(closed_at, effective_at);
        })
        .await;
    }

    #[tokio::test]
    async fn requires_attestation_and_rejects_unknown_fields() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let id = project(&application_store).await;

        let error = call(&application_store, &json!({"project_id": id}))
            .await
            .expect_err("missing attestation must be rejected");
        assert!(matches!(error, ToolError::InvalidArguments(_)));

        let error = call(
            &application_store,
            &json!({"project_id": id, "attestation": true, "reason": "pitch_declined", "closed_at": "now"}),
        )
        .await
        .expect_err("unknown fields must be rejected");
        assert!(matches!(error, ToolError::InvalidArguments(_)));
    }).await;
    }

    /// Seed one open Task and one open Deadline with their FK evidence, the
    /// same shapes the store's closeout fixtures use.
    async fn seed_open_items(
        _application_store: &store::application_store::ApplicationStore,
        project_id: Uuid,
    ) -> (Uuid, Uuid) {
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        let actor = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Actor',$2,'lawyer')",
        )
        .bind(actor)
        .bind(format!("{actor}@example.com"))
        .execute(pg.pool())
        .await
        .unwrap();

        let task = Uuid::now_v7();
        let mut tx = pg.pool().begin().await.unwrap();
        sqlx::query(
            "SELECT set_config('navigator.project_task_actor',$1,true), \
             set_config('navigator.project_task_event_kind','created',true)",
        )
        .bind(actor.to_string())
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO project_task (id, project_id, title, state, inserted_at, updated_at) \
             VALUES ($1,$2,'Confirm the filing','todo',now(),now())",
        )
        .bind(task)
        .bind(project_id)
        .execute(&mut *tx)
        .await
        .unwrap();
        tx.commit().await.unwrap();

        let document = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO asset \
             (id, storage_key, content_type, byte_size, sha256_hex, project_id, kind, metadata) \
             VALUES ($1,'blobs/deadline','application/pdf',1,'deadline',$2,'deadline','{}')",
        )
        .bind(document)
        .bind(project_id)
        .execute(pg.pool())
        .await
        .unwrap();
        let deadline = Uuid::now_v7();
        sqlx::query(
            "INSERT INTO project_deadlines \
             (id, project_id, title, description, owner_person_id, due_at, authority_kind, \
              authority, source, source_document_id, status, calendar_role, inserted_at, updated_at) \
             VALUES ($1,$2,'Answer date','Confirm the answer date.',$3, \
              '2026-12-20T04:00:00Z','court_order','reviewed authority','synthetic review',$4, \
              'open','firm',now(),now())",
        )
        .bind(deadline)
        .bind(project_id)
        .bind(actor)
        .bind(document)
        .execute(pg.pool())
        .await
        .unwrap();
        (task, deadline)
    }

    #[tokio::test]
    async fn preview_returns_open_items_and_closes_nothing() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let id = project(&application_store).await;
            seed_open_items(&application_store, id).await;

            let result = call(
                &application_store,
                &json!({
                    "project_id": id,
                    "attestation": true,
                    "reason": "engagement_completed",
                }),
            )
            .await
            .expect("the preview succeeds without confirming");

            assert_eq!(result["structuredContent"]["requires_confirmation"], true);
            assert_eq!(
                result["structuredContent"]["preview"]["tasks"]
                    .as_array()
                    .map(Vec::len),
                Some(1)
            );
            assert_eq!(
                result["structuredContent"]["preview"]["deadlines"]
                    .as_array()
                    .map(Vec::len),
                Some(1)
            );

            // Nothing closed: the matter is exactly as it was.
            let status = store::projects::find_by_id(&application_store, id)
                .await
                .unwrap()
                .expect("project exists")
                .status;
            assert_eq!(status, "open");
        })
        .await;
    }

    #[tokio::test]
    async fn confirming_applies_the_plan_and_closes() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let id = project(&application_store).await;
            let (task, deadline) = seed_open_items(&application_store, id).await;
            let actor = Uuid::now_v7();
            sqlx::query(
                "INSERT INTO person (id,name,email,role) VALUES ($1,'Synthetic Closer',$2,'lawyer')",
            )
            .bind(actor)
            .bind(format!("{actor}@example.com"))
            .execute(
                store::postgres::PostgresDb::application()
                    .await
                    .unwrap()
                    .pool(),
            )
            .await
            .unwrap();

            let result = call(
                &application_store,
                &json!({
                    "project_id": id,
                    "attestation": true,
                    "reason": "pitch_declined",
                    "actor_person_id": actor,
                    "deadline_decisions": [
                        { "deadline_id": deadline, "decision": "retire" }
                    ],
                }),
            )
            .await
            .expect("the confirmed close applies the plan");

            assert_eq!(result["structuredContent"]["status"], "closed");
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let (deleted, receipts): (Option<chrono::DateTime<chrono::Utc>>, i64) = sqlx::query_as(
                "SELECT deleted_at, \
                 (SELECT count(*) FROM project_task_dispositions d WHERE d.task_id=project_task.id) \
                 FROM project_task WHERE id=$1",
            )
            .bind(task)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert!(deleted.is_some(), "the retired Task leaves active lists");
            assert_eq!(receipts, 1, "the retired Task holds one receipt");
            let status: String = sqlx::query_scalar(
                "SELECT status FROM project_deadlines WHERE id=$1",
            )
            .bind(deadline)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert_eq!(status, "cancelled");
        })
        .await;
    }

    #[tokio::test]
    async fn confirming_requires_an_actor_for_open_items() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let id = project(&application_store).await;
            let (_, deadline) = seed_open_items(&application_store, id).await;

            let error = call(
                &application_store,
                &json!({
                    "project_id": id,
                    "attestation": true,
                    "reason": "engagement_completed",
                    "deadline_decisions": [
                        { "deadline_id": deadline, "decision": "retire" }
                    ],
                }),
            )
            .await
            .expect_err("a confirmed close over open items needs an actor");
            assert!(matches!(error, ToolError::InvalidArguments(_)));

            // And nothing closed on the refused call.
            let status = store::projects::find_by_id(&application_store, id)
                .await
                .unwrap()
                .expect("project exists")
                .status;
            assert_eq!(status, "open");
        })
        .await;
    }
}
