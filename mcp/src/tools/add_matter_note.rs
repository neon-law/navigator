//! Record a signed-in lawyer's internal note on a participating Project.
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::ToolError;

pub(super) fn descriptor() -> Value {
    json!({"name":"add_matter_note","description":"File an internal note on a Project you participate in.",
        "inputSchema":{"type":"object","properties":{"project_id":{"type":"string","format":"uuid"},
        "subject":{"type":"string"},"body":{"type":"string"}},"required":["project_id","body"],"additionalProperties":false}})
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    project_id: Uuid,
    subject: Option<String>,
    body: String,
}

pub(super) async fn call(
    firm: Option<Uuid>,
    actor: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    use store::communications::CommunicationError;
    let args: Args = super::decode_args(arguments)?;
    let id = store::communications::log_participant_note(
        firm,
        actor,
        args.project_id,
        args.subject.as_deref(),
        &args.body,
    )
    .await
    .map_err(|e| match e {
        CommunicationError::Invalid(reason) => ToolError::InvalidArguments(reason),
        CommunicationError::NotFound => ToolError::NotFound("Project unavailable".into()),
        CommunicationError::Postgres(_) => ToolError::Database("Note could not be saved".into()),
    })?;
    Ok(
        json!({"content":[{"type":"text","text":"Internal note saved."}],"structuredContent":{"id":id}}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_empty_note_an_outsider_and_a_failed_write_file_nothing() {
        store::test_support::with_postgres(async {
            let m = crate::test_fixtures::firm_matter().await;
            let note = |body: &str| json!({"project_id":m.project,"body":body});
            let empty = call(Some(m.firm), m.lawyer, &note("  ")).await;
            assert!(matches!(empty, Err(ToolError::InvalidArguments(_))));
            let outsider = call(Some(m.firm), Uuid::new_v4(), &note("Synthetic note")).await;
            assert!(matches!(outsider, Err(ToolError::NotFound(_))));
            store::test_support::refuse_writes(&m.pg, "communication").await;
            let failed = call(Some(m.firm), m.lawyer, &note("Synthetic note")).await;
            assert!(
                matches!(failed, Err(ToolError::Database(m)) if m == "Note could not be saved")
            );
            store::test_support::accept_writes(&m.pg, "communication").await;
            let notes = store::communications::for_project(&m.db, m.project)
                .await
                .unwrap();
            assert!(notes.is_empty());
        })
        .await;
    }
}
