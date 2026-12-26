//! `close_project` MCP tool.
//!
//! Closes an existing Project through the shared lifecycle command. The
//! attestation is explicit because closing is a firm-policy decision, and the
//! store derives the coupled `closed_at` from the transition and optional
//! effective time.

use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::{ReadScope, ToolError};

#[must_use]
pub fn descriptor() -> Value {
    json!({
        "name": "close_project",
        "description": "Close an existing Project (matter) in Neon Law Navigator. This lifecycle transition records why the matter closed and stamps closed_at for retention. The closing attorney must explicitly attest that the matter is ready to close.",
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
                    "description": "The closing attorney's explicit attestation that the matter is ready to close. Must be true."
                },
                "reason": {
                    "type": "string",
                    "enum": ["pitch_declined", "pitch_lapsed", "pitch_withdrawn", "pitch_superseded", "engagement_completed", "client_terminated", "firm_withdrew"],
                    "description": "Why the matter closed. The allowed values depend on whether onboarding was on file before the close."
                },
                "close_deadlines": {
                    "type": "string",
                    "enum": ["cancel", "complete"],
                    "description": "Supply the attorney's confirmed choice when any Task or Deadline is open. Closure marks the remaining Tasks done and applies this choice to every open Deadline."
                },
                "effective_at": {
                    "type": "string",
                    "format": "date-time",
                    "description": "Optional RFC 3339 time when the matter actually closed. Must not be in the future or precede matter-open."
                }
            },
            "required": ["project_id", "attestation", "reason"],
            "additionalProperties": false
        }
    })
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    project_id: Uuid,
    #[serde(default)]
    attestation: Option<bool>,
    reason: store::projects::ClosureReason,
    close_deadlines: Option<store::projects::DeadlineClose>,
    effective_at: Option<chrono::DateTime<chrono::Utc>>,
}

fn refusal(project: uuid::Uuid, error: store::projects::ProjectCommandError) -> ToolError {
    use store::projects::ProjectCommandError;
    match error {
        ProjectCommandError::NotFound => ToolError::NotFound(format!("project_id={project}")),
        ProjectCommandError::Invalid(message) => ToolError::InvalidArguments(message.into()),
        ProjectCommandError::Db(message) => ToolError::Database(message),
        ProjectCommandError::Referenced(detail) => ToolError::Internal(detail),
    }
}

pub async fn call(
    application_store: &store::application_store::ApplicationStore,
    scope: &ReadScope,
    arguments: &Value,
) -> Result<Value, ToolError> {
    use store::projects::{self, Transition};
    let args: Args = super::decode_args(arguments)?;
    if !args.attestation.unwrap_or(false) {
        return Err(ToolError::InvalidArguments(
            "this matter close requires attestation — pass attestation=true to affirm the matter is ready to close".into(),
        ));
    }

    let actor = match scope {
        ReadScope::Membership { person_id, role } | ReadScope::Directory { person_id, role } => {
            if !projects::can_access_as_lawyer(
                application_store,
                Some(*person_id),
                *role,
                args.project_id,
            )
            .await
            .map_err(|error| ToolError::Database(error.to_string()))?
            {
                return Err(ToolError::NotFound(format!(
                    "project_id={}",
                    args.project_id
                )));
            }
            Some(*person_id)
        }
        ReadScope::Deployment if args.close_deadlines.is_none() => None,
        _ => {
            return Err(ToolError::Forbidden(
                "A signed-in lawyer must confirm the closeout.".into(),
            ));
        }
    };
    let closed = projects::transition_project_with_closeout(
        application_store,
        args.project_id,
        Transition::Close,
        Some(args.reason),
        None,
        args.effective_at,
        actor,
        args.close_deadlines,
    )
    .await
    .map_err(|error| transition_refusal(args.project_id, error))?;

    let summary = format!(
        "Closed project id={} ({}, status={}, closed_at={}).",
        closed.id,
        closed.name,
        closed.status,
        closed.closed_at.as_deref().unwrap_or("unknown")
    );
    Ok(json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": {
            "id": closed.id,
            "name": closed.name,
            "status": closed.status,
            "closed_at": closed.closed_at,
            "closure_reason": closed.closure_reason,
        }
    }))
}

fn transition_refusal(id: uuid::Uuid, error: store::projects::ProjectTransitionError) -> ToolError {
    use store::projects::ProjectTransitionError;
    match error {
        ProjectTransitionError::Command(error) => refusal(id, error),
        ProjectTransitionError::CloseWorkUnconfirmed => ToolError::InvalidArguments(
            "Confirm the open work closeout with close_deadlines=cancel or close_deadlines=complete.".into(),
        ),
        ProjectTransitionError::LegalPlanPaymentPending(_) => {
            ToolError::InvalidArguments("Legal Plan payment is pending.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{call, descriptor, ReadScope};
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
            let actor = store::persons::create(
                &application_store,
                &store::persons::NewPerson::with_role(
                    "Synthetic closing lawyer", "closing-lawyer@example.test", store::persons::Role::Lawyer,
                ),
            ).await.unwrap().id;
            store::projects::add_participation(&application_store, id, actor, "lawyer")
                .await.unwrap();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let task = store::tasks::create(
                &pg, id, actor,
                &store::tasks::NewProjectTask {
                    title: "Synthetic task".into(),
                    body: None,
                    assignee_id: None,
                    due_on: None,
                    filing: None,
                },
            ).await.unwrap();
            let scope = ReadScope::Membership { person_id: actor, role: store::persons::Role::Lawyer };
            let mut close = json!({
                "project_id": id, "attestation": true, "reason": "pitch_declined", "effective_at": effective_at,
            });
            assert!(matches!(call(&application_store, &scope, &close).await,
                Err(ToolError::InvalidArguments(message)) if message.contains("close_deadlines")));
            close["close_deadlines"] = json!("complete");
            let result = call(&application_store, &scope, &close).await.expect("close project");
            let task = store::tasks::find_by_id(&pg, task.id).await.unwrap();
            assert_eq!(task.state, store::tasks::TaskState::Done);
            assert_eq!(task.resolution.unwrap().recorded_by, actor);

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
    async fn closeout_confirmation_requires_authorized_project_access() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            let id = project(&db).await;
            let actor = store::test_support::dri_person(&db).await;
            let caller = ReadScope::Membership { person_id: actor, role: store::persons::Role::Lawyer };
            let args = json!({"project_id":id,"attestation":true,"reason":"pitch_declined","close_deadlines":"cancel"});
            assert!(matches!(call(&db, &ReadScope::Deployment, &args).await, Err(ToolError::Forbidden(_))));
            assert!(matches!(call(&db, &caller, &args).await, Err(ToolError::NotFound(_))));
            let pg = db.postgres().await.unwrap();
            store::test_support::hide_table(&pg, "person_project_role").await;
            assert!(matches!(call(&db, &caller, &args).await, Err(ToolError::Database(_))));
            store::test_support::restore_table(&pg, "person_project_role").await;
        })
        .await;
    }

    #[tokio::test]
    async fn requires_attestation_and_rejects_unknown_fields() {
        store::test_support::with_postgres(async {
        let application_store = crate::test_fixtures::handle();
        let id = project(&application_store).await;

        let error = call(&application_store, &ReadScope::Deployment, &json!({"project_id": id}))
            .await
            .expect_err("missing attestation must be rejected");
        assert!(matches!(error, ToolError::InvalidArguments(_)));

        let error = call(
            &application_store,
            &ReadScope::Deployment,
            &json!({"project_id": id, "attestation": true, "reason": "pitch_declined", "closed_at": "now"}),
        )
        .await
        .expect_err("unknown fields must be rejected");
        assert!(matches!(error, ToolError::InvalidArguments(_)));
    }).await;
    }

    #[tokio::test]
    async fn a_withheld_attestation_and_an_unknown_project_are_each_named() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let missing = Uuid::now_v7();
            let close = |attestation: bool| {
                json!({"project_id": missing, "attestation": attestation, "reason": "pitch_declined"})
            };
            let withheld = call(&application_store, &ReadScope::Deployment, &close(false)).await.unwrap_err();
            assert!(
                matches!(&withheld, ToolError::InvalidArguments(m) if m.contains("attestation=true")),
                "{withheld:?}"
            );
            let unknown = call(&application_store, &ReadScope::Deployment, &close(true)).await.unwrap_err();
            assert!(
                matches!(&unknown, ToolError::NotFound(m) if m.contains(&missing.to_string())),
                "{unknown:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_reason_the_matter_never_reached_and_a_failed_write_leave_the_matter_open() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let id = project(&application_store).await;
            let close = async |reason: &str| {
                call(
                    &application_store,
                    &ReadScope::Deployment,
                    &json!({"project_id":id,"attestation":true,"reason":reason}),
                )
                .await
            };
            assert!(matches!(
                close("engagement_completed").await,
                Err(ToolError::InvalidArguments(_))
            ));
            let pg = application_store.postgres().await.unwrap();
            store::test_support::refuse_writes(&pg, "project").await;
            assert!(matches!(
                close("pitch_declined").await,
                Err(ToolError::Database(_))
            ));
            store::test_support::accept_writes(&pg, "project").await;
            let row = store::projects::find_by_id(&application_store, id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, "open");
        })
        .await;
    }

    #[test]
    fn each_refusal_reaches_the_caller_as_its_own_kind() {
        use store::projects::ProjectCommandError;
        let project = uuid::Uuid::nil();
        for (error, expected) in [
            (
                ProjectCommandError::NotFound,
                ToolError::NotFound(format!("project_id={project}")),
            ),
            (
                ProjectCommandError::Invalid("not open"),
                ToolError::InvalidArguments("not open".into()),
            ),
            (
                ProjectCommandError::Db("offline".into()),
                ToolError::Database("offline".into()),
            ),
            (
                ProjectCommandError::Referenced("notations".into()),
                ToolError::Internal("notations".into()),
            ),
        ] {
            let refused = super::refusal(project, error);
            assert_eq!(format!("{refused:?}"), format!("{expected:?}"));
        }
        let pending = store::projects::ProjectTransitionError::LegalPlanPaymentPending(vec![
            "Synthetic claim".into(),
        ]);
        assert!(
            matches!(super::transition_refusal(project, pending), ToolError::InvalidArguments(message) if message == "Legal Plan payment is pending.")
        );
    }
}
