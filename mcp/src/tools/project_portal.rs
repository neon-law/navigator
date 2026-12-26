//! Firm-connector read of the client's Project portal link.

use serde::Deserialize;
use serde_json::{json, Value};
use store::client_portal_read;
use uuid::Uuid;
use views::project_portal::Link;

use super::{Identity, ToolError};
use crate::McpState;

pub(super) const NAME: &str = "project_portal_link";

pub(super) fn descriptor() -> Value {
    json!({
        "name": NAME,
        "description": "Read the client Matter Page link and sign-in address for one Project or every Project on which you participate for this Firm.",
        "inputSchema": {
            "type": "object", "additionalProperties": false,
            "properties": {"project": {"type": "string", "description": "Project code. Omit to list all participating Projects."}}
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    project: Option<String>,
}

pub(super) async fn read(
    state: &McpState,
    actor: Identity,
    firm: Uuid,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: Args = super::decode_args(arguments)?;
    let db = &state.application_store;
    let projects = client_portal_read::firm_projects(
        db,
        Some(actor.person_id),
        actor.role,
        Some(firm),
        args.project.as_deref(),
    )
    .await
    .map_err(ToolError::Database)?;
    if args.project.is_some() && projects.is_empty() {
        return Err(ToolError::NotFound("Project.".into()));
    }
    let mut rows = Vec::with_capacity(projects.len());
    for project in projects {
        let contact = client_portal_read::client_contact(db, &project)
            .await
            .map_err(ToolError::Database)?;
        let placeholder = contact
            .as_ref()
            .is_some_and(client_portal_read::ClientContact::placeholder);
        rows.push(Link::for_project(
            &project.code,
            &project.brand,
            &state.site_origin,
            contact.map(|person| person.email),
            placeholder,
        ));
    }
    Ok(json!({
        "content": [{"type": "text", "text": "Project portal links."}],
        "structuredContent": {"projects": rows}
    }))
}
