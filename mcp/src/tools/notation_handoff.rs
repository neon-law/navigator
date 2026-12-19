//! Build a link to the authenticated Notation workflow without changing the Project.

use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};
use store::access::MatterViewer;
use store::persons::Role;
use uuid::Uuid;

use super::{Identity, ToolError};
use crate::server::McpState;

pub(super) const NAME: &str = "notation_handoff";

pub(super) fn descriptor() -> Value {
    json!({
        "name": NAME,
        "description": "Open an existing Notation in Navigator or, for the Project's participating lawyers, open the creation form with an eligible Template selected. Choose your personal Project or the client Project authorized when you connected. Share the returned sign-in link. A lawyer reviews the rendered document, signers, and signing fields in Navigator before explicitly sending for signature.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "project_id": {"type": "string", "format": "uuid"},
                "target": {
                    "type": "object",
                    "properties": {
                        "notation_id": {"type": "string", "format": "uuid"},
                        "template_code": {"type": "string", "minLength": 1}
                    },
                    "oneOf": [
                        {"required": ["notation_id"]},
                        {"required": ["template_code"]}
                    ],
                    "additionalProperties": false
                }
            },
            "required": ["project_id", "target"],
            "additionalProperties": false
        }
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    project_id: Uuid,
    target: Target,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Target {
    NotationId(Uuid),
    TemplateCode(String),
}

pub(super) async fn call(
    state: &McpState,
    actor: Identity,
    selected_project: Option<Uuid>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args = super::decode_args::<Args>(arguments)?;
    let db = &state.application_store;
    let not_found = || ToolError::NotFound("Project notation handoff".into());
    let access = super::portal_access();
    if selected_project != Some(args.project_id)
        && store::personal_projects::owner_access(args.project_id, actor.person_id, access.brand)
            .await
            .map_err(|error| ToolError::Database(error.to_string()))?
            != Some(true)
    {
        return Err(not_found());
    }
    let viewer = access
        .matter_viewer(db, Some(actor.person_id), actor.role, args.project_id)
        .await
        .map_err(ToolError::Database)?
        .filter(|viewer| *viewer != MatterViewer::Clerk)
        .ok_or_else(not_found)?;
    let project = store::projects::find_by_id(db, args.project_id)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?
        .ok_or_else(not_found)?;
    if !store::projects::is_valid_code(&project.code) {
        return Err(not_found());
    }
    let origin = views::brand::project_origin(&project.brand, &state.site_origin)
        .unwrap_or_else(|| state.site_origin.clone());
    let mut url = Url::parse(&origin).map_err(|error| ToolError::Internal(error.to_string()))?;

    let message = match args.target {
        Target::NotationId(id) => {
            let notation = store::notations::find_by_id(db, id)
                .await
                .map_err(|error| ToolError::Database(error.to_string()))?
                .filter(|notation| notation.project_id == project.id)
                .ok_or_else(not_found)?;
            if viewer.is_firm_side() {
                url.set_path(&format!("/app/lawyer/notations/{id}/run"));
                "Sign in to Navigator to open the Notation Run."
            } else {
                if notation.is_counsel_preview() || notation.person_id != actor.person_id {
                    return Err(not_found());
                }
                let workspace = if actor.role == Role::Client {
                    "portal"
                } else {
                    "app"
                };
                url.set_path(&format!(
                    "/{workspace}/projects/{}/intake/{id}",
                    project.code
                ));
                "Sign in to Navigator to continue your Notation."
            }
        }
        Target::TemplateCode(code) => {
            if !viewer.is_firm_side() {
                return Err(not_found());
            }
            let template = store::templates::resolve(db, Some(project.id), code.trim())
                .await
                .map_err(|error| ToolError::Database(error.to_string()))?
                .filter(|template| template.asset_id.is_some())
                .ok_or_else(not_found)?;
            url.set_path(&format!("/app/projects/{}/notations/new", project.code));
            url.query_pairs_mut()
                .append_pair("template_code", &template.code);
            "Sign in to Navigator to review the Template and start the Notation."
        }
    };
    Ok(json!({
        "content": [{"type": "text", "text": format!("{message} {url}")}],
        "structuredContent": {"url": url.as_str()}
    }))
}
