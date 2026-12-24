use serde_json::{json, Value};
use uuid::Uuid;

use super::ToolError;
use crate::{McpState, Principal};

fn unavailable(_: impl std::fmt::Display) -> ToolError {
    ToolError::Internal("Project approval is unavailable.".into())
}

/// Return an approval link before any workflow uses an eligible client Project.
pub(super) async fn required(
    state: &McpState,
    principal: Option<&Principal>,
    person: Uuid,
    project: Uuid,
) -> Result<Option<Value>, ToolError> {
    if principal.and_then(|p| p.formation_project) == Some(project) {
        return Ok(None);
    }
    let not_found = || ToolError::NotFound("Project".into());
    let connection = principal
        .and_then(|p| p.chatgpt_connection.as_ref())
        .ok_or_else(not_found)?;
    let db = &state.application_store;
    let actor = store::persons::find_by_id(db, person)
        .await?
        .ok_or_else(not_found)?;
    let brand = views::brand::brand_key().as_str();
    let eligible =
        store::access::formation_projects_for_lawyer(db, Some(person), actor.role, brand)
            .await
            .map_err(ToolError::Database)?;
    if !eligible
        .iter()
        .any(|(candidate, _)| candidate.id == project)
    {
        return Err(not_found());
    }
    let pg = db.postgres().await.map_err(unavailable)?;
    let approved = store::mcp_authorization_codes::request_project(
        &pg,
        connection.id,
        project,
        person,
        brand,
        connection.expires_at,
    )
    .await
    .map_err(unavailable)?
    .ok_or_else(not_found)?;
    if approved {
        return Ok(None);
    }
    let url = format!(
        "{}/auth/mcp/project/{}/{project}",
        connection.origin, connection.id
    );
    Ok(Some(json!({
        "content": [{"type": "text", "text": format!("Approve this Project in Navigator, then retry in ChatGPT. {url}")}],
        "structuredContent": {"status": "project_approval_required", "url": url}
    })))
}
