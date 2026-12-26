//! Read-only HTTP endpoint for per-Project client email plans.
//!
//! Resolves the signed-in lawyer's readable Projects, loads read-only Project
//! facts from PostgreSQL via `store::mail_plan`, resolves Brand CC and portal
//! links through `views::brand`, and evaluates readiness in `model::mail_plan`.
//! Never creates, modifies, or sends mail.

use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::json;
use store::mail_plan::{
    evaluate_plan, load_project_inputs, ClientEmailPlanRequest, ProjectEmailPlanInput,
};
use views::brand::{project_portal_href, BrandKey, DEFAULT_BRANDING};

use super::{ApiError, ApiState, LawyerSession};

pub(super) async fn plan(
    State(state): State<ApiState>,
    lawyer: LawyerSession,
    headers: HeaderMap,
    Json(input): Json<ClientEmailPlanRequest>,
) -> Result<Response, ApiError> {
    if input.template.trim().is_empty() {
        return Ok((
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "template is required" })),
        )
            .into_response());
    }
    let projects = crate::client_portal::access()
        .visible_projects(&state.application_store, lawyer.0.person_id, lawyer.0.role)
        .await
        .map_err(ApiError::Db)?;
    let pg = state
        .application_store
        .postgres()
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    let authority = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok());
    let mut inputs = load_project_inputs(&pg, &projects, |brand, code| {
        resolve_brand(brand, code, authority)
    })
    .await
    .map_err(|error| ApiError::Db(error.to_string()))?;
    for project in &mut inputs {
        load_client_page_facts(&state, project).await?;
    }
    let plan = evaluate_plan(
        &input.template,
        &inputs,
        input.drafts_checked,
        &input.existing_draft_projects,
        &input.existing_draft_recipients,
    );
    Ok((StatusCode::OK, Json(plan)).into_response())
}

async fn load_client_page_facts(
    state: &ApiState,
    project: &mut ProjectEmailPlanInput,
) -> Result<(), ApiError> {
    let db = &state.application_store;
    let Some(client) = &project.recipient else {
        return Ok(());
    };
    let Some(person) = store::persons::find_by_id(db, client.person_id).await? else {
        return Ok(());
    };
    project.client_page_available =
        crate::project_portal_api::client_can_open(db, person.id, person.role, project.project_id)
            .await?;
    if !project.client_page_available {
        project.signed_letter_visible = false;
        project.signed_letter_name = None;
        project.visible_documents.clear();
        return Ok(());
    }
    // A letter signed through a Notation shows on the client page without a filed document.
    if !project.signed_letter_visible {
        project.signed_letter_visible =
            webapp::portal_project_detail::client_signed_engagement_visible(
                db,
                state.storage.as_ref(),
                project.project_id,
                person.id,
            )
            .await
            .map_err(ApiError::Db)?;
    }
    Ok(())
}

fn resolve_brand(
    brand: &str,
    code: &str,
    authority: Option<&str>,
) -> (Option<String>, Option<String>) {
    let brand_cc = BrandKey::parse(brand).map(|key| {
        key.resolve_branding(&DEFAULT_BRANDING)
            .firm_email
            .to_string()
    });
    let portal_link = project_portal_href(brand, code, authority);
    (brand_cc, portal_link)
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::mail_plan::{ClientEmailHoldReason, ClientEmailReadiness, ClientEmailRecipient};
    use uuid::Uuid;

    #[test]
    fn resolve_brand_returns_brand_contact_cc_and_portal_link() {
        let (cc, link) = resolve_brand("neon", "syn-ready", Some("www.neonlaw.com"));
        assert_eq!(cc.as_deref(), Some("contact@neonlaw.com"));
        assert_eq!(
            link.as_deref(),
            Some("https://www.neonlaw.com/portal/projects/syn-ready")
        );

        let (unknown_cc, unknown_link) =
            resolve_brand("unknown-brand", "syn-unknown", Some("www.neonlaw.com"));
        assert_eq!(unknown_cc, None);
        assert_eq!(unknown_link, None);

        let (no_host_cc, no_host_link) = resolve_brand("neon", "syn-no-host", None);
        assert_eq!(no_host_cc.as_deref(), Some("contact@neonlaw.com"));
        assert_eq!(no_host_link, None);

        let make_input = |code: &str, brand: &str, cc: Option<String>, link: Option<String>| {
            ProjectEmailPlanInput {
                project_id: Uuid::new_v4(),
                project_code: code.into(),
                project_name: format!("Matter {code}"),
                project_status: "open".into(),
                brand: brand.into(),
                brand_cc: cc,
                portal_link: link,
                closure_reason: None,
                recipient: Some(ClientEmailRecipient {
                    person_id: Uuid::new_v4(),
                    name: format!("Client {code}"),
                    email: format!("{code}@client.test"),
                }),
                client_page_available: true,
                signed_letter_visible: true,
                signed_letter_name: Some("2026.12.01_engagement-letter_signed.pdf".into()),
                visible_documents: vec!["2026.12.01_engagement-letter_signed.pdf".into()],
                do_not_email: false,
            }
        };
        let plan = evaluate_plan(
            "client-update",
            &[
                make_input("syn-unknown", "unknown-brand", unknown_cc, unknown_link),
                make_input("syn-no-host", "neon", no_host_cc, no_host_link),
            ],
            true,
            &[],
            &[],
        );
        assert_eq!(
            plan.rows[0].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![ClientEmailHoldReason::MissingPortalLink]
            }
        );
        assert_eq!(
            plan.rows[1].readiness,
            ClientEmailReadiness::Held {
                reasons: vec![
                    ClientEmailHoldReason::MissingBrandCc,
                    ClientEmailHoldReason::MissingPortalLink,
                ]
            }
        );
    }
}
