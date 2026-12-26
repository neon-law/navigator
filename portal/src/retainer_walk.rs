//! Stepwise retainer flow: create a Notation, walk the
//! questionnaire one question per request, then hand off to the
//! post-intake workflow.
//!
//! Routes:
//!
//! - `GET /app/lawyer/retainers/new` — the small "start a walk" form
//!   (template code + client email).
//! - `POST /app/lawyer/retainers/new` — find-or-insert the Person,
//!   immediately commit the Project + role + Notation, redirect to
//!   `/app/lawyer/notations/:id/step`.
//! - `GET /app/lawyer/notations/:id/step` — render the current
//!   question (read from the journal + spec) or redirect to lawyer
//!   review when the questionnaire reaches END.
//! - `POST /app/lawyer/notations/:id/step` — write the respondent's
//!   answer (`answers` row + journal entry), signal the runtime,
//!   and either redirect for the next question or — on END —
//!   drive the post-intake workflow.

use base64::prelude::{Engine as _, BASE64_STANDARD};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use serde::Deserialize;

use crate::admin::AdminState;
use crate::session::SessionData;
use crate::signature_flow::{
    document_pdf_ready, send_notation_for_signature, SendFlowContext, SendMode,
};
use store::notations::document_pdf_storage_key;
use workflows::{
    notation_session, MachineKind, NextStep, NotationSessionError, SignalContext,
    StateMachineRuntime, StateName,
};

/// The Person a lawyer-driven workflow transition is attributed to: the
/// authenticated session Person, else the seeded firm principal
/// (`default_firm_dri`) — a real Person, never the notation's client and
/// never a sentinel. `None` only when the DB has no firm principal seeded
/// (an unseeded dev DB); the caller then signals context-less and the
/// store layer flags the missing actor.
pub(crate) async fn resolve_lawyer_actor(
    application_store: &store::application_store::ApplicationStore,
    session: Option<&SessionData>,
) -> Option<Uuid> {
    if let Some(id) = session.and_then(|s| s.person_id) {
        return Some(id);
    }
    // No session-linked Person. In production this is unreachable: every
    // `/app/lawyer/*` route is gated on an authenticated, DB-linked lawyer Person
    // (the `persons.role` authz tier), so a real lawyer action always carries
    // its own `person_id`. Only the local dev auth-bypass (a session with no
    // linked Person) reaches here. Fall back to the seeded firm principal —
    // the same `default_firm_dri` convention the matter-open/self-serve
    // paths use for the lawyer DRI — so the transition is attributed
    // firm-side, never to the notation's client. Warn so the substitution is
    // never silent.
    let firm_dri = store::persons::default_firm_dri(application_store)
        .await
        .ok()
        .flatten();
    tracing::warn!(
        fallback_actor = ?firm_dri,
        "no session-linked Person for a lawyer workflow drive; attributing to \
         the firm principal (local dev auth-bypass) — a real lawyer session \
         records its own Person",
    );
    firm_dri
}

/// Fire a workflow-machine signal, attributing it to `actor` when one is
/// known. Every lawyer-driven transition (`intake_submitted`, the
/// `*_rendered` edge, `approved`, `pdf_persisted`, `close_requested`,
/// `signed`) MUST carry the authenticated actor so the `notation_events`
/// journal records who acted — the notation's client must never be
/// attributed a lawyer action by fallback (issue #252). A `None` actor (an
/// unseeded dev DB with no resolvable firm principal) degrades to a
/// context-less signal, which `store::entity::notation_event` flags.
pub(crate) async fn signal_workflow(
    runtime: &dyn StateMachineRuntime,
    notation_id: Uuid,
    condition: &str,
    payload: Option<&str>,
    actor: Option<Uuid>,
) -> Result<StateName, workflows::WorkflowRuntimeError> {
    match actor {
        Some(acting_person_id) => {
            runtime
                .signal_with_context(
                    MachineKind::Workflow,
                    notation_id,
                    condition,
                    payload,
                    SignalContext { acting_person_id },
                )
                .await
        }
        None => {
            runtime
                .signal(MachineKind::Workflow, notation_id, condition, payload)
                .await
        }
    }
}

/// POST body for `/app/lawyer/retainers/new`. Two fields — everything
/// else the walker collects.
#[derive(Debug, Clone, Deserialize)]
pub struct StartWalkBody {
    pub client_email: String,
    pub retainer_template_code: String,
}

/// Refuse a start: redirect back to the Dioxus form (post/redirect/get) with the
/// reason as `?error=` and the submitted values echoed, so nothing is retyped.
///
/// The form used to re-render inline from this `POST`. It now renders through
/// Dioxus at `GET /app/lawyer/retainers/new`, which reads exactly these three query
/// parameters back (#956 Phase 4).
fn refuse_start(body: &StartWalkBody, error: &str) -> Response {
    let mut query = String::new();
    crate::admin::push_query(&mut query, "error", error);
    crate::admin::push_query(&mut query, "client_email", body.client_email.trim());
    crate::admin::push_query(
        &mut query,
        "retainer_template_code",
        body.retainer_template_code.trim(),
    );
    Redirect::to(&format!("/app/lawyer/retainers/new?{query}")).into_response()
}

/// Remove a pending self-serve intake when the open will not complete.
/// There is no ambient transaction to roll back, so callers compensate
/// explicitly before they return an error or refusal after creating the
/// Project.
async fn discard_pending_intake_project(
    application_store: &store::application_store::ApplicationStore,
    project_id: Uuid,
    withdraw_admission: bool,
) -> Result<(), String> {
    let roles = store::projects::participations_for_project(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let client_person_ids: Vec<Uuid> = roles
        .iter()
        .filter(|role| role.participation == "client")
        .map(|role| role.person_id)
        .collect();
    for role in roles {
        store::projects::remove_participation(application_store, role.id)
            .await
            .map_err(|error| error.to_string())?;
    }
    if withdraw_admission {
        for person_id in client_person_ids {
            if store::projects::participations_for_person(application_store, person_id)
                .await
                .map_err(|error| error.to_string())?
                .is_empty()
            {
                store::persons::set_admitted(application_store, person_id, false)
                    .await
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    // `link_retainer_rows` may have already opened the retainer Notation
    // before this abort — never shown to the client, never walked. The
    // project-delete guard below refuses to remove a project any real
    // notation still references, so this request's own aborted one must
    // go first, via the one narrow exception documented on
    // `store::notations::delete_uncommitted`.
    for notation in store::notations::list_by_project(application_store, project_id)
        .await
        .map_err(|error| error.to_string())?
    {
        store::notations::delete_uncommitted(application_store, notation.id)
            .await
            .map_err(|error| error.to_string())?;
    }
    store::projects::delete_project(application_store, project_id)
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The client identity used while opening an intake matter.
pub(crate) enum IntakeClient<'a> {
    ByEmail {
        email: &'a str,
        name: Option<&'a str>,
    },
    Existing(Uuid),
}

/// The rows and project created by one intake opening.
pub(crate) struct OpenedIntakeMatter {
    pub project: store::projects::Project,
    pub rows: RetainerRows,
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum OpenIntakeError {
    BrandNotWorn,
    Conflict,
    Internal,
}

/// Open a new intake matter through the shared immediate-commit write path.
/// The caller chooses whether compensation also withdraws a newly admitted
/// client, which is safe for an email-created lawyer walk but not for an
/// already signed-in client who is opening their own matter.
#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub(crate) async fn open_intake_matter(
    application_store: &store::application_store::ApplicationStore,
    template_row: &store::templates::Template,
    questionnaire_snapshot: notation_session::PreparedIntakeSnapshot,
    client: IntakeClient<'_>,
    lawyer_dri_id: Uuid,
    brand: views::brand::BrandKey,
    status: &str,
    withdraw_admission: bool,
) -> Result<OpenedIntakeMatter, OpenIntakeError> {
    let (client_email, client_name, existing_person_id) = match client {
        IntakeClient::ByEmail { email, name } => (email.to_string(), name, None),
        IntakeClient::Existing(person_id) => {
            let person = match store::persons::find_by_id(application_store, person_id).await {
                Ok(Some(person)) => person,
                Ok(None) => {
                    tracing::error!(%person_id, "open_intake_matter: client person missing");
                    return Err(OpenIntakeError::Internal);
                }
                Err(error) => {
                    tracing::error!(error = %error, %person_id, "open_intake_matter: client lookup failed");
                    return Err(OpenIntakeError::Internal);
                }
            };
            (person.email, None, Some(person_id))
        }
    };
    let firm_id = match store::firms::firm_id_for_brand_key(application_store, brand.as_str()).await
    {
        Ok(Some(id)) => id,
        Ok(None) => {
            tracing::warn!(
                brand = brand.as_str(),
                "open_intake_matter: brand is not worn"
            );
            return Err(OpenIntakeError::BrandNotWorn);
        }
        Err(error) => {
            tracing::error!(error = %error, brand = brand.as_str(), "open_intake_matter: firm lookup failed");
            return Err(OpenIntakeError::Internal);
        }
    };
    let entity_id = match create_human_entity(application_store, &client_email).await {
        Ok(id) => id,
        Err(error) => {
            tracing::error!(error = %error, "open_intake_matter: human entity create failed");
            return Err(OpenIntakeError::Internal);
        }
    };
    let project = match store::projects::create(
        application_store,
        &store::projects::NewProject {
            code: store::projects::random_code(),
            name: format!("(pending) {client_email}"),
            status: status.to_string(),
            brand: brand.as_str().to_string(),
            entity_id,
            firm_id: Some(firm_id),
            ..Default::default()
        },
    )
    .await
    {
        Ok(project) => project,
        Err(error) => {
            tracing::error!(error = %error, "open_intake_matter: project insert failed");
            return Err(OpenIntakeError::Internal);
        }
    };
    let project_id = project.id;
    let rows = match existing_person_id {
        Some(person_id) => {
            attach_retainer_rows(
                application_store,
                template_row.id,
                project_id,
                person_id,
                store::notations::DELIVERY_EMBEDDED,
                questionnaire_snapshot,
            )
            .await
        }
        None => {
            link_retainer_rows(
                application_store,
                template_row.id,
                project_id,
                &client_email,
                client_name,
                store::notations::DELIVERY_EMBEDDED,
                questionnaire_snapshot,
            )
            .await
        }
    };
    let Ok(rows) = rows else {
        if let Err(error) =
            discard_pending_intake_project(application_store, project_id, withdraw_admission).await
        {
            tracing::error!(
                error = %error,
                %project_id,
                "open_intake_matter: pending project cleanup failed"
            );
        }
        return Err(OpenIntakeError::Internal);
    };
    match store::conflicts::check_new_matter(application_store, firm_id, rows.person_id, entity_id)
        .await
    {
        Ok(report) if report.has_blocking() => {
            tracing::warn!(%project_id, "open_intake_matter: conflict refused");
            if let Err(error) =
                discard_pending_intake_project(application_store, project_id, withdraw_admission)
                    .await
            {
                tracing::error!(
                    error = %error,
                    %project_id,
                    "open_intake_matter: pending project cleanup failed"
                );
                return Err(OpenIntakeError::Internal);
            }
            Err(OpenIntakeError::Conflict)
        }
        Ok(_) => {
            if let Err(error) =
                designate_intake_dris(application_store, project_id, rows.person_id, lawyer_dri_id)
                    .await
            {
                tracing::error!(
                    error = %error,
                    %project_id,
                    "open_intake_matter: DRI designation failed"
                );
                if let Err(cleanup) = discard_pending_intake_project(
                    application_store,
                    project_id,
                    withdraw_admission,
                )
                .await
                {
                    tracing::error!(
                        error = %cleanup,
                        %project_id,
                        "open_intake_matter: pending project cleanup failed"
                    );
                }
                Err(OpenIntakeError::Internal)
            } else {
                Ok(OpenedIntakeMatter { project, rows })
            }
        }
        Err(error) => {
            tracing::error!(
                error = %error,
                %project_id,
                "open_intake_matter: conflict check failed"
            );
            if let Err(cleanup) =
                discard_pending_intake_project(application_store, project_id, withdraw_admission)
                    .await
            {
                tracing::error!(
                    error = %cleanup,
                    %project_id,
                    "open_intake_matter: pending project cleanup failed"
                );
            }
            Err(OpenIntakeError::Internal)
        }
    }
}

async fn designate_intake_dris(
    application_store: &store::application_store::ApplicationStore,
    project_id: Uuid,
    client_person_id: Uuid,
    lawyer_dri_id: Uuid,
) -> Result<(), store::projects::ProjectStoreError> {
    store::projects::designate_dri(
        application_store,
        project_id,
        client_person_id,
        store::projects::DriSide::Client,
    )
    .await?;
    store::projects::designate_dri(
        application_store,
        project_id,
        lawyer_dri_id,
        store::projects::DriSide::Lawyer,
    )
    .await
}

/// POST /app/lawyer/retainers/new — the existing lawyer-driven adapter.
pub async fn start_post(
    State(state): State<AdminState>,
    session: Option<Extension<SessionData>>,
    Form(body): Form<StartWalkBody>,
) -> Response {
    let client_email = body.client_email.trim();
    let code = body.retainer_template_code.trim();
    if !client_email.contains('@') {
        return refuse_start(&body, "client email must contain an @");
    }
    if code.is_empty() {
        return refuse_start(&body, "choose an onboarding template");
    }
    let brand = views::brand::brand_key();
    let firm_id =
        match store::firms::firm_id_for_brand_key(&state.application_store, brand.as_str()).await {
            Ok(Some(firm_id)) => firm_id,
            Ok(None) => return refuse_start(&body, "this brand is not worn by a firm"),
            Err(error) => {
                tracing::error!(error = %error, "start_post: firm lookup for brand failed");
                return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
            }
        };
    // The Firm's own Library version of the code wins over the shared one;
    // another Firm's Library is never consulted.
    let template_row =
        match store::templates::resolve_for_firm(&state.application_store, firm_id, code).await {
            Ok(Some(template)) => template,
            Ok(None) => return refuse_start(&body, "that onboarding template was not found"),
            Err(error) => {
                tracing::error!(error = %error, "start_post: template lookup failed");
                return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
            }
        };
    let questionnaire_snapshot = match notation_session::prepare_intake_snapshot(
        &state.application_store,
        Some(&state.storage),
        &template_row,
    )
    .await
    {
        Ok(snapshot) => snapshot,
        Err(error) => {
            tracing::error!(error = %error, "start_post: questionnaire snapshot failed");
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
        }
    };
    let lawyer_dri_id = if let Some(id) = session.as_deref().and_then(|s| s.person_id) {
        id
    } else if let Ok(Some(id)) = store::persons::default_firm_dri(&state.application_store).await {
        id
    } else {
        tracing::error!("start_post: no lawyer DRI resolvable (unseeded db?)");
        return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
    };
    match open_intake_matter(
        &state.application_store,
        &template_row,
        questionnaire_snapshot,
        IntakeClient::ByEmail {
            email: client_email,
            name: None,
        },
        lawyer_dri_id,
        brand,
        "open",
        true,
    )
    .await
    {
        Ok(opened) => Redirect::to(&format!(
            "/app/lawyer/notations/{}/step",
            opened.rows.notation_id
        ))
        .into_response(),
        Err(OpenIntakeError::Conflict) => refuse_start(
            &body,
            "We're unable to start this intake online. Please contact our office to proceed.",
        ),
        Err(OpenIntakeError::BrandNotWorn) => {
            refuse_start(&body, "this brand is not worn by a firm")
        }
        Err(OpenIntakeError::Internal) => {
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

/// The client Person + Notation a retainer-type matter hangs off of,
/// created by [`link_retainer_rows`].
pub(crate) struct RetainerRows {
    pub person_id: Uuid,
    pub notation_id: Uuid,
}

/// Create a fresh `Human` entity for a solo natural person, returning its
/// id. Used by the self-serve intake walk, which (unlike the admin
/// matter-open) has no lawyer to pick a pre-existing entity.
/// Find-or-creates the `Human` entity type and a jurisdiction so a
/// self-serve intake never fails on missing reference data (the
/// canonical seed normally supplies both; this is the fallback).
async fn create_human_entity(
    application_store: &store::application_store::ApplicationStore,
    label: &str,
) -> anyhow::Result<Uuid> {
    // Every table this touches is Surreal-resident since ENG-120, so
    // nothing here runs inside the caller's write — which
    // it never did for the reference tables anyway.
    let type_id = store::entity_types::find_or_create(application_store, "Human")
        .await?
        .id;
    let jurisdiction_id = store::jurisdictions::find_or_create(
        application_store,
        &store::jurisdictions::NewJurisdiction::new("United States", "US", "country"),
    )
    .await?
    .id;
    Ok(store::entities::create(
        application_store,
        &store::entities::NewEntity {
            name: label.to_string(),
            entity_type_id: type_id,
            jurisdiction_id,
            phone: None,
            url: None,
            accounting_contact_id: None,
            // A solo client's `Human` entity is never the firm anchor.
            firm_anchor_key: None,
        },
    )
    .await?
    .id)
}

/// Find-or-create the client Person by `client_email` (role `client`),
/// attach a `client` participation role to `project_id`, and create the
/// retainer Notation bound to `template_id` at `BEGIN` with the given
/// `delivery`.
///
/// The one code path for "hang a retainer on a matter," shared by the
/// standalone retainer walk ([`start_post`]) and the matter-open form
/// (`crate::admin::projects_create_lawyer_only`). The caller owns project
/// creation: the walk inserts a pending project, the matter-open form
/// has already inserted the real one. A conflict short-circuits to the
/// walk's status responses, returned as the `Err` so the caller can
/// `return` it and undo what this call already committed (see
/// `discard_pending_intake_project`).
#[allow(clippy::too_many_arguments)] // + the Surreal handle (#1093; ENG-19)
pub(crate) async fn link_retainer_rows(
    application_store: &store::application_store::ApplicationStore,
    template_id: Uuid,
    project_id: Uuid,
    client_email: &str,
    client_name: Option<&str>,
    delivery: &str,
    questionnaire_snapshot: notation_session::PreparedIntakeSnapshot,
) -> Result<RetainerRows, Response> {
    // A new client takes the name from the form when given (the
    // matter-open signer field), else the email as a stand-in — the walk
    // asks for the name later in the questionnaire. An existing client
    // keeps the name they already have.
    //
    // `find_or_create` rather than look-then-create: two lawyers opening a
    // matter for the same new client at once would otherwise leave the
    // slower one holding a unique-index violation, and there is no honest
    // way to report that. It is not "this email belongs to someone else"
    // — it is the very person being onboarded, created a moment ago.
    let name = client_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(client_email);
    let person_id = match store::persons::find_or_create(
        application_store,
        &store::persons::NewPerson::with_role(name, client_email, store::persons::Role::Client),
    )
    .await
    {
        Ok(person) => person.id,
        Err(e) => {
            tracing::error!(error = %e, "link_retainer_rows: person lookup failed");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response());
        }
    };

    attach_retainer_rows(
        application_store,
        template_id,
        project_id,
        person_id,
        delivery,
        questionnaire_snapshot,
    )
    .await
}

/// Attach an already-resolved client Person to a project and create its
/// retainer Notation. This is the path the signed-in service door uses.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn attach_retainer_rows(
    application_store: &store::application_store::ApplicationStore,
    template_id: Uuid,
    project_id: Uuid,
    person_id: Uuid,
    delivery: &str,
    questionnaire_snapshot: notation_session::PreparedIntakeSnapshot,
) -> Result<RetainerRows, Response> {
    if let Err(error) =
        store::projects::add_participation(application_store, project_id, person_id, "client").await
    {
        tracing::error!(error = %error, "attach_retainer_rows: role insert failed");
        return Err((StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response());
    }
    let snapshot = questionnaire_snapshot
        .bind_client(application_store, person_id)
        .await
        .map_err(|error| {
            tracing::error!(%error, "attach_retainer_rows: client DRI snapshot failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        })?;
    let new_notation =
        store::notations::NewNotation::new(template_id, person_id, project_id, StateName::BEGIN)
            .with_delivery(delivery)
            .with_questionnaire_snapshot(snapshot);
    let notation_id = match store::notations::create(application_store, &new_notation).await {
        Ok(n) => n.id,
        Err(e) => {
            tracing::error!(error = %e, "attach_retainer_rows: notation insert failed");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response());
        }
    };

    Ok(RetainerRows {
        person_id,
        notation_id,
    })
}

/// Template code for the firm-signed matter-close letter.
const CLOSING_TEMPLATE_CODE: &str = "offboarding__letter";

/// Why opening a matter's closing-letter notation failed. Shared by the lawyer
/// `/app/projects/{project_code}/close` form and the `/app/api/projects/{id}/close` door
/// so both adapters agree on the same refusals.
#[derive(Debug)]
pub enum CloseMatterError {
    /// No matter with that id.
    MatterNotFound,
    /// The `offboarding__letter` template is not seeded for this deployment.
    ClosingTemplateMissing,
    /// The matter has no client participant to address the letter to.
    NoClient,
    /// A read or write against the store failed.
    Db(String),
}

impl std::fmt::Display for CloseMatterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MatterNotFound => write!(f, "matter not found"),
            Self::ClosingTemplateMissing => {
                write!(f, "the offboarding__letter template is not seeded")
            }
            Self::NoClient => write!(
                f,
                "this matter has no client to address the closing letter to"
            ),
            Self::Db(e) => write!(f, "database: {e}"),
        }
    }
}

impl std::error::Error for CloseMatterError {}

/// Open the firm-signed closing-letter notation on an existing matter, returning
/// the new notation's id. The one command behind both the lawyer close form and
/// the REST close door: it creates only the `offboarding__letter` Notation — bound
/// to the matter and addressed to the matter's client. The status flip to
/// `closed` is the close workflow's job when the walk completes (see
/// `workflows-service`), not this command's; this only starts the walk.
pub async fn open_closing_notation(
    application_store: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    project_id: Uuid,
) -> Result<Uuid, CloseMatterError> {
    let project_row = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|e| CloseMatterError::Db(e.to_string()))?
        .ok_or(CloseMatterError::MatterNotFound)?;
    let template_row =
        store::templates::resolve(application_store, Some(project_id), CLOSING_TEMPLATE_CODE)
            .await
            .map_err(|e| CloseMatterError::Db(e.to_string()))?
            .ok_or(CloseMatterError::ClosingTemplateMissing)?;
    let questionnaire_snapshot = notation_session::questionnaire_snapshot_for_template(
        application_store,
        Some(storage),
        &template_row,
    )
    .await
    .map_err(|e| CloseMatterError::Db(e.to_string()))?;
    // The matter's client is the closing letter's respondent.
    let client_role = store::projects::participations_for_project(application_store, project_id)
        .await
        .map_err(|e| CloseMatterError::Db(e.to_string()))?
        .into_iter()
        .find(|role| role.participation == "client")
        .ok_or(CloseMatterError::NoClient)?;
    let notation = store::notations::create(
        application_store,
        &store::notations::NewNotation::new(
            template_row.id,
            client_role.person_id,
            project_id,
            StateName::BEGIN,
        )
        .with_entity(project_row.entity_id)
        .with_questionnaire_snapshot(questionnaire_snapshot),
    )
    .await
    .map_err(|e| CloseMatterError::Db(e.to_string()))?;
    Ok(notation.id)
}

/// POST `/app/projects/{project_code}/close` — open the closing-letter walk for an existing
/// matter, then redirect into the generic walker. A thin adapter over
/// [`open_closing_notation`], which the REST close door shares.
pub async fn close_matter_post(
    State(state): State<AdminState>,
    AxumPath(project_code): AxumPath<String>,
) -> Response {
    let Some(project_id) =
        store::projects::id_for_code(&state.application_store, &project_code).await
    else {
        return (StatusCode::NOT_FOUND, "matter not found").into_response();
    };
    match open_closing_notation(&state.application_store, &state.storage, project_id).await {
        Ok(notation_id) => {
            Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step")).into_response()
        }
        Err(CloseMatterError::MatterNotFound) => {
            (StatusCode::NOT_FOUND, "matter not found").into_response()
        }
        Err(CloseMatterError::NoClient) => (
            StatusCode::CONFLICT,
            "this matter has no client to address the closing letter to",
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, %project_id, "close_matter_post: failed to open closing notation");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

/// POST `/app/lawyer/notations/:id/send-intake` — hand the matter's
/// client their self-serve intake link.
///
/// The client signs into the portal and answers the client-facing
/// questions on this notation themselves (see [`crate::intake`]) — the
/// demand-side mirror of this admin walker. There is no second token
/// scheme: the link is gated by the same cookie-session + project ACL as
/// every other `/app/*` page, so this handler just ensures the client
/// carries a participation row for the matter (idempotent) and emails the
/// URL.
/// Typed failure of [`send_intake`].
#[derive(Debug, thiserror::Error)]
pub enum SendIntakeError {
    #[error("notation {0} not found")]
    NotationNotFound(Uuid),
    #[error("notation {0} has no client person")]
    NoClient(Uuid),
    #[error("database: {0}")]
    Db(String),
    #[error("person directory: {0}")]
    Person(#[from] store::persons::PersonError),
    #[error("notation: {0}")]
    Notation(#[from] store::notations::NotationError),
}

impl From<String> for SendIntakeError {
    fn from(message: String) -> Self {
        Self::Db(message)
    }
}

/// Hand the notation's client their self-serve intake magic link by email.
/// Shared by the lawyer form ([`send_intake_post`]) and the REST door
/// (`POST /app/api/notations/{id}/intake`). It ensures the client participates in
/// the matter (the link's backing), then dispatches the email. Email delivery
/// is best-effort: a send failure is logged, not surfaced — the link is
/// idempotent and can be re-sent — so a captured-but-undelivered email never
/// fails the command. Returns the recipient address.
pub(crate) async fn send_intake(
    application_store: &store::application_store::ApplicationStore,
    email: &dyn crate::email::EmailService,
    notation_id: Uuid,
) -> Result<String, SendIntakeError> {
    let notation_row = store::notations::find_by_id(application_store, notation_id)
        .await?
        .filter(|row| row.state != store::notations::RETIRED && !row.is_counsel_preview())
        .ok_or(SendIntakeError::NotationNotFound(notation_id))?;
    let client = store::persons::find_by_id(application_store, notation_row.person_id)
        .await?
        .ok_or(SendIntakeError::NoClient(notation_id))?;
    let project = store::projects::find_by_id(application_store, notation_row.project_id)
        .await
        .map_err(|error| SendIntakeError::Db(error.to_string()))?
        .ok_or_else(|| {
            SendIntakeError::Db(format!("project {} not found", notation_row.project_id))
        })?;

    // Ensure the client can see the matter (they already should from
    // matter-open; this is the find-or-create that backs the magic link).
    let participation = store::projects::participation_for_person(
        application_store,
        client.id,
        notation_row.project_id,
    )
    .await
    .map_err(|error| SendIntakeError::Db(error.to_string()))?;
    if participation.is_none() {
        store::projects::add_participation(
            application_store,
            notation_row.project_id,
            client.id,
            "client",
        )
        .await
        .map_err(|error| SendIntakeError::Db(error.to_string()))?;
    }

    let base_url = workflows::email::base_url_from_env();
    let base_url =
        crate::client_portal::project_origin(&project.brand, &base_url).unwrap_or(base_url);
    let link = format!(
        "{base_url}/portal/projects/{}/intake/{notation_id}",
        project.code
    );
    let body = format!(
        "Your legal team has started your paperwork and needs you to confirm a few \
         details. Open your secure intake here and finish your part:\n\n{link}\n\n\
         Your answers save as you go, so you can stop and pick up where you left off. \
         Nothing is sent for signature until an attorney has reviewed it."
    );
    let html = workflows::email::render_email_html(&body, &base_url);
    let mut msg = crate::email::OutboundEmail::new(
        client.email.clone(),
        "Finish your Neon Law Navigator intake",
        body,
    )
    .with_html(html)
    .with_person(client.id.to_string());
    msg.from = views::brand::request_sender_email();
    // `person_id`, never the address: an email identifies a client, and
    // telemetry leaves the firm's trust boundary (`telemetry/src/lib.rs`).
    // The id answers "which intake failed" just as well.
    if let Err(e) = email.send(msg).await {
        tracing::warn!(error = %e, %notation_id, person_id = %client.id, "send_intake: email send failed");
    } else {
        tracing::info!(%notation_id, person_id = %client.id, "send_intake: intake link sent");
    }

    Ok(client.email)
}

pub async fn send_intake_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
) -> Response {
    match send_intake(&state.application_store, state.email.as_ref(), notation_id).await {
        Ok(_) => Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step")).into_response(),
        Err(SendIntakeError::NotationNotFound(_)) => {
            (StatusCode::NOT_FOUND, "notation not found").into_response()
        }
        Err(SendIntakeError::NoClient(_)) => {
            (StatusCode::CONFLICT, "notation has no client").into_response()
        }
        Err(SendIntakeError::Person(e)) => {
            tracing::error!(error = %e, "send_intake: person directory failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
        Err(SendIntakeError::Db(e)) => {
            tracing::error!(error = %e, %notation_id, "send_intake failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
        Err(SendIntakeError::Notation(e)) => {
            tracing::error!(error = %e, %notation_id, "send_intake failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

/// The latest stored answer for a `(notation, state, respondent)` — the walk's
/// pre-fill. Keyed on the full `state_name`, not just `question_id`: several
/// states share one registry question (the four retainer fields are all
/// `custom_text`), so keying on the question alone would bleed one field's
/// answer into another. Surfaces a batch-coverage proposal (`source =
/// extracted`) the same way, so the walk can offer it as a default to confirm.
/// A Project Answer from another Notation on this Project fills the same
/// slot when this Notation has no row yet.
async fn prior_for_walk(
    application_store: &store::application_store::ApplicationStore,
    notation_id: Uuid,
    question_id: Uuid,
    state_name: &str,
    person_id: Uuid,
) -> Option<store::answers::WalkPrior> {
    store::answers::prior_for_walk(
        application_store,
        question_id,
        state_name,
        person_id,
        notation_id,
    )
    .await
    .ok()
    .flatten()
}

async fn person_choices(
    state: &AdminState,
    answer_type: &str,
    notation_id: Uuid,
) -> Vec<webapp::components::PersonChoice> {
    crate::intake::reference_candidates(&state.application_store, answer_type, notation_id)
        .await
        .unwrap_or_else(|e| {
            tracing::error!(error = %e, %notation_id, "walker: reference_candidates failed");
            Vec::new()
        })
        .into_iter()
        .map(|c| webapp::components::PersonChoice::new(c.id.to_string(), c.name, c.email))
        .collect()
}

/// Resolve the current walker step for `GET /app/lawyer/notations/:id/step`, in the
/// wasm-safe shape the Dioxus page renders (#956 Phase 4).
///
/// The Dioxus route's pre-layer calls this and either injects the result or
/// returns the `Response` this hands back instead of rendering:
///
/// - `?format=json` — the narrow machine surface the site intake flow
///   CLI walks. HTML scraping is brittle, so it stays a branch on this path.
/// - the questionnaire is complete — a redirect to
///   `/app/lawyer/notations/:id/review`.
/// - the notation is gone — a `404`; a runtime failure — a `500`.
pub(crate) async fn resolve_walker_step(
    state: &AdminState,
    notation_id: Uuid,
    format: Option<&str>,
) -> Result<webapp::walker_step::WalkerStepData, Response> {
    // The runtime — not the journal — is the source of truth for
    // state; the worker writes `notation_events` rows in a durable DBOS
    // step as a projection (see `docs/glossary/durable-execution.md`).
    // `notation_session::current_step` reads from the runtime and resolves the
    // question row in one call.
    let step = notation_session::current_step(
        &state.application_store,
        state.questionnaire_runtime.as_ref(),
        Some(&state.storage),
        notation_id,
    )
    .await;
    if format == Some("json") {
        return Err(step_json(state, notation_id, step).await);
    }
    let question = match step {
        Ok(NextStep::NeedsAnswer { question }) => question,
        Ok(NextStep::QuestionnaireComplete) => {
            return Err(back_to_review(notation_id));
        }
        Err(NotationSessionError::NotationNotFound(_)) => {
            return Err((StatusCode::NOT_FOUND, "notation not found").into_response());
        }
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "walker: current_step failed");
            return Err((StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response());
        }
    };

    // Resolve the notation's bound template once. The walker is generic over any
    // notation, so both the prior-answer lookup (needs person_id) and the chrome
    // (title + progress total) must follow the actual template — not assume the
    // retainer.
    let notation_row = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten();
    let person_id = notation_row
        .as_ref()
        .map_or_else(Uuid::nil, |n| n.person_id);
    let template_row = match notation_row.as_ref() {
        Some(n) => store::templates::find_by_id(&state.application_store, n.template_id)
            .await
            .ok()
            .flatten(),
        None => None,
    };

    // Pre-fill any prior answer for this (state, person) pair so navigating back
    // re-displays without mutating durable state. A Project Answer from another
    // Notation on this Project is the confirm default when this Notation has none.
    let prior = prior_for_walk(
        &state.application_store,
        notation_id,
        question.id,
        &question.code,
        person_id,
    )
    .await;
    let prior_answer = prior
        .as_ref()
        .map(|a| store::answers::display_value(&a.answer.value))
        .unwrap_or_default();
    let reused_from_notation = prior.and_then(|a| a.source_notation);

    // The chrome names the actual template (e.g. "Retainer Agreement",
    // "Closing Letter") rather than hard-coding the retainer.
    let flow_label = template_row
        .as_ref()
        .map_or("Retainer intake", |t| t.title.as_str())
        .to_string();
    let current_state = StateMachineRuntime::current_state(
        state.questionnaire_runtime.as_ref(),
        MachineKind::Questionnaire,
        notation_id,
    )
    .await
    .unwrap_or_else(StateName::begin);
    let (position, total, chain) = walker_progress(state, notation_id, &current_state).await;
    let steps = step_metas(&chain);
    tracing::info!(
        %notation_id,
        rendered_question = %question.code,
        current_state = %current_state.as_str(),
        progress_current = position,
        progress_total = total,
        "walker: rendering question",
    );

    let country_options =
        crate::intake::jurisdiction_option_names(&state.application_store, &question.answer_type)
            .await;
    let choices = question
        .choices
        .into_iter()
        .map(|c| (c.value, c.label))
        .collect();
    // The read-only display tolerates a candidate-lookup failure; submission
    // remains loud through `resolve_reference_answer`.
    let person_candidates = person_choices(state, &question.answer_type, notation_id).await;
    Ok(webapp::walker_step::WalkerStepData {
        notation_id: notation_id.to_string(),
        flow_label,
        question_code: question.code,
        question_prompt: question.prompt,
        answer_type: question.answer_type,
        help_text: question.help_text,
        prior_answer,
        reused_from_notation,
        country_options,
        choices,
        person_candidates,
        steps,
        position,
        total,
        can_go_back: position > 1,
    })
}

/// Render the current questionnaire step as the JSON body the `navigator
/// site intake flow walks: either the next question (code,
/// prompt, `answer_type`, any `radio` choices, and — for a record/reference
/// question — the DB-backed `candidates` the CLI numbers into a pick-list)
/// or `complete: true` once the machine reaches END. A `people_list`
/// question's `choices` and `candidates` are both empty — the CLI assembles
/// its `p{row}_{part}` rows from `--person` flags / interactive prompts, not
/// from a fixed list.
async fn step_json(
    state: &AdminState,
    notation_id: Uuid,
    step: Result<NextStep, NotationSessionError>,
) -> Response {
    match step {
        Ok(NextStep::NeedsAnswer { question }) => {
            let choices: Vec<serde_json::Value> = question
                .choices
                .iter()
                .map(|choice| serde_json::json!({ "value": choice.value, "label": choice.label }))
                .collect();
            // The read-only step display tolerates a candidate-lookup
            // failure — show an empty list rather than failing the whole
            // step; the POST resolver is where a lookup error must be loud.
            let candidates = crate::intake::reference_candidates(
                &state.application_store,
                &question.answer_type,
                notation_id,
            )
            .await
            .unwrap_or_else(|e| {
                tracing::error!(error = %e, %notation_id, "walker: reference_candidates failed");
                Vec::new()
            });
            // Surface any prior answer for this (state, respondent) — including
            // a batch transcript-coverage proposal (`source = extracted`) — so
            // the CLI walk shows it as a default to confirm or edit. The
            // `prior_source` lets the CLI mark a proposal ("from transcript")
            // apart from a previously-typed answer.
            let person_id = store::notations::find_by_id(&state.application_store, notation_id)
                .await
                .ok()
                .flatten()
                .map_or_else(Uuid::nil, |n| n.person_id);
            let prior = prior_for_walk(
                &state.application_store,
                notation_id,
                question.id,
                &question.code,
                person_id,
            )
            .await;
            let prior_answer = prior
                .as_ref()
                .map(|a| store::answers::display_value(&a.answer.value));
            let prior_source = prior.as_ref().map(|a| a.answer.source.clone());
            let reused_from = prior.as_ref().and_then(|a| a.source_notation.clone());
            axum::Json(serde_json::json!({
                "notation_id": notation_id,
                "complete": false,
                "question": {
                    "code": question.code,
                    "prompt": question.prompt,
                    "help_text": question.help_text,
                    "answer_type": question.answer_type,
                    "choices": choices,
                    "candidates": candidates,
                    "prior_answer": prior_answer,
                    "prior_source": prior_source,
                    "reused_from": reused_from,
                },
            }))
            .into_response()
        }
        Ok(NextStep::QuestionnaireComplete) => axum::Json(serde_json::json!({
            "notation_id": notation_id,
            "complete": true,
            "question": serde_json::Value::Null,
        }))
        .into_response(),
        Err(NotationSessionError::NotationNotFound(_)) => {
            (StatusCode::NOT_FOUND, "notation not found").into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "walker: current_step (json) failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

/// POST `/app/lawyer/notations/:id/step` — capture one answer and
/// advance the questionnaire.
///
/// The runtime is the sole writer of `notation_events`: in
/// production, the `workflows-service` DBOS notation workflow journals
/// each transition in an `append-…` step (see
/// `workflows-service::dbos_notation`); in
/// tests, the in-memory runtime records the transition in its own
/// `Vec<WorkflowEvent>`. The shared `notation_session` service
/// does *not* write the journal itself, so a production deploy
/// sees exactly one row per signal and replays don't
/// double-insert.
/// Resolve the question the runtime currently expects an answer for,
/// mapping every non-answerable state to its HTTP response.
async fn expected_question(
    state: &AdminState,
    notation_id: Uuid,
) -> Result<notation_session::QuestionDescriptor, Response> {
    match notation_session::current_step(
        &state.application_store,
        state.questionnaire_runtime.as_ref(),
        Some(&state.storage),
        notation_id,
    )
    .await
    {
        Ok(NextStep::NeedsAnswer { question }) => {
            tracing::info!(%notation_id, code = %question.code, "step_post: current_step → NeedsAnswer");
            Ok(question)
        }
        Ok(NextStep::QuestionnaireComplete) => Err((
            StatusCode::UNPROCESSABLE_ENTITY,
            "questionnaire is already complete",
        )
            .into_response()),
        Err(NotationSessionError::NotationNotFound(_)) => {
            Err((StatusCode::NOT_FOUND, "notation not found").into_response())
        }
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "walker: current_step failed");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response())
        }
    }
}

/// Resolve one scalar step answer to `(value, reference_id)`, or an early
/// response: a `500` when the candidate lookup fails (never a silent
/// no-advance on a transient error), or a redirect back to the same step
/// when a reference pick names no in-scope row. Aggregates (`people_list`)
/// are assembled by the caller, not here.
async fn resolved_scalar_answer(
    state: &AdminState,
    answer_type: &str,
    notation_id: Uuid,
    body: &[(String, String)],
) -> Result<(String, Option<Uuid>), Response> {
    match crate::intake::resolve_reference_answer(
        &state.application_store,
        answer_type,
        notation_id,
        body,
    )
    .await
    {
        Ok(crate::intake::ReferenceResolution::Resolved { value, id }) => Ok((value, id)),
        Ok(crate::intake::ReferenceResolution::Rejected(_)) => {
            Err(Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step")).into_response())
        }
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "walker: resolve_reference_answer failed");
            Err((StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response())
        }
    }
}

pub async fn step_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    session: Option<Extension<SessionData>>,
    // Ordered pairs, not a `BTreeMap`: a `multiple_choice` question posts
    // several same-named `value` fields (one per checked card), and a map
    // can hold only the last of any repeated key.
    Form(pairs): Form<Vec<(String, String)>>,
) -> Response {
    let body: std::collections::BTreeMap<String, String> = pairs.iter().cloned().collect();
    tracing::info!(%notation_id, field_count = body.len(), "step_post: enter");
    // Resolve the matter and its firm-side lens before asking the runtime or
    // accepting any form value. A notation outside the caller's scope is
    // indistinguishable from a missing one so this door does not disclose it.
    let Some(notation) = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten()
    else {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    };
    let acting = resolve_lawyer_actor(&state.application_store, session.as_deref()).await;
    let role = session
        .as_deref()
        .map_or(store::persons::Role::Lawyer, |session| session.role);
    let in_scope = store::access::can_see_project_as_lawyer(
        &state.application_store,
        acting,
        role,
        notation.project_id,
    )
    .await
    .unwrap_or(false);
    if !in_scope {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    }
    if notation.state == StateName::BEGIN {
        if let Some(response) = resume_completed_questionnaire(&state, notation_id, acting).await {
            return response;
        }
    }
    // A rendered form carries the question it was built for. Refuse a stale
    // tab before binding its generic `value` field to a different question.
    // Forms from older clients without this marker retain their existing
    // behavior; all current questionnaire forms include it.
    if let Some(response) =
        stale_question_response(&state, notation_id, body.get("_nav_question_code")).await
    {
        return response;
    }
    if body
        .get("_nav_action")
        .is_some_and(|action| action == "back")
    {
        return questionnaire_back_response(
            &state,
            notation_id,
            acting,
            body.get("_nav_question_code"),
        )
        .await;
    }
    // The admin walker is lawyer entering the answer on the client's
    // behalf: the typist is the logged-in lawyer/admin person, the source
    // is `lawyer`. The respondent stays the notation's bound client.
    let author = notation_session::AnswerAuthor::lawyer(acting);
    // The HTML form submits `value` (or the `people_list` widget's
    // `p{row}_{part}` inputs); ask the service which question the
    // runtime is currently expecting so we can pass the right code —
    // and assemble the right value shape — into `answer_step`.
    let question = match expected_question(&state, notation_id).await {
        Ok(question) => question,
        Err(resp) => return resp,
    };
    // A reference answer must name a seeded row (e.g. a `country`
    // question), and a picker selection posts the chosen row's `id`. The
    // select/pick enforces this in the browser and the CLI; a hand-crafted
    // POST that names no in-scope row just doesn't advance — the redirect
    // re-renders the same step. A record type (`person`/`entity`) may
    // free-type a new row, so it resolves to a value with no id.
    let (value, reference_id) =
        match step_answer_value(&state, notation_id, &question, &body, &pairs).await {
            Ok(answer) => answer,
            Err(response) => return response,
        };

    let next = match notation_session::answer_step_with_reference(
        &state.application_store,
        state.questionnaire_runtime.as_ref(),
        Some(&state.storage),
        notation_id,
        &question.code,
        value.as_str(),
        reference_id,
        author,
    )
    .await
    {
        Ok(n) => n,
        // An off-list choice does not advance the walk: redirect back to the
        // same step, exactly as a reference pick naming no in-scope row
        // does. The radio group cannot produce this, so reaching it means a
        // hand-crafted POST — nothing already answered is lost, because
        // answers are append-only and the walk pointer has not moved.
        Err(NotationSessionError::UndeclaredChoice { state, .. }) => {
            tracing::warn!(
                %notation_id,
                %state,
                "walker: refused an answer naming an undeclared choice"
            );
            return Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step"))
                .into_response();
        }
        Err(e @ NotationSessionError::QuestionMismatch { .. }) => {
            return (StatusCode::CONFLICT, e.to_string()).into_response();
        }
        Err(
            error @ (NotationSessionError::AlreadyComplete
            | NotationSessionError::EntityRoleSigner { .. }),
        ) => {
            return (StatusCode::UNPROCESSABLE_ENTITY, error.to_string()).into_response();
        }
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "walker: answer_step failed");
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("could not file the answer to `{}`: {e}", question.code),
            )
                .into_response();
        }
    };

    finish_questionnaire_step(&state, notation_id, acting, next).await
}

/// Every answer is filed but the notation never left BEGIN: the request that
/// filed the last answer failed before its workflow began. Begin it now; the
/// drive is idempotent, so a retried fill advances exactly once.
async fn resume_completed_questionnaire(
    state: &AdminState,
    notation_id: Uuid,
    acting: Option<Uuid>,
) -> Option<Response> {
    let step = notation_session::current_step(
        &state.application_store,
        state.questionnaire_runtime.as_ref(),
        Some(&state.storage),
        notation_id,
    )
    .await;
    if !matches!(step, Ok(NextStep::QuestionnaireComplete)) {
        return None;
    }
    Some(
        finish_questionnaire_step(state, notation_id, acting, NextStep::QuestionnaireComplete)
            .await,
    )
}

async fn finish_questionnaire_step(
    state: &AdminState,
    notation_id: Uuid,
    acting: Option<Uuid>,
    next: NextStep,
) -> Response {
    match next {
        NextStep::NeedsAnswer { .. } => {
            // Round-trip back to GET so the user sees the next
            // question.
            Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step")).into_response()
        }
        NextStep::QuestionnaireComplete => {
            // The lawyer completing the walk owns every workflow
            // transition it fires (intake, render, approve, close) — attribute
            // them to that session Person, not the notation's client (#252).
            // Which workflow, and how far it runs, is the bound template's
            // business and not this handler's: every door hands a completed
            // questionnaire to the same drive.
            match begin_post_questionnaire_workflow(&render_deps(state), notation_id, acting).await
            {
                Ok(final_state) => {
                    tracing::info!(
                        %notation_id,
                        final_state = %final_state.as_str(),
                        "walker: intake complete",
                    );
                    // A closing letter has just ended the matter and there is
                    // no review to offer. Closing a matter records legal work;
                    // it raises no money, and invoices are drafted separately
                    // where lawyers agree the price and raise the invoice
                    // themselves.
                    if workflows::spec::StateName::end() == final_state {
                        return Redirect::to("/app/lawyer").into_response();
                    }
                    // A lawyer who completed intake themselves lands parked at
                    // `lawyer_review` — offer the same "Request changes" panel
                    // the review page does, so a wrong answer can be flagged
                    // for re-collection without a detour.
                    back_to_review(notation_id)
                }
                Err(e) => {
                    tracing::error!(error = %e, %notation_id, "walker: workflow drive failed");
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!(
                            "every answer is filed, but the notation did not reach \
                             lawyer review: {e}. Retry the fill to resume."
                        ),
                    )
                        .into_response()
                }
            }
        }
    }
}

async fn step_answer_value(
    state: &AdminState,
    notation_id: Uuid,
    question: &notation_session::QuestionDescriptor,
    body: &std::collections::BTreeMap<String, String>,
    pairs: &[(String, String)],
) -> Result<(String, Option<Uuid>), Response> {
    if store::question_registry::answer_type_is_aggregate(&question.answer_type) {
        return Ok((crate::people_list_answer::assemble(body), None));
    }
    resolved_scalar_answer(state, &question.answer_type, notation_id, pairs).await
}

async fn stale_question_response(
    state: &AdminState,
    notation_id: Uuid,
    submitted_code: Option<&String>,
) -> Option<Response> {
    let submitted_code = submitted_code?;
    let current = match expected_question(state, notation_id).await {
        Ok(question) => question,
        Err(response) => return Some(response),
    };
    (submitted_code != &current.code)
        .then(|| Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step")).into_response())
}

async fn questionnaire_back_response(
    state: &AdminState,
    notation_id: Uuid,
    acting: Option<Uuid>,
    submitted_code: Option<&String>,
) -> Response {
    let Some(acting_person_id) = acting else {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    };
    let current = match expected_question(state, notation_id).await {
        Ok(question) => question,
        Err(resp) => return resp,
    };
    if submitted_code != Some(&current.code) {
        return Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step")).into_response();
    }
    match state
        .questionnaire_runtime
        .back(
            MachineKind::Questionnaire,
            notation_id,
            SignalContext { acting_person_id },
        )
        .await
    {
        Ok(_) => Redirect::to(&format!("/app/lawyer/notations/{notation_id}/step")).into_response(),
        Err(error) => Redirect::to(&format!(
            "/app/lawyer/notations/{notation_id}/step?error={}",
            crate::admin::encode_query_value(&format!(
                "Could not return to the previous question: {error}"
            ))
        ))
        .into_response(),
    }
}

/// POST `/app/lawyer/notations/:id/transcript` — the batch **transcript input mode**
/// of the intake walk. Runs `live_inquiry` coverage over the notation's
/// template and the uploaded transcript (form field `transcript`), persists
/// each covered inquiry as a proposed answer (`source = extracted`) via
/// [`notation_session::record_extracted_answer`], and returns a JSON coverage
/// summary. It never advances the questionnaire: the covered answers surface as
/// the walk's prior-answer defaults for the lawyer to confirm or edit, and the
/// uncovered questions still prompt. "Live inquiry" and "upload a transcript"
/// both resolve here — real-time streaming stays out of scope (#152).
/// The outcome of running a transcript against a notation's bound questionnaire.
pub struct TranscriptCoverage {
    pub template_code: String,
    /// One `{code, proposed_answer}` per inquiry the transcript likely answered
    /// and which was recorded as a proposed default.
    pub covered: Vec<serde_json::Value>,
    /// Inquiry codes the transcript left uncovered (the walk will still ask).
    pub uncovered: Vec<String>,
}

/// Why running a transcript coverage pass failed.
#[derive(Debug)]
pub enum TranscriptCoverageError {
    NotationNotFound,
    TemplateNotFound,
    /// The bound template declares no questionnaire to cover.
    NoQuestionnaire,
    Db(String),
}

impl std::fmt::Display for TranscriptCoverageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotationNotFound => write!(f, "notation not found"),
            Self::TemplateNotFound => write!(f, "template not found"),
            Self::NoQuestionnaire => write!(f, "template has no questionnaire"),
            Self::Db(e) => write!(f, "database: {e}"),
        }
    }
}

impl std::error::Error for TranscriptCoverageError {}

/// Run `transcript` against the notation's bound questionnaire, recording every
/// likely-answered inquiry as a proposed default and returning what was covered
/// vs. still open. The one command behind both the lawyer/CLI transcript form and
/// the REST door. Coverage runs against the DB-bound template (including a
/// project-scoped override), never a file on the caller's disk.
pub async fn record_transcript_coverage(
    application_store: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    notation_id: Uuid,
    transcript: &str,
) -> Result<TranscriptCoverage, TranscriptCoverageError> {
    let notation_row = store::notations::find_by_id(application_store, notation_id)
        .await
        .ok()
        .flatten()
        .ok_or(TranscriptCoverageError::NotationNotFound)?;
    let template = store::templates::find_by_id(application_store, notation_row.template_id)
        .await
        .ok()
        .flatten()
        .ok_or(TranscriptCoverageError::TemplateNotFound)?;
    let code = template.code.clone();
    let template_body = store::templates::body(application_store, storage, &template)
        .await
        .map_err(|e| TranscriptCoverageError::Db(e.to_string()))?;
    let loaded = live_inquiry::load_template_from_str(&template_body, &code)
        .map_err(|_| TranscriptCoverageError::NoQuestionnaire)?;
    let coverage = live_inquiry::cover_text(
        loaded,
        transcript,
        live_inquiry::TranscriptSource::TranscriptFile {
            path: "upload".to_string(),
        },
    )
    .map_err(|e| TranscriptCoverageError::Db(e.to_string()))?;

    let mut covered = Vec::new();
    let mut uncovered = Vec::new();
    for finding in &coverage.findings {
        match &finding.proposed_answer {
            Some(value) if finding.status == live_inquiry::CoverageStatus::LikelyAnswered => {
                match notation_session::record_extracted_answer(
                    application_store,
                    Some(storage),
                    notation_id,
                    &finding.inquiry_code,
                    value,
                )
                .await
                {
                    Ok(true) => covered.push(serde_json::json!({
                        "code": finding.inquiry_code,
                        "proposed_answer": value,
                    })),
                    // Unseeded question code — skipped, not covered.
                    Ok(false) => uncovered.push(finding.inquiry_code.clone()),
                    Err(e) => return Err(TranscriptCoverageError::Db(e)),
                }
            }
            _ => uncovered.push(finding.inquiry_code.clone()),
        }
    }
    Ok(TranscriptCoverage {
        template_code: coverage.template_code,
        covered,
        uncovered,
    })
}

pub async fn transcript_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    Form(body): Form<BTreeMap<String, String>>,
) -> Response {
    let Some(transcript) = body
        .get("transcript")
        .map(|t| t.trim())
        .filter(|t| !t.is_empty())
    else {
        return (StatusCode::BAD_REQUEST, "transcript is required").into_response();
    };
    match record_transcript_coverage(
        &state.application_store,
        &state.storage,
        notation_id,
        transcript,
    )
    .await
    {
        Ok(c) => axum::Json(serde_json::json!({
            "template_code": c.template_code,
            "covered": c.covered,
            "uncovered": c.uncovered,
        }))
        .into_response(),
        Err(TranscriptCoverageError::NotationNotFound) => {
            (StatusCode::NOT_FOUND, "notation not found").into_response()
        }
        Err(TranscriptCoverageError::TemplateNotFound) => {
            (StatusCode::NOT_FOUND, "template not found").into_response()
        }
        Err(TranscriptCoverageError::NoQuestionnaire) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "template has no questionnaire",
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "transcript coverage failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorkflowDriveError {
    #[error("workflow runtime: {0}")]
    Runtime(#[from] workflows::WorkflowRuntimeError),
    #[error("person directory: {0}")]
    Person(#[from] store::persons::PersonError),
    #[error("build the placeholder context: {0}")]
    Context(#[from] ContextError),
    #[error("signature provider: {0}")]
    Signature(#[from] crate::signature::SignatureError),
    #[error("database: {0}")]
    Db(String),
    #[error("template: {0}")]
    Template(#[from] store::templates::TemplateError),
    #[error("template `{0}` vanished mid-flight")]
    TemplateMissing(Uuid),
    #[error("notation: {0}")]
    Notation(#[from] store::notations::NotationError),
    #[error("signature store: {0}")]
    SignatureStore(#[from] store::signatures::SignatureError),
    #[error("serialize document payload: {0}")]
    Payload(serde_json::Error),
    #[error("closing workflow spec: {0}")]
    Spec(String),
    #[error("storage: {0}")]
    Storage(#[from] cloud::StorageError),
    #[error("template body: {0}")]
    TemplateBody(#[from] store::templates::TemplateBodyError),
    /// The worker has not yet rendered + persisted the notation's PDF, so
    /// there is nothing to send. Distinguished from a hard failure: the
    /// send route maps this to `409` + a "retry" reason, never a 500.
    #[error("document not ready: the retainer PDF for notation {0} has not been rendered yet")]
    DocumentNotReady(Uuid),
    #[error(
        "notation is at `{state}`. Complete the questionnaire and reach lawyer review before approving."
    )]
    ApprovalNotReady { state: String },
    #[error("notation is at `{state}`. {next_step}")]
    SignatureStepRequired {
        state: String,
        next_step: &'static str,
    },
    #[error("the approval run failed. Recover the original workflow before dispatch.")]
    ApprovalRunFailed,
    /// The approved document did not render. The notation never parks at
    /// the render step without a PDF (LAW-586); the lawyer corrects the
    /// template or answers and approves again.
    #[error("the document did not render: {0}")]
    RenderFailed(String),
    #[error(
        "the workflow advanced without a recorded envelope. Check DocuSign before attempting recovery."
    )]
    DispatchNeedsReconciliation,

    /// The template carries the custom-clause slot and the notation has no
    /// clauses, so its fee terms were never written. Refused before the
    /// `pdf_persisted` transition, so the walk stays at `lawyer_review`
    /// where a lawyer can add the clauses and approve again.
    #[error(
        "the fee terms have not been written: notation {0} has no clauses, \
         and its engagement agreement leaves the fee to them"
    )]
    ClausesRequired(Uuid),
    /// The filled document still carries text a person is meant to complete:
    /// an unanswered placeholder, a bracketed drafting marker, a stray
    /// fill-in blank, or a drafting note. Refused before the `pdf_persisted`
    /// transition, like [`Self::ClausesRequired`]; each entry names one.
    #[error("the document is not final: {}", .0.join("; "))]
    Unfinished(Vec<String>),
    /// A declared signer role has no resolved name and email, so the
    /// envelope is not sent.
    #[error("declared signer role `{role}` is unresolved: missing name or email")]
    UnresolvedSigner { role: String },
    /// An onboarding the client never signs (LAW-657): its Draft draws no
    /// `{{client.signature}}` block or declares no `sent_for_signature`
    /// state, so its envelope would carry the Firm alone. Refused at
    /// approval and at envelope preparation; no envelope is created.
    #[error(
        "the onboarding letter {0}, so the client would never sign it. Add \
         `{{{{client.signature}}}}` and a `sent_for_signature__pending` state to the Draft, \
         publish it, and open a new notation"
    )]
    ClientSignerMissing(String),
    /// The rendered document no longer matches what the Project publishes:
    /// its Draft changed, or it wears another Brand's letterhead. Refused at
    /// envelope preparation and send; no envelope is created.
    #[error("the rendered document is stale: {0}")]
    RenderStale(String),
    /// The template's `form:` binding or its field map failed to
    /// resolve — a vendoring or mapping defect, never silently skipped.
    #[error("government form `{form_code}`: {reason}")]
    Form { form_code: String, reason: String },
}

impl From<String> for WorkflowDriveError {
    fn from(message: String) -> Self {
        Self::Db(message)
    }
}

/// Where the post-questionnaire workflow left the notation.
///
/// Only the state survives the drive: the caller redirects to the review screen,
/// which re-reads the signature request and re-assembles the document from the
/// committed rows. Carrying them out of here would mean rendering twice and
/// risking a screen that disagrees with the database.
struct WorkflowOutput {
    final_state: StateName,
}

/// Advance a completed questionnaire to its declared `lawyer_review` gate.
/// Project-scoped workflows come from the notation's pinned template bytes;
/// shared templates use the bundled catalog. A body-only Project override
/// retains that shared workflow. The supported intake paths go straight from
/// `BEGIN` to review, or pass through one `intake_persisted__*` state. Each
/// edge must be unique; a path requiring another action is refused before
/// starting the runtime. The runtime owns state entry and its durable work.
pub async fn advance_to_lawyer_review(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn StateMachineRuntime,
    storage: &Arc<dyn cloud::StorageService>,
    notation_id: Uuid,
    acting: Option<Uuid>,
) -> Result<StateName, WorkflowDriveError> {
    let notation_row = store::notations::find_by_id(application_store, notation_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation_id))?;
    let spec = review_workflow_spec(application_store, storage, &notation_row).await?;
    let path = review_path(&spec)?;
    StateMachineRuntime::start(runtime, MachineKind::Workflow, notation_id, &spec).await?;
    let mut state = runtime
        .current_state(MachineKind::Workflow, notation_id)
        .await
        .unwrap_or_else(StateName::begin);
    if state.prefix() == "lawyer_review" {
        sync_notation_state(application_store, notation_id, state.as_str()).await?;
        return Ok(state);
    }
    let start = path
        .iter()
        .position(|step| step.from == state)
        .ok_or_else(|| {
            WorkflowDriveError::Spec(format!(
                "`{}` is outside the intake-to-review path",
                state.as_str()
            ))
        })?;
    for step in path.iter().skip(start) {
        state = signal_workflow(runtime, notation_id, &step.event, None, acting).await?;
        sync_notation_state(application_store, notation_id, state.as_str()).await?;
        if state != step.to {
            return Err(WorkflowDriveError::Spec(format!(
                "workflow reached `{}` instead of `{}`",
                state.as_str(),
                step.to.as_str()
            )));
        }
    }
    Ok(state)
}

pub(crate) async fn review_workflow_spec(
    application_store: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    notation: &store::notations::Notation,
) -> Result<workflows::WorkflowSpec, WorkflowDriveError> {
    let template_row = store::templates::find_by_id(application_store, notation.template_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation.id))?;
    let authored = if template_row.project_id.is_some() && template_row.asset_id.is_some() {
        let body = store::templates::body_pinned_to(
            application_store,
            storage,
            &template_row,
            notation.template_body_sha256.as_deref(),
        )
        .await?;
        let has_workflow = rules::frontmatter::extract(&body)
            .map(serde_yaml::from_str::<serde_yaml::Value>)
            .transpose()
            .map_err(|error| WorkflowDriveError::Spec(error.to_string()))?
            .is_some_and(|frontmatter| frontmatter.get("workflow").is_some());
        if has_workflow {
            Some(
                workflows::workflow_spec_from_template(&body)
                    .map_err(|error| WorkflowDriveError::Spec(error.to_string()))?,
            )
        } else {
            None
        }
    } else {
        None
    };
    if let Some(spec) = authored {
        Ok(spec)
    } else {
        workflows::workflow_spec_from_yaml(
            workflows::catalog_spec_yaml(&template_row.code)
                .ok_or(WorkflowDriveError::TemplateMissing(notation.id))?,
        )
        .map_err(|error| WorkflowDriveError::Spec(error.to_string()))
    }
}

struct ReviewTransition {
    from: StateName,
    event: String,
    to: StateName,
}

fn review_path(
    spec: &workflows::WorkflowSpec,
) -> Result<Vec<ReviewTransition>, WorkflowDriveError> {
    let mut state = StateName::begin();
    let mut path = Vec::new();
    loop {
        let mut edges = spec
            .transitions_from(&state)
            .into_iter()
            .flat_map(|edges| edges.0.iter());
        let (event, target) = edges
            .next()
            .filter(|_| edges.next().is_none())
            .ok_or_else(|| {
                WorkflowDriveError::Spec(format!(
                    "`{}` needs one intake-to-review transition",
                    state.as_str()
                ))
            })?;
        if target.prefix() != "lawyer_review"
            && !(state == StateName::begin() && target.prefix() == "intake_persisted")
        {
            return Err(WorkflowDriveError::Spec(format!(
                "`{}` requires an action before lawyer review",
                target.as_str()
            )));
        }
        path.push(ReviewTransition {
            from: state,
            event: event.clone(),
            to: target.clone(),
        });
        if target.prefix() == "lawyer_review" {
            return Ok(path);
        }
        state = target.clone();
    }
}

async fn drive_post_questionnaire_workflow(
    deps: &RenderDeps<'_>,
    notation_id: Uuid,
    acting: Option<Uuid>,
) -> Result<WorkflowOutput, WorkflowDriveError> {
    // The client's final questionnaire answer parks the notation at the
    // `lawyer_review` gate and returns cleanly — no PDF is rendered on this
    // request. Rendering is a dedicated `generate_pdf` step that fires only
    // after a lawyer approves (`approve_send_post` → `render_and_park`
    // fires `approved`, the worker renders + persists on entering
    // `generate_pdf__*`), and the binding send is a third deliberate command
    // (`send_post` → `send_notation_for_signature`). Decoupling the render from the
    // completion request is what keeps a render failure at the lawyer step,
    // never on the client's last answer, and makes `lawyer_review` a true
    // human gate (N116). The matter-open form reaches this same gate through
    // `advance_to_lawyer_review` directly.
    let final_state = advance_to_lawyer_review(
        deps.application_store,
        deps.runtime,
        deps.storage,
        notation_id,
        acting,
    )
    .await?;
    // Assemble the document here even though the caller redirects to a screen
    // that assembles it again: a substitution failure has to surface as an error
    // on the request that completed intake, not as a silently-empty preview on
    // the review screen. The markup itself is discarded.
    render_assembled_document(deps, notation_id).await?;
    Ok(WorkflowOutput { final_state })
}

/// **Begin the notation's workflow, because its questionnaire reached END.**
///
/// This is the whole of what a door owes a completed questionnaire, and it
/// is deliberately one function rather than a step each door remembers to
/// take. The questionnaire completing is what starts the workflow; *which*
/// door recorded the final answer — the lawyer's form walk, the REST
/// command boundary, or Navigator MCP over A2A — is not supposed to change what
/// happens next, and when this lived inside the form handler it did: the
/// other two returned "complete" and left the notation parked at a machine
/// nobody had started.
///
/// Two shapes, branched on the bound template rather than on the caller:
///
/// * A **closing** letter parks at `lawyer_review` for the Project's lawyer
///   DRI ([`drive_closing_workflow`]). Approving it renders the letter; the
///   Project closes when a lawyer confirms delivery.
/// * Everything else — the retainer, the engagement, any future signed
///   template — advances to the `lawyer_review` human gate and stops there
///   ([`drive_post_questionnaire_workflow`]). Nothing is sent, and no PDF
///   is rendered on this request; the approve and send commands own those.
///
/// Returns the state the notation now sits in.
pub async fn begin_post_questionnaire_workflow(
    deps: &RenderDeps<'_>,
    notation_id: Uuid,
    acting: Option<Uuid>,
) -> Result<StateName, WorkflowDriveError> {
    if store::notations::find_by_id(deps.application_store, notation_id)
        .await?
        .is_some_and(|row| row.is_counsel_preview())
    {
        return park_counsel_preview(deps.application_store, notation_id).await;
    }
    if notation_template_code(deps.application_store, notation_id)
        .await
        .as_deref()
        == Some("offboarding__letter")
    {
        return drive_closing_workflow(deps, notation_id, acting).await;
    }
    drive_post_questionnaire_workflow(deps, notation_id, acting)
        .await
        .map(|out| out.final_state)
}

/// A preview opens the review screen without starting a filing or signing workflow.
pub(crate) async fn park_counsel_preview(
    application_store: &store::application_store::ApplicationStore,
    notation_id: Uuid,
) -> Result<StateName, WorkflowDriveError> {
    let review = StateName::from("lawyer_review");
    store::notations::reconcile_state(
        application_store,
        notation_id,
        StateName::BEGIN,
        review.as_str(),
    )
    .await?;
    Ok(review)
}

/// Render the reviewed document on the worker and PARK — the durable
/// first half of the send. From `lawyer_review`, fire `approved`
/// (threading the Typst `DocumentPayload` the worker renders + persists on
/// entering `generate_pdf__*`), sync `notation.state` to the
/// `generate_pdf__*` step, and return. It does **not** fire
/// `pdf_persisted`, read the PDF back, or send: the worker durably owns
/// render+persist, and the workflow waits at the document step for an
/// explicit [`crate::signature_flow::send_notation_for_signature`].
///
/// Splitting render-and-park from the send is what makes the pipeline
/// durable against the real worker, whose render+persist
/// is a separate invocation from the `web` request that fired `approved`
/// — synchronously reading the PDF back in the same request (the old
/// `assemble_and_send`) raced that invocation and 500'd. The bytes are
/// assembled from the *current* answers + clauses, so what the attorney
/// reviewed is what renders.
///
/// Self-contained so both the auto-path
/// ([`drive_post_questionnaire_workflow`]) and the attorney's explicit
/// [`approve_send_post`] reach it identically.
/// The dependencies the approve command core (`render_and_park` +
/// `acroform_payload`) borrows from whichever web state drives it — the lawyer
/// `AdminState` or the REST `ApiState`. Decoupling the core from either
/// concrete state lets both doors render + park a notation identically.
/// The host's implementation of [`workflows::PostQuestionnaireDrive`] — the
/// object Navigator MCP's `answer_notation` hands a completed questionnaire to.
///
/// It owns its dependencies rather than borrowing a request's state, because
/// the agent door holds it for the life of the process (it rides
/// `mcp::McpState` beside the storage and the mailer). Everything it holds
/// is the same `Arc` the lawyer console and the REST door hold, so all three
/// begin a workflow through one code path with one set of dependencies.
#[derive(Clone)]
pub struct PostQuestionnaire {
    pub application_store: store::application_store::ApplicationStore,
    pub workflow_runtime: Arc<dyn StateMachineRuntime>,
    pub storage: Arc<dyn cloud::StorageService>,
    pub assets_storage: Arc<dyn cloud::StorageService>,
    pub forms_registry: Arc<Vec<forms::FormMeta>>,
}

#[async_trait::async_trait]
impl workflows::PostQuestionnaireDrive for PostQuestionnaire {
    async fn begin(
        &self,
        notation_id: Uuid,
        acting: Option<Uuid>,
    ) -> Result<String, workflows::PostQuestionnaireError> {
        let deps = RenderDeps {
            application_store: &self.application_store,
            runtime: self.workflow_runtime.as_ref(),
            storage: &self.storage,
            assets_storage: &self.assets_storage,
            forms_registry: &self.forms_registry,
        };
        begin_post_questionnaire_workflow(&deps, notation_id, acting)
            .await
            .map(|state| state.as_str().to_string())
            .map_err(|e| workflows::PostQuestionnaireError(e.to_string()))
    }
}

/// The dependency bundle, read off the lawyer console's state.
///
/// The REST door builds the same bundle from [`crate::api::ApiState`]: both
/// states hold the same `Arc`s, and taking the bundle rather than either
/// state is what lets one drive serve both doors.
pub(crate) fn render_deps(state: &AdminState) -> RenderDeps<'_> {
    RenderDeps {
        application_store: &state.application_store,
        runtime: state.workflow_runtime.as_ref(),
        storage: &state.storage,
        assets_storage: &state.assets_storage,
        forms_registry: &state.forms_registry,
    }
}

pub struct RenderDeps<'a> {
    /// The other store — the bound client's identity is a `persons` row.
    pub application_store: &'a store::application_store::ApplicationStore,
    pub runtime: &'a dyn StateMachineRuntime,
    pub storage: &'a Arc<dyn cloud::StorageService>,
    /// The public assets bucket the government-form blank is pulled from.
    pub assets_storage: &'a Arc<dyn cloud::StorageService>,
    /// The vendored government-form registry (AcroForm field maps + pins).
    pub forms_registry: &'a [forms::FormMeta],
}

pub(crate) async fn render_and_park(
    deps: &RenderDeps<'_>,
    notation_id: Uuid,
    acting: Option<Uuid>,
) -> Result<StateName, WorkflowDriveError> {
    let runtime = deps.runtime;
    let notation_row = store::notations::find_by_id(deps.application_store, notation_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation_id))?;
    if notation_row.is_counsel_preview() {
        return Err(WorkflowDriveError::ApprovalNotReady {
            state: "counsel preview; publish the Draft and open a new Notation to approve it"
                .into(),
        });
    }
    if notation_row.state == "lawyer_review" {
        match runtime
            .approval_progress(notation_id, notation_row.updated_at.timestamp_micros())
            .await?
        {
            Some(workflows::ApprovalProgress::Pending) => {
                return Ok(StateName::from("lawyer_review"));
            }
            Some(workflows::ApprovalProgress::Failed) => {
                return Err(WorkflowDriveError::ApprovalRunFailed);
            }
            _ => {}
        }
    }
    let current_state = match runtime
        .current_state(MachineKind::Workflow, notation_id)
        .await
    {
        Some(state) => state,
        None if notation_row.state == StateName::BEGIN => {
            return Err(WorkflowDriveError::ApprovalNotReady {
                state: notation_row.state,
            });
        }
        None => return Err(workflows::WorkflowRuntimeError::UnknownNotation(notation_id).into()),
    };
    if current_state.prefix() != "lawyer_review" {
        let mut document_ready = document_pdf_ready(deps.storage.as_ref(), notation_id).await?;
        if current_state.prefix() == "generate_pdf" && !document_ready {
            // A run parked at the render step with no PDF behind it: render
            // the approved document now, or fail with the render's reason.
            rerender(deps, &notation_row).await?;
            document_ready = true;
        }
        if current_state.prefix() == "generate_pdf" || document_ready {
            if notation_row.state == "lawyer_review" && document_ready {
                store::notations::reconcile_state(
                    deps.application_store,
                    notation_id,
                    &notation_row.state,
                    current_state.as_str(),
                )
                .await?;
            }
            return Ok(current_state);
        }
        return Err(WorkflowDriveError::ApprovalNotReady {
            state: current_state.0,
        });
    }
    let assembly_started = std::time::Instant::now();
    let document_payload = approval_document_payload(deps, &notation_row).await?;

    // Fire `approved`: the worker renders + persists the PDF on entering
    // `generate_pdf__retainer_pdf`. We do NOT advance past it — the send
    // is a separate, deliberate command that first confirms the PDF
    // landed.
    tracing::info!(%notation_id, elapsed_ms = assembly_started.elapsed().as_millis(), "approval document assembled");
    let submitted_at = std::time::Instant::now();
    let accepted = runtime
        .approve(
            notation_id,
            notation_row.updated_at.timestamp_micros(),
            &document_payload,
            acting.map(|acting_person_id| SignalContext { acting_person_id }),
        )
        .await?;
    tracing::info!(
        %notation_id,
        elapsed_ms = submitted_at.elapsed().as_millis(),
        queued = accepted.is_none(),
        "approval submitted",
    );
    if let Some(next) = accepted {
        sync_notation_state(deps.application_store, notation_id, next.as_str()).await?;
        Ok(next)
    } else {
        Ok(current_state)
    }
}

/// Render and file the approved document for a notation already at its
/// render step, the way the worker's `generate_pdf__*` dispatch does.
async fn rerender(
    deps: &RenderDeps<'_>,
    notation: &store::notations::Notation,
) -> Result<(), WorkflowDriveError> {
    let payload = approval_document_payload(deps, notation).await?;
    let payload: workflows::DocumentPayload =
        serde_json::from_str(&payload).map_err(WorkflowDriveError::Payload)?;
    workflows::dispatch_generate_pdf(
        deps.storage,
        Some(deps.application_store),
        notation.id,
        &payload,
    )
    .await
    .map_err(|error| WorkflowDriveError::RenderFailed(error.to_string()))?;
    tracing::info!(notation_id = %notation.id, "re-rendered a document parked without its PDF");
    Ok(())
}

/// Refuse an onboarding whose Draft the client never signs (LAW-657), by the
/// gate's own N136 test. A seeded shared body is stored without its
/// frontmatter; its bundled markdown carries the workflow the test reads.
pub(crate) fn require_client_signature(
    kind: Option<&str>,
    code: &str,
    body: &str,
) -> Result<(), WorkflowDriveError> {
    if kind != Some("onboarding") {
        return Ok(());
    }
    let source = if rules::frontmatter::extract(body).is_some() {
        body
    } else if let Some(seeded) = store::seed::seeded_template_markdown(code) {
        seeded
    } else {
        return Ok(());
    };
    match rules::onboarding_client_signature_gap(source) {
        Some(gap) => Err(WorkflowDriveError::ClientSignerMissing(gap.to_owned())),
        None => Ok(()),
    }
}

async fn approval_document_payload(
    deps: &RenderDeps<'_>,
    notation: &store::notations::Notation,
) -> Result<String, WorkflowDriveError> {
    let (payload, blank_form) = document_payload(deps, notation, true).await?;
    if let workflows::DocumentPayload::Acroform { blank_form_key, .. } = &payload {
        // The worker reads the verified blank from the private documents lane.
        deps.storage
            .put(blank_form_key, &blank_form, "application/pdf")
            .await?;
    }
    serde_json::to_string(&payload).map_err(WorkflowDriveError::Payload)
}

async fn document_payload(
    deps: &RenderDeps<'_>,
    notation: &store::notations::Notation,
    approving: bool,
) -> Result<(workflows::DocumentPayload, Vec<u8>), WorkflowDriveError> {
    let notation_id = notation.id;
    let template = store::templates::find_by_id(deps.application_store, notation.template_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation_id))?;
    let source = store::templates::body(deps.application_store, deps.storage, &template).await?;
    let clauses = store::notation_clauses::for_notation(deps.application_store, notation_id)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    let body = store::notation_clauses::splice(&source, &clauses);
    if approving {
        require_client_signature(template.kind.as_deref(), &template.code, &body)?;
    }
    let (keys, labels) =
        build_answer_context(deps.application_store, Some(deps.storage), notation_id).await?;
    require_matter_page_bindings(&body, &keys)?;
    let kind = template.kind.as_deref();
    let declared_output = rules::frontmatter::extract(&body)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "output"));
    let court_paper = kind == Some("pleading")
        || (matches!(kind, Some("declaration" | "affidavit"))
            && declared_output.as_deref() == Some("pleading"));
    let (source, letterhead_logo_base64) = if court_paper {
        let markdown =
            rules::frontmatter::split(&body).map_or(body.as_str(), |(_, markdown)| markdown);
        let source = crate::pleading::source(
            deps.application_store,
            notation.project_id,
            &body,
            substitute_template_body(markdown, &keys, &labels),
        )
        .await?;
        (source, None)
    } else {
        let format = declared_output
            .as_deref()
            .and_then(pdf::OutputFormat::parse)
            .unwrap_or_else(|| template_output(kind));
        let letterhead = project_letterhead(
            deps.application_store,
            deps.assets_storage,
            notation.project_id,
            &body,
            &format,
        )
        .await?;
        if approving {
            store::notations::record_render(
                deps.application_store,
                notation_id,
                letterhead.as_ref().map(|framed| framed.brand_key.as_str()),
                letterhead
                    .as_ref()
                    .and_then(|framed| framed.revision.as_deref()),
            )
            .await?;
        }
        let letterhead = letterhead
            .map(|framed| framed.letterhead)
            .unwrap_or_default();
        let source = typst_body_with_letterhead(&body, &keys, &labels, &format, &letterhead);
        let logo = match letterhead.mark {
            pdf::LetterheadMark::Png(bytes) => Some(BASE64_STANDARD.encode(bytes)),
            _ => None,
        };
        (source, logo)
    };
    let entity_signers = notation
        .entity_role_signers()
        .map_err(|_| WorkflowDriveError::Db("invalid Entity Role signer snapshot".into()))?;
    let (typst_source, fields) = crate::signature_render::expand_signatures_for_recipients(
        &source,
        labels.get("firm.legal_name").map(String::as_str),
        &entity_signers,
    );

    if let Some(form_code) = template.form_code.as_deref() {
        let needs_addendum =
            !fields.is_empty() && forms::reauthor::first_page_signing_lines(form_code).is_empty();
        let addendum = needs_addendum.then_some(typst_source);
        acroform_payload(
            deps,
            notation_id,
            form_code,
            &keys,
            addendum,
            letterhead_logo_base64.filter(|_| needs_addendum),
        )
        .await
    } else {
        Ok((
            workflows::DocumentPayload::Typst {
                storage_key: document_pdf_storage_key(notation_id),
                typst_source,
                letterhead_logo_base64,
            },
            Vec::new(),
        ))
    }
}

/// Build an AcroForm payload with the original blank verified against its pin.
async fn acroform_payload(
    deps: &RenderDeps<'_>,
    notation_id: Uuid,
    form_code: &str,
    ctx: &BTreeMap<String, String>,
    addendum_typst: Option<String>,
    letterhead_logo_base64: Option<String>,
) -> Result<(workflows::DocumentPayload, Vec<u8>), WorkflowDriveError> {
    let form_err = |reason: String| WorkflowDriveError::Form {
        form_code: form_code.to_string(),
        reason,
    };
    let form = deps
        .forms_registry
        .iter()
        .find(|f| f.code == form_code)
        .ok_or_else(|| form_err("not in the vendored forms registry".into()))?;
    // A `.fields.toml`-mapped form resolves through its map; a
    // re-authored form's `/T` names are the data paths themselves and
    // resolve through its `.fields` manifest.
    let fields = forms::fill_values(form_code, ctx)
        .map_err(|e| form_err(e.to_string()))?
        .ok_or_else(|| form_err("no field map or manifest vendored for this form".into()))?;

    // Always-pull: the assets bucket is the only source of the blank.
    let blank = deps
        .assets_storage
        .get(form.object_path)
        .await
        .map_err(|e| match e {
            cloud::StorageError::NotFound(_) => form_err(format!(
                "blank not in the assets bucket at `{}` — vendor it with `navigator forms sync`",
                form.object_path
            )),
            other => WorkflowDriveError::Storage(other),
        })?;
    form.verify(&blank.bytes)
        .map_err(|e| form_err(e.to_string()))?;

    Ok((
        workflows::DocumentPayload::Acroform {
            storage_key: document_pdf_storage_key(notation_id),
            blank_form_key: form.object_path.to_string(),
            fields,
            addendum_typst,
            letterhead_logo_base64,
        },
        blank.bytes,
    ))
}

/// POST `/app/lawyer/notations/:id/confirm-delivery` — the lawyer closes the
/// Project after the firm has signed the closing letter.
pub async fn confirm_delivery_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    session: Option<Extension<SessionData>>,
) -> Response {
    let Some(notation) = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten()
    else {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    };
    let acting = resolve_lawyer_actor(&state.application_store, session.as_deref()).await;
    let role = session
        .as_deref()
        .map_or(store::persons::Role::Lawyer, |session| session.role);
    if !store::access::can_see_project_as_lawyer(
        &state.application_store,
        acting,
        role,
        notation.project_id,
    )
    .await
    .unwrap_or(false)
    {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    }
    let offboarding = store::templates::find_by_id(&state.application_store, notation.template_id)
        .await
        .ok()
        .flatten()
        .is_some_and(|template| template.kind.as_deref() == Some("offboarding"));
    if !offboarding || notation.state != "END" {
        return (
            StatusCode::CONFLICT,
            "delivery confirmation waits until the closing letter is signed",
        )
            .into_response();
    }
    if let Err(error) =
        store::projects::close_for_notation(&state.application_store, notation_id, acting).await
    {
        return (StatusCode::INTERNAL_SERVER_ERROR, error).into_response();
    }
    back_to_review(notation_id)
}

/// POST `/app/lawyer/notations/:id/approve-send` — the attorney
/// approves a notation parked at `lawyer_review` (it carried custom
/// content). This now renders + parks only: it fires `approved` so the
/// worker durably renders + persists the reviewed bytes and the workflow
/// waits at `generate_pdf__retainer_pdf`. The binding send is a separate,
/// deliberate command ([`send_post`] / `navigator site notation send`) that
/// first confirms the PDF landed — so the worker's
/// render never races the send.
pub async fn approve_send_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    session: Option<Extension<SessionData>>,
) -> Response {
    let Some(notation) = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten()
    else {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    };
    let acting = resolve_lawyer_actor(&state.application_store, session.as_deref()).await;
    let role = session
        .as_deref()
        .map_or(store::persons::Role::Lawyer, |session| session.role);
    if !store::access::can_see_project_as_lawyer(
        &state.application_store,
        acting,
        role,
        notation.project_id,
    )
    .await
    .unwrap_or(false)
    {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    }

    // The attorney approving owns the `approved` transition — attribute it
    // to their session Person, not the notation's client (#252).
    let deps = RenderDeps {
        application_store: &state.application_store,
        runtime: state.workflow_runtime.as_ref(),
        storage: &state.storage,
        assets_storage: &state.assets_storage,
        forms_registry: &state.forms_registry,
    };
    match render_and_park(&deps, notation_id, acting).await {
        // No signature_request_id yet — the result view shows the "Send
        // for signature" action for the parked document.
        Ok(final_state) => {
            tracing::info!(
                %notation_id, final_state = %final_state.as_str(),
                "approve_send: approval accepted",
            );
            back_to_review(notation_id)
        }
        Err(
            e @ (WorkflowDriveError::ApprovalNotReady { .. }
            | WorkflowDriveError::ApprovalRunFailed
            | WorkflowDriveError::RenderFailed(_)),
        ) => (StatusCode::CONFLICT, e.to_string()).into_response(),
        Err(e @ WorkflowDriveError::ClientSignerMissing(_)) => {
            (StatusCode::UNPROCESSABLE_ENTITY, e.to_string()).into_response()
        }
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "approve_send: render_and_park failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "approve failed").into_response()
        }
    }
}

/// POST `/app/lawyer/notations/:id/send` — dispatch the rendered
/// document for signature. The deliberate, authenticated "send" half of
/// the pipeline, reached from the browser's "Send for signature" button
/// and shared with the signature API used by `navigator site notation send`.
///
/// Confirms the worker's PDF is present, then sends exactly one envelope
/// (see [`crate::signature_flow::send_notation_for_signature`]). When the PDF isn't ready yet — the worker
/// hasn't rendered, or its storage is misconfigured — it returns `409`
/// with a JSON `{error, reason}` body so the operator gets an actionable
/// "not yet, retry" instead of an opaque 500 or a silent retry loop.
/// A `422` naming why the send was refused.
fn unprocessable(error: &str, reason: &str) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        axum::Json(serde_json::json!({"error": error, "reason": reason})),
    )
        .into_response()
}

pub async fn send_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    session: Option<Extension<SessionData>>,
) -> Response {
    // The lawyer sending owns the `pdf_persisted` transition — attribute
    // it to their session Person, not the notation's client (#252).
    let acting = resolve_lawyer_actor(&state.application_store, session.as_deref()).await;
    let ctx = SendFlowContext {
        application_store: &state.application_store,
        runtime: state.workflow_runtime.as_ref(),
        storage: &state.storage,
        acting,
    };
    match send_notation_for_signature(
        &ctx,
        notation_id,
        state.signature_provider.as_ref(),
        SendMode::Send,
    )
    .await
    {
        Ok((final_state, signature_request_id)) => {
            tracing::info!(
                %notation_id,
                final_state = %final_state.as_str(),
                signature_request_id = %signature_request_id.0,
                "send: envelope dispatched",
            );
            back_to_review(notation_id)
        }
        Err(
            e @ (WorkflowDriveError::DispatchNeedsReconciliation
            | WorkflowDriveError::SignatureStepRequired { .. }
            | WorkflowDriveError::ApprovalRunFailed),
        ) => (StatusCode::CONFLICT, e.to_string()).into_response(),
        Err(WorkflowDriveError::DocumentNotReady(_)) => {
            tracing::info!(%notation_id, "send: document not ready yet");
            (
                StatusCode::CONFLICT,
                axum::Json(serde_json::json!({
                    "error": "document_not_ready",
                    "reason": "the retainer PDF has not been rendered yet — \
                               the worker is still rendering, or its storage is \
                               misconfigured. Re-run send in a moment; check \
                               `notation status` for document_ready.",
                })),
            )
                .into_response()
        }
        Err(ref e @ WorkflowDriveError::ClientSignerMissing(_)) => {
            tracing::info!(%notation_id, "send: refused — the client never signs");
            unprocessable("client_signer_missing", &e.to_string())
        }
        Err(WorkflowDriveError::ClausesRequired(_)) => {
            tracing::info!(%notation_id, "send: refused — the fee clause is missing");
            unprocessable(
                "clauses_required",
                "the fee terms have not been written — this engagement agreement leaves the \
                 fee to its custom clauses. Add at least one clause on the review screen, then \
                 send again.",
            )
        }
        Err(WorkflowDriveError::Unfinished(ref findings)) => {
            tracing::info!(%notation_id, count = findings.len(), "send: refused — the document is not final");
            unprocessable(
                "unfinished_document",
                &format!(
                    "the document is not final, so it is not sent: {}. Answer the \
                     questionnaire or correct the clause, then send again.",
                    findings.join("; ")
                ),
            )
        }
        Err(WorkflowDriveError::Signature(
            error @ (crate::signature::SignatureError::FirmSigner
            | crate::signature::SignatureError::OnboardingMessage
            | crate::signature::SignatureError::ClientIdentity),
        )) => crate::api::signature_workflow_response(&error),
        Err(WorkflowDriveError::UnresolvedSigner { ref role }) => {
            tracing::info!(%notation_id, %role, "send: refused — a declared signer is unresolved");
            unprocessable(
                "unresolved_signer",
                &format!(
                    "declared signer role `{role}` has no resolved name and email — \
                     the envelope is not sent until every declared role can sign"
                ),
            )
        }
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "send: dispatch failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "send failed").into_response()
        }
    }
}

/// The envelope status card (LAW-326) for the notation review page,
/// composed once from the durable signature record — the same read the
/// REST status door serves. A notation with no envelope carries no card.
fn envelope_card(
    status: &crate::signature_status::EnvelopeStatusReport,
    notation: &store::notations::Notation,
) -> Option<webapp::intake_review::EnvelopeCard> {
    let state = status.state.as_deref().unwrap_or_default();
    let state = if state == "requested"
        && (notation.state.starts_with("lawyer_review")
            || notation.state.starts_with("generate_pdf"))
    {
        "draft"
    } else {
        state
    };
    status
        .signature_request_id
        .clone()
        .map(|request_id| webapp::intake_review::EnvelopeCard {
            request_id,
            provider: status.provider.clone().unwrap_or_default(),
            state: state.to_owned(),
            signers: status
                .signers
                .iter()
                .map(|s| webapp::intake_review::EnvelopeSignerView {
                    role: s.role.clone(),
                    signed: s.signed,
                })
                .collect(),
            updated_at: status.updated_at.clone(),
            sender_view_href: format!("/app/lawyer/notations/{}/sender-view", notation.id),
        })
}

async fn review_envelope_card(
    state: &AdminState,
    notation: &store::notations::Notation,
    check_declaration_status: bool,
) -> Option<webapp::intake_review::EnvelopeCard> {
    let mut status = crate::signature_status::status_for_notation(
        &state.application_store,
        &state.storage,
        notation,
    )
    .await;
    if check_declaration_status {
        crate::signature_status::refresh_declaration_status(
            &mut status,
            &state.application_store,
            notation.project_id,
            state.signature_provider.as_ref(),
        )
        .await;
    }
    envelope_card(&status, notation)
}

pub(crate) async fn review_notation(
    state: &AdminState,
    notation_id: Uuid,
    session: &crate::session::SessionData,
) -> Result<store::notations::Notation, Response> {
    if !session.role.is_lawyer_tier() || session.scope.is_some() {
        return Err(StatusCode::FORBIDDEN.into_response());
    }
    let Some(notation_row) = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten()
    else {
        return Err((StatusCode::NOT_FOUND, "notation not found").into_response());
    };
    let viewer = store::access::matter_viewer(
        &state.application_store,
        session.person_id,
        session.role,
        notation_row.project_id,
    )
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())?;
    if !viewer.is_some_and(store::access::MatterViewer::is_firm_side) {
        return Err((StatusCode::NOT_FOUND, "notation not found").into_response());
    }
    Ok(notation_row)
}

/// One Notation's current answers, each time on its matter's clock.
async fn review_answers(
    state: &AdminState,
    notation: &store::notations::Notation,
) -> Result<Vec<webapp::intake_review::NotationAnswerRow>, String> {
    let db = &state.application_store;
    let zone = match store::projects::find_by_id(db, notation.project_id)
        .await
        .map_err(|error| error.to_string())?
    {
        Some(project) => store::projects::calendar_timezone(db, &project)
            .await
            .map_err(|error| error.to_string())?,
        None => store::projects::FIRM_CLOCK,
    };
    let answers = store::answers::current_for_notation(db, notation.project_id, notation.id)
        .await
        .map_err(|error| error.to_string())?;
    Ok(webapp::intake_review::answer_rows(answers, zone))
}

async fn review_pdf(state: &AdminState, notation: &store::notations::Notation) -> Response {
    if notation.state != "lawyer_review" {
        return (
            StatusCode::CONFLICT,
            "This Notation is no longer awaiting review.",
        )
            .into_response();
    }
    let (payload, blank_form) = match document_payload(&render_deps(state), notation, false).await {
        Ok(prepared) => prepared,
        Err(error) => {
            tracing::warn!(%error, notation_id = %notation.id, "could not assemble review PDF");
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                "The review PDF could not be assembled.",
            )
                .into_response();
        }
    };
    let bytes = tokio::task::spawn_blocking(move || payload.render(&blank_form))
        .await
        .map_err(|error| error.to_string())
        .and_then(|result| result.map_err(|error| error.to_string()));
    match bytes {
        Ok(bytes) => pdf_review_download(bytes, notation.id, "review-copy"),
        Err(error) => {
            tracing::warn!(%error, notation_id = %notation.id, "could not render review PDF");
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                "The review PDF could not be rendered.",
            )
                .into_response()
        }
    }
}

fn pdf_review_download(bytes: Vec<u8>, notation_id: Uuid, label: &str) -> Response {
    use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
    (
        [
            (CONTENT_TYPE, "application/pdf".to_owned()),
            (CACHE_CONTROL, "private, no-store".to_owned()),
            (
                CONTENT_DISPOSITION,
                format!("attachment; filename=\"notation-{notation_id}-{label}.pdf\""),
            ),
        ],
        bytes,
    )
        .into_response()
}

async fn approved_review_pdf(state: &AdminState, notation_id: Uuid) -> Response {
    match state
        .storage
        .get(&document_pdf_storage_key(notation_id))
        .await
    {
        Ok(document) => pdf_review_download(document.bytes, notation_id, "approved"),
        Err(cloud::StorageError::NotFound(_)) => {
            (StatusCode::CONFLICT, "The approved PDF is not ready.").into_response()
        }
        Err(error) => {
            tracing::warn!(%error, %notation_id, "could not read approved PDF for review");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn review_declaration_signing(
    state: &AdminState,
    notation: &store::notations::Notation,
    header: Option<&webapp::notation_run::MatterHeader>,
) -> Result<Option<webapp::intake_review::DeclarationSigning>, Response> {
    use crate::signature_flow::DeclarationSigner;
    use webapp::intake_review::DeclarationSigning;
    if notation.is_counsel_preview()
        || !(notation.state.starts_with("generate_pdf")
            || notation.state.starts_with("sent_for_signature"))
    {
        return Ok(None);
    }
    match crate::signature_flow::declaration_signer(
        &state.application_store,
        &state.storage,
        notation,
    )
    .await
    {
        Ok(Some(DeclarationSigner::Client { recipient, .. })) => {
            Ok(Some(DeclarationSigning::Client {
                name: recipient.name,
                email: recipient.email,
            }))
        }
        Ok(Some(DeclarationSigner::WrongRespondent { template_code })) => {
            let header = header.ok_or_else(|| StatusCode::NOT_FOUND.into_response())?;
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("template_code", &template_code)
                .finish();
            Ok(Some(DeclarationSigning::WrongRespondent {
                open_href: format!("{}/notations/new?{query}", header.project_href()),
            }))
        }
        Ok(None) => Ok(None),
        Err(WorkflowDriveError::Signature(crate::signature::SignatureError::ClientIdentity)) => {
            Ok(Some(DeclarationSigning::ClientEmailMismatch))
        }
        Err(error) => {
            tracing::error!(%error, notation_id = %notation.id, "review: declaration signer unreadable");
            Err(StatusCode::INTERNAL_SERVER_ERROR.into_response())
        }
    }
}

/// Resolve the notation review screen for `GET /app/lawyer/notations/:id/review`, in
/// the wasm-safe shape the Dioxus page renders (#956 Phase 4).
///
/// The Dioxus route's pre-layer calls this and either injects the result or
/// returns the `Response` this hands back instead of rendering:
///
/// - `?format=json` — the machine-readable view `navigator notation status`
///   reads (workflow state, signature request id, and `document_ready`, the gate
///   the `send` command honors). HTML scraping is brittle, so the CLI keeps a
///   narrow branch on this same path rather than a parallel API tree.
/// - `?format=pdf` — a review copy rendered without publishing anything.
/// - `?format=approved-pdf` — the exact stored PDF produced by approval.
/// - the notation is gone — a `404`.
pub(crate) async fn resolve_intake_review(
    state: &AdminState,
    notation_id: Uuid,
    format: Option<&str>,
    session: &crate::session::SessionData,
) -> Result<webapp::intake_review::IntakeReviewData, Response> {
    let notation_row = review_notation(state, notation_id, session).await?;
    if format == Some("pdf") {
        return Err(review_pdf(state, &notation_row).await);
    }
    if format == Some("approved-pdf") {
        return Err(approved_review_pdf(state, notation_id).await);
    }
    let signature_request_id =
        store::signatures::request_id_for_notation(&state.application_store, notation_id)
            .await
            .ok()
            .flatten();

    let (document_ready, approval_progress) = review_document_status(state, &notation_row).await;
    let render = render_provenance(state, &notation_row).await;
    let reviewer = crate::notation_run::reviewer(
        &state.application_store,
        state.workflow_runtime.as_ref(),
        &notation_row,
    )
    .await;
    if format == Some("json") {
        return Err(axum::Json(serde_json::json!({
            "notation_id": notation_id,
            "state": notation_row.state,
            "signature_request_id": signature_request_id,
            "delivery": notation_row.delivery,
            "counsel_preview_digest": notation_row.counsel_preview_digest(),
            "document_ready": document_ready,
            "approval_progress": approval_progress,
            "render": render,
            "reviewer": reviewer,
        }))
        .into_response());
    }
    let header = crate::notation_run::matter_header(&state.application_store, &notation_row).await;
    let declaration_signing =
        review_declaration_signing(state, &notation_row, header.as_ref()).await?;
    let envelope = review_envelope_card(state, &notation_row, declaration_signing.is_some()).await;
    let signature_placements = if document_ready {
        review_signature_placements(state, notation_id).await
    } else {
        None
    };

    let assembled = review_document(state, notation_id).await?;
    // Offer the questionnaire's questions as flaggable in the "Request changes"
    // panel while the notation awaits review.
    let reask_questions = questionnaire_questions(state, notation_id)
        .await
        .into_iter()
        .map(|(code, label)| webapp::intake_review::ReaskQuestion { code, label })
        .collect();

    let (offboarding_title, confirm_delivery) = if notation_row.is_counsel_preview() {
        (None, false)
    } else {
        offboarding_review_for(state, &notation_row).await
    };

    let answers = review_answers(state, &notation_row)
        .await
        .map_err(|error| {
            tracing::error!(%error, %notation_id, "review: answers unreadable");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        })?;

    Ok(webapp::intake_review::IntakeReviewData {
        answers,
        signature_seal: webapp::signature_seal_evidence::for_notation(
            &state.application_store,
            state.storage.as_ref(),
            &notation_row,
            true,
        )
        .await,
        notation_id: notation_id.to_string(),
        counsel_preview_digest: notation_row.counsel_preview_digest().map(str::to_owned),
        workflow_state: notation_row.state,
        document_ready,
        approval_notice: match approval_progress {
            Some(workflows::ApprovalProgress::Pending) => {
                Some(webapp::intake_review::ApprovalNotice::Pending)
            }
            Some(workflows::ApprovalProgress::Failed) => {
                Some(webapp::intake_review::ApprovalNotice::Failed)
            }
            _ => None,
        },
        signature_request_id,
        rendered_html: assembled.html,
        unanswered: assembled.unanswered,
        governing_law_defaulted: assembled.governing_law_defaulted,
        drafting_decisions: assembled.drafting_decisions,
        reask_questions,
        envelope,
        signature_placements,
        declaration_signing,
        approve_send_label: "Approve and render PDF".to_string(),
        document_title: offboarding_title,
        confirm_delivery,
        render,
        header,
        reviewer,
    })
}

async fn review_signature_placements(
    state: &AdminState,
    notation_id: Uuid,
) -> Option<webapp::intake_review::SignaturePlacementReview> {
    use webapp::intake_review::{SignaturePlacementReview, SignaturePlacementRow};

    let document = state
        .storage
        .get(&document_pdf_storage_key(notation_id))
        .await
        .map_err(|error| tracing::warn!(%error, %notation_id, "review: could not read signing PDF"))
        .ok()?;
    let pdf_sha256 = store::documents::sha256_hex(&document.bytes);
    let measured =
        match tokio::task::spawn_blocking(move || pdf::signing::measure(&document.bytes)).await {
            Ok(Ok(measured)) => measured,
            Ok(Err(pdf::signing::PlacementError::NoAnchors)) => return None,
            Ok(Err(error)) => {
                tracing::warn!(%error, %notation_id, "review: could not measure signing PDF");
                return None;
            }
            Err(error) => {
                tracing::warn!(%error, %notation_id, "review: signing PDF task failed");
                return None;
            }
        };
    Some(SignaturePlacementReview {
        pdf_sha256,
        fields: measured
            .fields
            .into_iter()
            .map(|field| SignaturePlacementRow {
                signer: field.role,
                field: field.field,
                page: field.page,
                x: format!("{:.2}", field.x),
                y: format!("{:.2}", field.y),
            })
            .collect(),
        duplicate_anchors: measured.duplicate_anchors,
        missing_anchors: measured.missing_anchors,
    })
}

/// The review screen's assembled document. A failure the lawyer can act on
/// answers its status; any other render failure shows an empty document.
async fn review_document(
    state: &AdminState,
    notation_id: Uuid,
) -> Result<AssembledDocument, Response> {
    match assemble_document(&render_deps(state), notation_id).await {
        Ok(document) => Ok(document),
        Err(WorkflowDriveError::Context(ContextError::Questionnaire(error))) => {
            let (status, message) = if matches!(
                error.as_ref(),
                notation_session::NotationSessionError::QuestionnaireAuthorityMissing
            ) {
                (StatusCode::BAD_REQUEST, error.to_string())
            } else {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "could not resolve the document questionnaire".to_string(),
                )
            };
            Err((status, message).into_response())
        }
        Err(WorkflowDriveError::Context(error @ ContextError::MatterPageOrigin)) => {
            Err((StatusCode::CONFLICT, error.to_string()).into_response())
        }
        Err(WorkflowDriveError::TemplateBody(_)) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not read the pinned document body",
        )
            .into_response()),
        Err(error) => {
            tracing::warn!(error = %error, %notation_id, "review: render failed");
            Ok(AssembledDocument::default())
        }
    }
}

/// The review screen's render provenance, `None` until the document was
/// rendered.
pub(crate) async fn render_provenance(
    state: &AdminState,
    notation: &store::notations::Notation,
) -> Option<webapp::intake_review::RenderProvenance> {
    notation.rendered_at?;
    let staleness = webapp::lawyer_project_notations::notation_render_staleness(
        &state.application_store,
        notation,
    )
    .await
    .unwrap_or_else(|error| {
        tracing::warn!(%error, notation_id = %notation.id, "review: staleness read failed");
        None
    });
    Some(webapp::intake_review::RenderProvenance {
        source_revision: notation.template_source_commit_sha.clone(),
        brand_key: notation.rendered_brand_key.clone(),
        letterhead_revision: notation.rendered_letterhead_revision.clone(),
        rendered_at: notation.rendered_at.map(|at| at.to_rfc3339()),
        stale: staleness.map(|staleness| staleness.to_string()),
    })
}

/// Where every terminal action on a notation lands: the review screen for that
/// notation.
///
/// The screen renders through Dioxus on a `GET` (#956 Phase 4), so the actions
/// that used to render it inline — completing intake, approving, sending —
/// redirect here instead (post/redirect/get). A refresh after dispatching an
/// envelope therefore re-reads the screen rather than re-posting the send.
pub(crate) fn back_to_review(notation_id: Uuid) -> Response {
    Redirect::to(&format!("/app/lawyer/notations/{notation_id}/review")).into_response()
}

/// The notation's questionnaire questions as `(state_code, label)` — the
/// set the "Request changes" panel offers lawyer to flag. Labels come from
/// the seeded question rows, falling back to the code. Best-effort: a read
/// failure yields an empty list, so the review page still renders (just
/// without the request-changes panel).
async fn review_document_status(
    state: &AdminState,
    notation: &store::notations::Notation,
) -> (bool, Option<workflows::ApprovalProgress>) {
    let notation_id = notation.id;
    let document_ready = document_pdf_ready(state.storage.as_ref(), notation_id)
        .await
        .unwrap_or(false);
    let approval_progress = if notation.state == "lawyer_review" {
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            state
                .workflow_runtime
                .approval_progress(notation_id, notation.updated_at.timestamp_micros()),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
    } else {
        None
    };
    (document_ready, approval_progress)
}

async fn questionnaire_questions(state: &AdminState, notation_id: Uuid) -> Vec<(String, String)> {
    let codes = notation_session::questionnaire_chain_for_reask(
        &state.application_store,
        Some(&state.storage),
        notation_id,
    )
    .await
    .unwrap_or_default();
    let mut out = Vec::with_capacity(codes.len());
    for code in codes {
        let canonical = code.split_once("__").map_or(code.as_str(), |(p, _)| p);
        let prompt = store::questions::find_by_code(&state.application_store, canonical)
            .await
            .ok()
            .flatten()
            .map_or_else(|| code.clone(), |q| q.prompt);
        // Render the same clean label the client saw — resolve the prompt's
        // `{{for_label}}` / `{{label}}` role placeholders against the state.
        let label = notation_session::localize_prompt_for_state(&prompt, &code);
        out.push((code, label));
    }
    out
}

/// POST `/app/lawyer/notations/:id/request-changes` — the "send back for
/// changes" half of `lawyer_review`. Records the flagged question codes +
/// reviewer note on the attributed journal ([`store::reask`]) and routes
/// the workflow `changes_requested -> reask__client`, so a rejected review
/// re-collects the wrong answers instead of dead-ending. `rejected -> END`
/// stays the separate, deliberate "decline the matter" path.
/// Why sending a notation back for changes failed. Shared by the lawyer
/// `/app/lawyer/notations/{id}/request-changes` form and the
/// `/app/api/notations/{id}/request-changes` door.
#[derive(Debug)]
pub enum RequestChangesError {
    /// No notation with that id.
    NotationNotFound,
    /// The notation is not at the `lawyer_review` gate, so there is nothing to
    /// send back.
    NotInReview,
    /// No answer was flagged for re-collection.
    NothingFlagged,
    /// The pinned workflow has no complete re-collection loop.
    ReaskUnavailable,
    /// A selected answer is outside the completed questionnaire route.
    OffRouteQuestion,
    /// A legacy seed body discarded its questionnaire metadata.
    QuestionnaireAuthorityMissing,
    /// A store write or the workflow signal failed.
    Db(String),
}

impl std::fmt::Display for RequestChangesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotationNotFound => write!(f, "notation not found"),
            Self::NotInReview => write!(f, "notation is not awaiting review; nothing to send back"),
            Self::NothingFlagged => {
                write!(f, "select at least one answer to send back for changes")
            }
            Self::ReaskUnavailable => {
                write!(
                    f,
                    "The pinned Draft does not support returning this Notation for changes."
                )
            }
            Self::OffRouteQuestion => {
                write!(f, "flag only answers on the completed questionnaire route")
            }
            Self::QuestionnaireAuthorityMissing => write!(
                f,
                "{}",
                notation_session::NotationSessionError::QuestionnaireAuthorityMissing
            ),
            Self::Db(e) => write!(f, "database: {e}"),
        }
    }
}

impl std::error::Error for RequestChangesError {}

/// Send a notation back to its client for changes: record the flagged answers
/// (and an optional note), fire the `changes_requested` transition attributed to
/// `actor`, and sync the stored state. The one command behind both the lawyer
/// request-changes form and the REST door. `actor` is the lawyer owning the
/// transition; where none resolves (an unseeded dev DB) the record falls back to
/// the respondent so re-collection still works, but the signal stays unattributed
/// rather than crediting the client a lawyer action (#252).
pub async fn request_notation_changes(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn StateMachineRuntime,
    storage: Option<&Arc<dyn cloud::StorageService>>,
    notation_id: Uuid,
    actor: Option<Uuid>,
    flagged: &[String],
    note: Option<&str>,
) -> Result<(), RequestChangesError> {
    let notation_row = store::notations::find_by_id(application_store, notation_id)
        .await
        .map_err(|e| RequestChangesError::Db(e.to_string()))?
        .ok_or(RequestChangesError::NotationNotFound)?;
    if notation_row.state != "lawyer_review" {
        return Err(RequestChangesError::NotInReview);
    }
    if flagged.is_empty() {
        return Err(RequestChangesError::NothingFlagged);
    }
    let route =
        notation_session::questionnaire_chain_for_reask(application_store, storage, notation_id)
            .await
            .map_err(|error| match error {
                notation_session::NotationSessionError::QuestionnaireAuthorityMissing => {
                    RequestChangesError::QuestionnaireAuthorityMissing
                }
                error => RequestChangesError::Db(error.to_string()),
            })?;
    if flagged.iter().any(|code| !route.contains(code)) {
        return Err(RequestChangesError::OffRouteQuestion);
    }
    if let Some(storage) = storage {
        let spec = review_workflow_spec(application_store, storage, &notation_row)
            .await
            .map_err(|error| RequestChangesError::Db(error.to_string()))?;
        let review = StateName::from(store::reask::REVIEW_STATE);
        let reask = StateName::from(store::reask::REASK_STATE);
        let reask_route = spec
            .transitions_from(&review)
            .and_then(|edges| edges.lookup(store::reask::CONDITION_CHANGES_REQUESTED));
        let return_route = spec
            .transitions_from(&reask)
            .and_then(|edges| edges.lookup("intake_resubmitted"));
        if reask_route != Some(&reask) || return_route != Some(&review) {
            return Err(RequestChangesError::ReaskUnavailable);
        }
    }
    let record_actor = actor.unwrap_or(notation_row.person_id);
    store::reask::record_change_request(
        application_store,
        notation_id,
        record_actor,
        flagged,
        note,
    )
    .await
    .map_err(|e| RequestChangesError::Db(e.to_string()))?;
    let next = signal_workflow(
        runtime,
        notation_id,
        store::reask::CONDITION_CHANGES_REQUESTED,
        None,
        actor,
    )
    .await
    .map_err(|e| RequestChangesError::Db(e.to_string()))?;
    sync_notation_state(application_store, notation_id, next.as_str())
        .await
        .map_err(RequestChangesError::Db)
}

pub async fn request_changes_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    session: Option<Extension<SessionData>>,
    Form(fields): Form<std::collections::BTreeMap<String, String>>,
) -> Response {
    // Checkbox fields arrive as `q:<code>=on`; the note is a free-text field.
    let flagged: Vec<String> = fields
        .keys()
        .filter_map(|k| k.strip_prefix("q:").map(str::to_string))
        .collect();
    let note = fields
        .get("note")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    // The lawyer requesting changes owns the transition — attribute it to their
    // session Person, never the notation's client (#252).
    let acting = resolve_lawyer_actor(&state.application_store, session.as_deref()).await;
    match request_notation_changes(
        &state.application_store,
        state.workflow_runtime.as_ref(),
        Some(&state.storage),
        notation_id,
        acting,
        &flagged,
        note,
    )
    .await
    {
        Ok(()) => {
            Redirect::to(&format!("/app/lawyer/notations/{notation_id}/reask")).into_response()
        }
        Err(RequestChangesError::NotationNotFound) => {
            (StatusCode::NOT_FOUND, "notation not found").into_response()
        }
        Err(RequestChangesError::NotInReview) => (
            StatusCode::CONFLICT,
            "notation is not awaiting review; nothing to send back",
        )
            .into_response(),
        Err(RequestChangesError::NothingFlagged) => (
            StatusCode::BAD_REQUEST,
            "select at least one answer to send back for changes",
        )
            .into_response(),
        Err(RequestChangesError::QuestionnaireAuthorityMissing) => (
            StatusCode::BAD_REQUEST,
            notation_session::NotationSessionError::QuestionnaireAuthorityMissing.to_string(),
        )
            .into_response(),
        Err(e @ RequestChangesError::ReaskUnavailable) => {
            (StatusCode::CONFLICT, e.to_string()).into_response()
        }
        Err(RequestChangesError::OffRouteQuestion) => (
            StatusCode::BAD_REQUEST,
            "flag only answers on the completed questionnaire route",
        )
            .into_response(),
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "request_changes: failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

/// Resolve the lawyer-on-behalf re-ask surface for `GET
/// /app/lawyer/notations/:id/reask`, in the wasm-safe shape the Dioxus page renders
/// (#956 Phase 4).
///
/// The Dioxus route's pre-layer calls this and either injects the result or
/// returns the `Response` this hands back instead of rendering: a `404` for a
/// notation that is gone, or a redirect to the review screen when nothing is
/// parked for re-collection.
pub(crate) async fn resolve_reask(
    state: &AdminState,
    notation_id: Uuid,
) -> Result<webapp::reask::ReaskData, Response> {
    let Some(notation_row) = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten()
    else {
        return Err((StatusCode::NOT_FOUND, "notation not found").into_response());
    };
    if notation_row.state != store::reask::REASK_STATE {
        // Nothing parked for re-collection — send lawyer to the review page.
        return Err(back_to_review(notation_id));
    }
    let request = store::reask::latest_change_request(&state.application_store, notation_id)
        .await
        .ok()
        .flatten();
    let flagged_codes = request
        .as_ref()
        .map(|r| r.flagged_questions.clone())
        .unwrap_or_default();
    let route = notation_session::questionnaire_chain_for_reask(
        &state.application_store,
        Some(&state.storage),
        notation_id,
    )
    .await
    .map_err(|error| match error {
        notation_session::NotationSessionError::QuestionnaireAuthorityMissing => {
            (StatusCode::BAD_REQUEST, error.to_string()).into_response()
        }
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            "could not resolve the completed questionnaire route",
        )
            .into_response(),
    })?;
    if flagged_codes.iter().any(|code| !route.contains(code)) {
        return Err((StatusCode::BAD_REQUEST,
            "the flagged answers are outside the completed questionnaire route; begin a fresh intake").into_response());
    }
    // Resolve a human label per flagged code from the questionnaire set.
    let labels: std::collections::HashMap<String, String> =
        questionnaire_questions(state, notation_id)
            .await
            .into_iter()
            .collect();
    let flagged = flagged_codes
        .iter()
        .map(|code| webapp::reask::FlaggedQuestion {
            label: labels.get(code).cloned().unwrap_or_else(|| code.clone()),
            code: code.clone(),
        })
        .collect();

    Ok(webapp::reask::ReaskData {
        notation_id: notation_id.to_string(),
        flagged,
        note: request.and_then(|r| r.note),
    })
}

/// POST `/app/lawyer/notations/:id/reask` — save the re-collected answers (lawyer
/// on the client's behalf) and resubmit for review. Each `a:<code>` field
/// carries one re-answer; the write is gated to the flagged set by the
/// shared engine. After saving, fires `intake_resubmitted -> lawyer_review`
/// so the matter returns to the attorney rather than dead-ending.
/// Why resubmitting a re-collected notation failed. Shared by the lawyer
/// `/app/lawyer/notations/{id}/reask` form and the `/app/api/notations/{id}/reask`
/// door.
#[derive(Debug)]
pub enum ResubmitReaskError {
    /// No notation with that id.
    NotationNotFound,
    /// The notation is not parked at the re-collection state.
    NotAwaitingReask,
    /// A flagged question has no non-empty re-collected value; names the code.
    MissingAnswer(String),
    /// A re-collected answer could not be persisted (e.g. a stale flag whose
    /// question is not seeded). The resubmit is refused whole and the matter
    /// stays parked, rather than landing a partial correction.
    AnswerWriteFailed(String),
    /// A flagged question is not on the completed route.
    OffRouteQuestion,
    /// A legacy seed body discarded its questionnaire metadata.
    QuestionnaireAuthorityMissing,
    /// Correcting a branch would require a different question chain.
    QuestionnaireRouteChanged,
    /// A store read or the workflow signal failed.
    Db(String),
}

impl std::fmt::Display for ResubmitReaskError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotationNotFound => write!(f, "notation not found"),
            Self::NotAwaitingReask => write!(f, "notation is not awaiting re-collection"),
            Self::MissingAnswer(code) => write!(
                f,
                "re-collect the flagged answer `{code}` before resubmitting for review"
            ),
            Self::AnswerWriteFailed(e) => {
                write!(f, "a re-collected answer could not be saved: {e}")
            }
            Self::OffRouteQuestion => write!(
                f,
                "re-collect only questions on the completed questionnaire route"
            ),
            Self::QuestionnaireRouteChanged => write!(
                f,
                "this correction changes the questionnaire route; begin a fresh intake"
            ),
            Self::QuestionnaireAuthorityMissing => write!(
                f,
                "{}",
                notation_session::NotationSessionError::QuestionnaireAuthorityMissing
            ),
            Self::Db(e) => write!(f, "database: {e}"),
        }
    }
}

impl std::error::Error for ResubmitReaskError {}

/// Resubmit a re-collected notation for review: validate that every flagged
/// question has a non-empty re-collected value in `answers` (keyed by bare
/// question code), write each answer attributed to `actor`, fire the
/// `intake_resubmitted` transition, and sync the stored state. The one command
/// behind both the lawyer reask form and the REST door. Validates the whole set
/// before writing, so a blank flagged answer refuses the resubmit rather than
/// leaving it partial.
pub async fn resubmit_reask(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn StateMachineRuntime,
    storage: Option<&Arc<dyn cloud::StorageService>>,
    notation_id: Uuid,
    actor: Option<Uuid>,
    answers: &std::collections::BTreeMap<String, String>,
) -> Result<(), ResubmitReaskError> {
    let notation_row = store::notations::find_by_id(application_store, notation_id)
        .await
        .map_err(|e| ResubmitReaskError::Db(e.to_string()))?
        .ok_or(ResubmitReaskError::NotationNotFound)?;
    if notation_row.state != store::reask::REASK_STATE {
        return Err(ResubmitReaskError::NotAwaitingReask);
    }
    let flagged = store::reask::flagged_questions(application_store, notation_id)
        .await
        .map_err(|e| ResubmitReaskError::Db(e.to_string()))?;
    let mut to_write: Vec<(&str, &str)> = Vec::with_capacity(flagged.len());
    for code in &flagged {
        match answers
            .get(code)
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
        {
            Some(value) => to_write.push((code.as_str(), value)),
            None => return Err(ResubmitReaskError::MissingAnswer(code.clone())),
        }
    }
    let corrections = to_write
        .iter()
        .map(|(code, value)| ((*code).to_owned(), (*value).to_owned()))
        .collect();
    notation_session::validate_reask_answers(application_store, storage, notation_id, &corrections)
        .await
        .map_err(|error| match error {
            notation_session::NotationSessionError::QuestionnaireAuthorityMissing => {
                ResubmitReaskError::QuestionnaireAuthorityMissing
            }
            notation_session::NotationSessionError::QuestionNotOnRoute => {
                ResubmitReaskError::OffRouteQuestion
            }
            notation_session::NotationSessionError::QuestionnaireRouteChanged => {
                ResubmitReaskError::QuestionnaireRouteChanged
            }
            error => ResubmitReaskError::AnswerWriteFailed(error.to_string()),
        })?;
    let author = notation_session::AnswerAuthor::lawyer(actor);
    // Each re-collected answer is written independently (Surreal has no
    // cross-write transaction here); a mid-write failure leaves already-written
    // answers in place rather than rolling the set back.
    for (code, value) in &to_write {
        notation_session::record_reask_answer(
            application_store,
            storage,
            notation_id,
            code,
            value,
            None,
            author,
        )
        .await
        .map_err(|e| ResubmitReaskError::AnswerWriteFailed(e.to_string()))?;
    }
    let next = signal_workflow(runtime, notation_id, "intake_resubmitted", None, actor)
        .await
        .map_err(|e| ResubmitReaskError::Db(e.to_string()))?;
    let _ = sync_notation_state(application_store, notation_id, next.as_str()).await;
    Ok(())
}

pub async fn reask_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    session: Option<Extension<SessionData>>,
    Form(fields): Form<std::collections::BTreeMap<String, String>>,
) -> Response {
    // Re-collected answers arrive as `a:<code>=<value>`; strip the prefix so the
    // command sees a map keyed by bare question code.
    let answers: std::collections::BTreeMap<String, String> = fields
        .iter()
        .filter_map(|(k, v)| {
            k.strip_prefix("a:")
                .map(|code| (code.to_string(), v.clone()))
        })
        .collect();
    let acting = resolve_lawyer_actor(&state.application_store, session.as_deref()).await;
    match resubmit_reask(
        &state.application_store,
        state.workflow_runtime.as_ref(),
        Some(&state.storage),
        notation_id,
        acting,
        &answers,
    )
    .await
    {
        Ok(()) => {
            Redirect::to(&format!("/app/lawyer/notations/{notation_id}/review")).into_response()
        }
        Err(ResubmitReaskError::NotationNotFound) => {
            (StatusCode::NOT_FOUND, "notation not found").into_response()
        }
        Err(ResubmitReaskError::NotAwaitingReask) => (
            StatusCode::CONFLICT,
            "notation is not awaiting re-collection",
        )
            .into_response(),
        Err(ResubmitReaskError::MissingAnswer(_)) => (
            StatusCode::BAD_REQUEST,
            "re-collect every flagged answer before resubmitting for review",
        )
            .into_response(),
        Err(ResubmitReaskError::AnswerWriteFailed(_)) => (
            StatusCode::BAD_REQUEST,
            "could not save a re-collected answer",
        )
            .into_response(),
        Err(
            error @ (ResubmitReaskError::QuestionnaireAuthorityMissing
            | ResubmitReaskError::OffRouteQuestion
            | ResubmitReaskError::QuestionnaireRouteChanged),
        ) => (StatusCode::BAD_REQUEST, error.to_string()).into_response(),
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "reask: resubmit failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

/// Re-render a notation's assembled document (template body + custom
/// clauses + answers) to the HTML preview, for the result page.
pub(crate) async fn render_assembled_document(
    deps: &RenderDeps<'_>,
    notation_id: Uuid,
) -> Result<String, WorkflowDriveError> {
    assemble_document(deps, notation_id)
        .await
        .map(|document| document.html)
}

#[derive(Default)]
struct AssembledDocument {
    html: String,
    unanswered: Vec<String>,
    governing_law_defaulted: bool,
    drafting_decisions: Vec<webapp::intake_review::DraftingDecision>,
}

async fn assemble_document(
    deps: &RenderDeps<'_>,
    notation_id: Uuid,
) -> Result<AssembledDocument, WorkflowDriveError> {
    let notation_row = store::notations::find_by_id(deps.application_store, notation_id)
        .await?
        .ok_or(WorkflowDriveError::TemplateMissing(notation_id))?;
    let template_row =
        store::templates::find_by_id(deps.application_store, notation_row.template_id)
            .await?
            .ok_or(WorkflowDriveError::TemplateMissing(notation_id))?;
    let raw_template_body =
        store::templates::body(deps.application_store, deps.storage, &template_row).await?;
    let clauses = store::notation_clauses::for_notation(deps.application_store, notation_id)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    let template_body = store::notation_clauses::splice(&raw_template_body, &clauses);
    // Conditions read stored choice keys (`=NV`); placeholders print labels
    // (`Nevada`). The public preview already splits those maps. Using labels
    // for both dropped every `{{#if state=KEY}}` branch on review and PDF.
    let (keys, labels) =
        build_answer_context(deps.application_store, Some(deps.storage), notation_id).await?;
    require_matter_page_bindings(&template_body, &keys)?;
    let mut drafting_decisions = if notation_row.state == "lawyer_review"
        && template_row.code == "master_services_agreement"
        && template_row.project_id.is_none()
        && template_row.firm_id.is_none()
    {
        msa_drafting_decisions(&raw_template_body, &labels)
    } else {
        Vec::new()
    };
    let entity_signers = notation_row
        .entity_role_signers()
        .map_err(|_| WorkflowDriveError::Db("invalid Entity Role signer snapshot".into()))?;
    if notation_row.state == "lawyer_review" {
        drafting_decisions.extend(entity_signers.iter().map(|signer| {
            webapp::intake_review::DraftingDecision {
                label: format!("Signer from Entity Role ({})", signer.role),
                value: Some(format!("{} · {}", signer.name, signer.entity_name)),
            }
        }));
    }
    let signer_names = entity_signers
        .into_iter()
        .map(|signer| (signer.role, signer.name))
        .collect();
    let unanswered = if notation_row.state == "lawyer_review" {
        rules::final_document::scan(&substitute_template_body(&template_body, &keys, &labels))
            .into_iter()
            .filter_map(|finding| match finding.marker {
                rules::final_document::Marker::Placeholder(code)
                | rules::final_document::Marker::EmptyLoop(code) => Some(code),
                _ => None,
            })
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    } else {
        Vec::new()
    };
    Ok(AssembledDocument {
        html: views::notation::render_filled_in_with_signers(
            &template_body,
            &keys,
            &labels,
            &signer_names,
        ),
        unanswered,
        governing_law_defaulted: labels
            .get(GOVERNING_LAW_DEFAULTED_MARKER)
            .map(String::as_str)
            == Some("true"),
        drafting_decisions,
    })
}

fn msa_drafting_decisions(
    template: &str,
    answers: &BTreeMap<String, String>,
) -> Vec<webapp::intake_review::DraftingDecision> {
    use webapp::intake_review::DraftingDecision;

    let dispute = rules::clauses::pinned_sources(template)
        .into_iter()
        .find(|source| source.starts_with("dispute_resolution@"))
        .map(|source| match source.as_str() {
            "dispute_resolution@1" | "dispute_resolution@2" => {
                format!("AAA arbitration ({source})")
            }
            _ => source,
        });
    let mut decisions = vec![DraftingDecision {
        label: "Dispute resolution".into(),
        value: dispute,
    }];
    decisions.extend(
        [
            ("Arbitration seat", "jurisdiction__seat"),
            ("Governing law", "jurisdiction__law"),
            ("Provider", "entity__company.name"),
            ("Customer", "entity__other_party.name"),
            ("Effective date", "custom_datetime__effective_date"),
            ("Services and orders", "custom_text__business_order"),
            ("Fees", "custom_text__business_fees"),
            ("Support and availability", "custom_text__business_support"),
            (
                "Deliverables and ownership",
                "custom_text__business_deliverables",
            ),
            ("Liability", "custom_text__business_liability"),
            ("Term and renewal", "custom_text__business_term"),
            ("Exit and data return", "custom_text__business_exit"),
        ]
        .into_iter()
        .map(|(label, code)| DraftingDecision {
            label: label.into(),
            value: answers
                .get(code)
                .filter(|answer| !answer.trim().is_empty())
                .cloned(),
        }),
    );
    decisions
}

/// Storage-key convention for the offboarding letter PDF of a notation.
///
/// **The `closing-letter` segment is deliberately frozen at the old
/// spelling — do not rename it to `offboarding-letter`.** Objects are
/// already stored under this prefix, and an object key is not a symbol:
/// renaming it here does not move the bytes, it just stops resolving them,
/// orphaning every offboarding letter already filed. The vocabulary
/// elsewhere says offboarding (see `docs/glossary/`); this one string is
/// a storage address, and addresses only change with a migration that
/// copies the objects first.
#[must_use]
pub fn closing_letter_storage_key(notation_id: Uuid) -> String {
    format!("notations/{notation_id}/closing-letter.pdf")
}

/// Fetch the template `code` bound to a notation, if resolvable. Used
/// to pick the post-questionnaire workflow drive.
async fn notation_template_code(
    application_store: &store::application_store::ApplicationStore,
    notation_id: Uuid,
) -> Option<String> {
    let n = store::notations::find_by_id(application_store, notation_id)
        .await
        .ok()
        .flatten()?;
    let t = store::templates::find_by_id(application_store, n.template_id)
        .await
        .ok()
        .flatten()?;
    Some(t.code)
}

/// Drive the offboarding-letter workflow for an already-walked closing
/// notation:
///
///   close_requested → lawyer_review
///   approved        → generate_pdf__closing_letter  (render + persist)
///   pdf_persisted   → firm_signature__closing_letter
///   signed          → END
///
/// **The two `__closing_letter` step names are deliberately frozen at the
/// old spelling — do not rename them to `__offboarding_letter`.** A DBOS
/// step name is part of a durable journal: an invocation already in flight
/// replays against the names recorded when it started, so renaming one does
/// not rename history, it strands the invocation mid-workflow. The template
/// `code` and the spec file moved to `offboarding__letter`; these two
/// journal keys did not, and they are the reason the spec's `workflow:`
/// block still reads `closing_letter` under an `offboarding__letter` file.
/// Nothing branches on the suffix, so the stale word costs nothing but a
/// comment like this one. Confirming delivery closes the Project.
///
/// The mirror of [`drive_post_questionnaire_workflow`]. The closing letter
/// parks at `lawyer_review` for the Project's lawyer DRI. The firm signature
/// records the firm's signature and does not close the Project; a lawyer
/// confirms delivery to close it. Returns `lawyer_review`.
async fn drive_closing_workflow(
    deps: &RenderDeps<'_>,
    notation_id: Uuid,
    acting: Option<Uuid>,
) -> Result<StateName, WorkflowDriveError> {
    let state = advance_to_lawyer_review(
        deps.application_store,
        deps.runtime,
        deps.storage,
        notation_id,
        acting,
    )
    .await?;
    render_assembled_document(deps, notation_id).await?;
    Ok(state)
}

/// Evaluate data placeholders in the markdown body with the same grammar
/// preview uses, but return plain text suitable for feeding into the Typst
/// compiler. Signature placeholders stay in place for
/// `signature_render::expand_signatures`, so final PDFs process data first
/// and signature anchors second.
pub(crate) fn substitute_template_body(
    body: &str,
    keys: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
) -> String {
    views::notation::fill_with_display(body, keys, labels)
}

/// Assemble a notation template with the default letterhead when a test
/// only needs the body and signature placeholders.
#[cfg(test)]
pub(crate) fn typst_body_from_template(
    body: &str,
    keys: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
    kind: Option<&str>,
) -> String {
    typst_body_with_letterhead(
        body,
        keys,
        labels,
        &template_output(kind),
        &pdf::Letterhead::default(),
    )
}

fn template_output(kind: Option<&str>) -> pdf::OutputFormat {
    kind.and_then(rules::Kind::parse)
        .and_then(|kind| pdf::OutputFormat::parse(kind.default_output()))
        .unwrap_or_default()
}

fn typst_body_with_letterhead(
    body: &str,
    keys: &BTreeMap<String, String>,
    labels: &BTreeMap<String, String>,
    format: &pdf::OutputFormat,
    letterhead: &pdf::Letterhead,
) -> String {
    format!(
        "{}{}",
        format.preamble(letterhead),
        pdf::to_typst(&substitute_template_body(body, keys, labels))
    )
}

/// A letter's letterhead and the Brand it belongs to, recorded on the
/// Notation as the render's provenance.
pub(crate) struct FramedLetterhead {
    pub letterhead: pdf::Letterhead,
    pub brand_key: String,
    /// The Brand's letterhead row revision; `None` for a compiled frame.
    pub revision: Option<String>,
}

/// The letterhead a Project's letter renders on, or `None` for an output
/// format that carries no letterhead: the Project's own Brand's runtime
/// letterhead row — the row `/app/admin/brands` edits and the CLI's local
/// render reads over `GET /app/api/brands/{key}/letterhead` — framed by
/// [`views::brand::runtime_letterhead`], so a Draft renders on the same
/// letterhead on the server and on a lawyer's laptop. A Brand the stores do
/// not know wears its compiled frame, and a Project with no Brand the
/// default Brand's.
pub(crate) async fn project_letterhead(
    application_store: &store::application_store::ApplicationStore,
    assets_storage: &Arc<dyn cloud::StorageService>,
    project_id: Uuid,
    template: &str,
    format: &pdf::OutputFormat,
) -> Result<Option<FramedLetterhead>, WorkflowDriveError> {
    if !matches!(format, pdf::OutputFormat::Letter(_)) {
        return Ok(None);
    }
    let project = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    let brand_key = views::brand::letterhead_brand_key(
        project
            .as_ref()
            .map_or("", |project| project.brand.as_str()),
    )
    .to_owned();
    let template_jurisdiction = rules::frontmatter::extract(template)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "jurisdiction"));
    let jurisdiction = project
        .as_ref()
        .and_then(|project| project.onboarding_jurisdiction.as_deref())
        .or(template_jurisdiction.as_deref())
        .unwrap_or_default();
    let pg = store::postgres::PostgresDb::from_env()
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    let row = store::brand_letterheads::for_brand_key(application_store, &pg, &brand_key)
        .await
        .map_err(|error| WorkflowDriveError::Db(error.to_string()))?;
    let Some(row) = row else {
        let key = views::brand::BrandKey::parse(&brand_key).unwrap_or(views::brand::BrandKey::Neon);
        let mut letterhead = views::brand::letterhead(key).unwrap_or_default();
        if key == views::brand::BrandKey::GuiebShook {
            views::brand::address_guieb_shook_letterhead(&mut letterhead, jurisdiction);
        }
        return Ok(Some(FramedLetterhead {
            letterhead,
            brand_key: key.as_str().to_owned(),
            revision: None,
        }));
    };
    let logo = if views::brand::letterhead_wants_logo(&row) {
        Some(brand_logo(assets_storage, row.logo_object_key.as_deref()).await)
    } else {
        None
    };
    let (letterhead, warning) = views::brand::runtime_letterhead(&row, logo, jurisdiction);
    if let Some(warning) = warning {
        tracing::warn!(brand = %brand_key, "{warning}");
    }
    Ok(Some(FramedLetterhead {
        letterhead,
        brand_key,
        revision: row.updated_at,
    }))
}

/// A Brand's uploaded mark, read from the public assets bucket the site
/// draws it from.
async fn brand_logo(
    assets_storage: &Arc<dyn cloud::StorageService>,
    object_key: Option<&str>,
) -> Result<Vec<u8>, String> {
    let Some(key) = object_key.map(str::trim).filter(|key| !key.is_empty()) else {
        return Err("the Brand has no uploaded mark object".to_string());
    };
    assets_storage
        .get(key)
        .await
        .map(|object| object.bytes)
        .map_err(|error| format!("reading {key}: {error}"))
}

/// The captive `clientUserId` for the client recipient of `notation_id`.
/// It must be replayed verbatim when requesting the embedded recipient
/// view (see [`crate::esign_view`]), so both sides derive it from the
/// notation id rather than storing it.
#[must_use]
pub fn client_user_id(notation_id: Uuid) -> String {
    format!("client-{notation_id}")
}

/// The `email` / `userName` / `clientUserId` triple DocuSign matches a
/// client recipient on.
///
/// Named rather than a `(String, String, Option<String>)` tuple because two
/// adjacent `String`s in positional form is exactly the shape a future
/// caller swaps by accident.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientRecipient {
    pub name: String,
    pub email: String,
    /// `Some` for a captive (embedded) recipient, `None` when the envelope
    /// was emailed. A recipient view is only valid for the captive case —
    /// see [`crate::signature::SignatureProvider::create_recipient_view`].
    pub client_user_id: Option<String>,
}

/// Resolve the client recipient's identity for `notation_id` from the
/// questionnaire answers and the bound Person.
///
/// **One resolution, two call sites.** The send path
/// ([`crate::signature_flow::build_signature_manifest`]) and the view path
/// ([`crate::esign_view`]) must produce the identical triple: DocuSign
/// matches a captive recipient on `email` + `userName` + `clientUserId`,
/// so a name resolved one way at send time and another way at view time
/// is a permanent failure to open the ceremony, not a cosmetic drift.
/// They derived it separately until ENG-557; this function is the single
/// derivation both now call.
///
/// Answer-first, Person-row second: the onboarding letter's questionnaire
/// collects `person__client`, so the answer is the more specific fact when
/// it exists. Emptiness is *not* rejected here — the send path refuses an
/// unresolved signer with the role name in the error, and the view path
/// has no role to name — so each caller applies its own check.
#[must_use]
pub fn resolve_client_recipient(
    notation_id: Uuid,
    ctx: &BTreeMap<String, String>,
    client: Option<&store::persons::Person>,
    captive: bool,
) -> ClientRecipient {
    let answered = |key: &str| ctx.get(key).filter(|s| !s.is_empty()).cloned();
    ClientRecipient {
        name: answered("person__client.name")
            .or_else(|| client.map(|c| c.name.clone()))
            .unwrap_or_default(),
        email: answered("person__client.email")
            .or_else(|| client.map(|c| c.email.clone()))
            .unwrap_or_default(),
        client_user_id: captive.then(|| client_user_id(notation_id)),
    }
}

/// [`resolve_client_recipient`] for a caller that holds only a notation id:
/// read the answers, the bound Person, and the delivery mode, then resolve.
///
/// Frozen intakes use the same scoped answers as a new send. An existing
/// envelope without a frozen definition keeps its identity-only answer lookup:
/// missing body metadata cannot revoke delivery access. This legacy lookup
/// authorizes neither document rendering nor Re-ask, and certifies no artifact freshness.
pub async fn client_recipient_for_notation(
    application_store: &store::application_store::ApplicationStore,
    storage: &Arc<dyn cloud::StorageService>,
    notation_row: &store::notations::Notation,
) -> Result<ClientRecipient, ContextError> {
    let legacy_envelope = notation_row.questionnaire_snapshot.is_none()
        && store::signatures::request_id_for_notation(application_store, notation_row.id)
            .await
            .map_err(|error| ContextError::Db(error.to_string()))?
            .is_some();
    let ctx = if legacy_envelope {
        legacy_client_identity_context(application_store, notation_row.id).await?
    } else {
        render_context_from_answers(application_store, Some(storage), notation_row.id).await?
    };
    let client = store::persons::find_by_id(application_store, notation_row.person_id).await?;
    let captive = notation_row.delivery != store::notations::DELIVERY_EMAILED;
    Ok(resolve_client_recipient(
        notation_row.id,
        &ctx,
        client.as_ref(),
        captive,
    ))
}

/// Identity fields only, retaining the existing latest-answer precedence.
async fn legacy_client_identity_context(
    application_store: &store::application_store::ApplicationStore,
    notation_id: Uuid,
) -> Result<BTreeMap<String, String>, ContextError> {
    let answers = store::answers::for_notation(application_store, notation_id)
        .await
        .map_err(|error| ContextError::Db(error.to_string()))?;
    let mut context = BTreeMap::new();
    for answer in answers
        .iter()
        .filter(|answer| answer.state_name.as_deref() == Some("person__client"))
    {
        insert_dotted_answer_fields(&mut context, "person__client", &answer.value);
    }
    Ok(context)
}

/// The declared signer role a provider recipient id names. The manifest
/// sends each declared role as recipient `routing_order`, counted from 1 in
/// the template's `signers:` order (see
/// [`crate::signature_flow::build_signature_manifest`]), so
/// this reads that same order back. `None` for an id that names no declared
/// role, or a template whose signer set does not parse.
#[must_use]
pub fn signer_role_for_recipient(template_source: &str, recipient_id: &str) -> Option<String> {
    let position = recipient_id.parse::<usize>().ok()?.checked_sub(1)?;
    rules::signer_set(template_source)
        .ok()?
        .roles()
        .nth(position)
        .map(str::to_string)
}

/// Display labels for recipient resolution and review indicators. Body
/// rendering takes condition keys and labels from one answer projection.
async fn render_context_from_answers(
    application_store: &store::application_store::ApplicationStore,
    storage: Option<&Arc<dyn cloud::StorageService>>,
    notation_id: Uuid,
) -> Result<BTreeMap<String, String>, ContextError> {
    build_answer_context(application_store, storage, notation_id)
        .await
        .map(|(_, labels)| labels)
}

/// Whether a choice answer renders as its human label (documents, preview)
/// or its stored key (government-form radio fill).
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChoiceRendering {
    Labels,
    Keys,
}

/// A body-context read that failed before a document could be assembled.
#[derive(Debug, thiserror::Error)]
pub enum ContextError {
    #[error("database: {0}")]
    Db(String),
    #[error(transparent)]
    Person(#[from] store::persons::PersonError),
    #[error("questionnaire: {0}")]
    Questionnaire(#[source] Box<notation_session::NotationSessionError>),
    #[error("the Project Brand's Matter Page origin could not be verified")]
    MatterPageOrigin,
}

const MATTER_PAGE_URL: &str = "project.matter_page_url";
const PROJECT_HOST: &str = "project.host";

fn matter_page_bindings(brand: &str, code: &str, base: &str) -> Option<(String, String)> {
    let origin = crate::client_portal::project_origin(brand, base)?;
    let url = url::Url::parse(&origin).ok()?;
    let host = url[url::Position::BeforeHost..url::Position::AfterPort].to_owned();
    Some((format!("{origin}/portal/projects/{code}"), host))
}

fn set_matter_page_bindings(
    context: &mut BTreeMap<String, String>,
    matter_page: Option<&(String, String)>,
) {
    context.remove(MATTER_PAGE_URL);
    context.remove(PROJECT_HOST);
    if let Some((url, host)) = matter_page {
        context.insert(MATTER_PAGE_URL.into(), url.clone());
        context.insert(PROJECT_HOST.into(), host.clone());
    }
}

/// Refuse an unresolved origin when the pinned document uses either reserved binding.
pub(crate) fn require_matter_page_bindings(
    document: &str,
    context: &BTreeMap<String, String>,
) -> Result<(), ContextError> {
    if context.contains_key(MATTER_PAGE_URL) {
        return Ok(());
    }
    let markdown = rules::frontmatter::split(document).map_or(document, |(_, body)| body);
    let used = markdown.split("{{").skip(1).any(|token| {
        let Some((token, _)) = token.split_once("}}") else {
            return false;
        };
        let token = token.trim();
        let key = token
            .strip_prefix("#if ")
            .or_else(|| token.strip_prefix("else if "))
            .map_or(token, |condition| {
                condition.split('=').next().unwrap_or_default()
            });
        matches!(key.trim(), MATTER_PAGE_URL | PROJECT_HOST)
    });
    if used {
        Err(ContextError::MatterPageOrigin)
    } else {
        Ok(())
    }
}

/// Condition keys and display labels derived from one scoped answer read.
pub(crate) async fn build_answer_context(
    application_store: &store::application_store::ApplicationStore,
    storage: Option<&Arc<dyn cloud::StorageService>>,
    notation_id: Uuid,
) -> Result<(BTreeMap<String, String>, BTreeMap<String, String>), ContextError> {
    let projection =
        notation_session::render_answer_projection(application_store, storage, notation_id)
            .await
            .map_err(|error| ContextError::Questionnaire(Box::new(error)))?;
    let notation = &projection.notation;
    let mut keys = context_from_answers(
        &projection.answers,
        &projection.codes,
        &BTreeMap::new(),
        |state| projection.declares_state(state),
    );
    let mut labels = context_from_answers(
        &projection.answers,
        &projection.codes,
        projection.choices(),
        |state| projection.declares_state(state),
    );
    let person = if projection.includes_state("person__client") {
        store::persons::find_by_id(application_store, notation.person_id).await?
    } else {
        None
    };
    // A picked person answer carries the referenced row's id in its
    // envelope; resolve it to the Person row's identity fields for the
    // declared signer defaults (`person__<role>.email`).
    fill_picked_person_fields(application_store, &projection, &mut keys, &mut labels).await?;

    let project = store::projects::find_by_id(application_store, notation.project_id)
        .await
        .map_err(|error| ContextError::Db(error.to_string()))?;
    let firm = project
        .as_ref()
        .and_then(|project| firm_legal_name_for_brand(&project.brand));
    let portal_url = project
        .as_ref()
        .and_then(|project| views::brand::BrandKey::parse(project.brand.trim()))
        .map(views::brand::BrandKey::client_portal_href);
    let matter_page = project.as_ref().and_then(|project| {
        matter_page_bindings(
            &project.brand,
            &project.code,
            &crate::openapi::base_url_for(None),
        )
    });
    let (frozen_client_dri, client_dri) = client_dri_context(
        application_store,
        notation,
        project
            .as_ref()
            .and_then(|project| project.client_dri_person_id),
    )
    .await?;
    let declared_template =
        declared_template_body(application_store, storage, notation.template_id).await;
    for (ctx, rendering) in [
        (&mut keys, ChoiceRendering::Keys),
        (&mut labels, ChoiceRendering::Labels),
    ] {
        set_matter_page_bindings(ctx, matter_page.as_ref());
        if let Some(frozen) = &frozen_client_dri {
            fill_frozen_client_dri(ctx, frozen);
        }
        if let Some(person) = &person {
            ctx.entry("person__client.email".to_string())
                .or_insert_with(|| person.email.clone());
            ctx.entry("person__client.name".to_string())
                .or_insert_with(|| person.name.clone());
        }
        if let Some(jurisdiction) = project
            .as_ref()
            .and_then(|project| project.onboarding_jurisdiction.as_ref())
        {
            ctx.entry("project.onboarding_jurisdiction".to_string())
                .or_insert_with(|| jurisdiction.clone());
        }
        if let Some(client_dri) = &client_dri {
            fill_live_client_dri(ctx, client_dri);
        }
        if let Some(name) = &firm {
            ctx.entry("firm.legal_name".to_string())
                .or_insert_with(|| name.clone());
        }
        if let Some(url) = &portal_url {
            ctx.insert("firm.portal_url".to_string(), url.clone());
        }
        if let Some(body) = declared_template.as_deref() {
            honor_draft_jurisdiction(ctx, body, rendering);
        }
        if !projection.declares_state(GOVERNING_LAW_CONTEXT_KEY)
            || projection.includes_state(GOVERNING_LAW_CONTEXT_KEY)
        {
            default_governing_law(ctx, rendering);
        }
    }
    Ok((keys, labels))
}

async fn client_dri_context(
    application_store: &store::application_store::ApplicationStore,
    notation: &store::notations::Notation,
    current_client_dri_id: Option<Uuid>,
) -> Result<
    (
        Option<store::notations::ClientDriSnapshot>,
        Option<store::persons::Person>,
    ),
    ContextError,
> {
    let frozen = notation
        .client_dri()
        .map_err(|error| ContextError::Db(format!("Client DRI snapshot: {error}")))?;
    if let Some(frozen) = frozen {
        if frozen.person_id != notation.person_id && !notation.is_counsel_preview() {
            return Err(ContextError::Db(
                "Client DRI snapshot does not match the Notation respondent".into(),
            ));
        }
        return Ok((Some(frozen), None));
    }
    let person = match current_client_dri_id {
        Some(person_id) => store::persons::find_by_id(application_store, person_id).await?,
        None => None,
    };
    Ok((None, person))
}

fn fill_live_client_dri(context: &mut BTreeMap<String, String>, person: &store::persons::Person) {
    for (key, value) in [
        ("project.client_dri", &person.name),
        ("project.client_dri.name", &person.name),
        ("project.client_dri.email", &person.email),
        ("client_dri.name", &person.name),
        ("client_dri.email", &person.email),
    ] {
        context.entry(key.into()).or_insert_with(|| value.clone());
    }
}

fn fill_frozen_client_dri(
    context: &mut BTreeMap<String, String>,
    frozen: &store::notations::ClientDriSnapshot,
) {
    if let Some(name) = frozen.fields.get("name") {
        context.insert("client_dri".into(), name.clone());
        context.insert("project.client_dri".into(), name.clone());
        context
            .entry("person__client.name".into())
            .or_insert_with(|| name.clone());
    }
    if let Some(email) = frozen.fields.get("email") {
        context
            .entry("person__client.email".into())
            .or_insert_with(|| email.clone());
    }
    for (field, value) in &frozen.fields {
        context.insert(format!("client_dri.{field}"), value.clone());
        context.insert(format!("project.client_dri.{field}"), value.clone());
    }
}

#[test]
fn an_opt_in_draft_and_its_recipient_use_the_same_frozen_identity() {
    let frozen = store::notations::ClientDriSnapshot {
        person_id: Uuid::new_v4(),
        fields: BTreeMap::from([
            ("name".into(), "Example Client".into()),
            ("given_name".into(), "Example".into()),
            ("email".into(), "client@example.test".into()),
        ]),
    };
    let mut context = BTreeMap::new();
    fill_frozen_client_dri(&mut context, &frozen);
    assert_eq!(context["client_dri"], "Example Client");
    assert_eq!(context["project.client_dri.given_name"], "Example");
    let recipient = resolve_client_recipient(Uuid::new_v4(), &context, None, false);
    assert_eq!(recipient.name, "Example Client");
    assert_eq!(recipient.email, "client@example.test");

    context.insert("person__client.email".into(), "named@example.test".into());
    fill_frozen_client_dri(&mut context, &frozen);
    assert_eq!(
        resolve_client_recipient(Uuid::new_v4(), &context, None, false).email,
        "named@example.test"
    );
}

/// Surface the identity of every picked person answer as dotted context
/// keys. A reference answer stores the picked row's id in its envelope
/// (see `answer_value_for_state`); resolving that id to the Person row
/// yields `<state>.name` and `<state>.email`. The declared signer
/// defaults bind to `person__<role>.email`, and a non-client signer has
/// no bound row of its own — its identity is the person the
/// questionnaire picked. Entries fill gaps: a dotted key the envelope's
/// own expansion already surfaced keeps its value.
async fn fill_picked_person_fields(
    application_store: &store::application_store::ApplicationStore,
    projection: &workflows::notation_session::RenderAnswerProjection,
    keys: &mut BTreeMap<String, String>,
    labels: &mut BTreeMap<String, String>,
) -> Result<(), ContextError> {
    for answer in &projection.answers {
        let Some(state) = answer.state_name.as_deref() else {
            continue;
        };
        if !state.starts_with("person__") {
            continue;
        }
        let Some(id) = answer
            .value
            .get("id")
            .and_then(serde_json::Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
        else {
            continue;
        };
        if let Some(person) = store::persons::find_by_id(application_store, id).await? {
            for ctx in [&mut *keys, &mut *labels] {
                ctx.entry(format!("{state}.email"))
                    .or_insert_with(|| person.email.clone());
                ctx.entry(format!("{state}.name"))
                    .or_insert_with(|| person.name.clone());
            }
        }
    }
    Ok(())
}

/// Fill-context key for the governing-law answer. A stored choice (including
/// an explicit Nevada) occupies this key with no sibling marker.
const GOVERNING_LAW_CONTEXT_KEY: &str = "custom_single_choice__governing_law";
/// Sibling of [`GOVERNING_LAW_CONTEXT_KEY`]: present only when Nevada was
/// filled because the intake never stored an answer. Not a fourth choice.
const GOVERNING_LAW_DEFAULTED_MARKER: &str = "custom_single_choice__governing_law.defaulted";

/// Default the fillable governing-law clause to Nevada when the intake never
/// captured it — e.g. an in-flight product-retainer notation whose frozen
/// questionnaire graph predates the fillable governing-law clause (#363), so
/// it walked straight from `project__engagement` to `END` and never stored a
/// `custom_single_choice__governing_law` answer. The retainer body references
/// `{{custom_single_choice__governing_law}}`, so a missing answer would
/// otherwise render the raw placeholder in a binding document. Answers always
/// win — only a gap is filled. A gap fill records
/// [`GOVERNING_LAW_DEFAULTED_MARKER`] beside the Nevada value so a chosen
/// Nevada and a defaulted Nevada stay distinct in the fill context.
/// The Firm's legal name behind `brand`, from the compiled Brand registry.
/// An unknown key or a Brand with no legal person fills nothing.
fn firm_legal_name_for_brand(brand: &str) -> Option<String> {
    let key = views::brand::BrandKey::parse(brand.trim())?;
    let name = key
        .resolve_branding(&views::brand::DEFAULT_BRANDING)
        .firm
        .legal_entity
        .trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

async fn offboarding_review_for(
    state: &AdminState,
    notation: &store::notations::Notation,
) -> (Option<String>, bool) {
    let template = store::templates::find_by_id(&state.application_store, notation.template_id)
        .await
        .ok()
        .flatten();
    offboarding_review(template.as_ref(), &notation.state)
}

fn offboarding_review(
    template: Option<&store::templates::Template>,
    state: &str,
) -> (Option<String>, bool) {
    let offboarding =
        template.is_some_and(|template| template.kind.as_deref() == Some("offboarding"));
    let title = template.and_then(|template| {
        (offboarding && !template.title.is_empty()).then(|| template.title.clone())
    });
    (title, offboarding && state == "END")
}

async fn declared_template_body(
    application_store: &store::application_store::ApplicationStore,
    storage: Option<&Arc<dyn cloud::StorageService>>,
    template_id: Uuid,
) -> Option<String> {
    let storage = storage?;
    let template = store::templates::find_by_id(application_store, template_id)
        .await
        .ok()
        .flatten()?;
    store::templates::body(application_store, storage, &template)
        .await
        .ok()
}

/// A draft's `jurisdiction` is the governing law when intake stored none.
/// The value is the draft's choice, so it carries no Nevada-default marker.
fn honor_draft_jurisdiction(
    ctx: &mut BTreeMap<String, String>,
    template: &str,
    rendering: ChoiceRendering,
) {
    if ctx.contains_key(GOVERNING_LAW_CONTEXT_KEY) {
        return;
    }
    let Some(code) = rules::frontmatter::extract(template)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "jurisdiction"))
        .map(|code| code.trim().to_string())
        .filter(|code| !code.is_empty())
    else {
        return;
    };
    let value = match rendering {
        ChoiceRendering::Keys => code.to_ascii_lowercase(),
        ChoiceRendering::Labels => store::courts::jurisdiction_name(&code).unwrap_or(code),
    };
    ctx.insert(GOVERNING_LAW_CONTEXT_KEY.to_string(), value);
}

fn default_governing_law(ctx: &mut BTreeMap<String, String>, rendering: ChoiceRendering) {
    let nevada = match rendering {
        ChoiceRendering::Labels => "Nevada",
        ChoiceRendering::Keys => "nevada",
    };
    if ctx.contains_key(GOVERNING_LAW_CONTEXT_KEY) {
        return;
    }
    ctx.insert(GOVERNING_LAW_CONTEXT_KEY.to_string(), nevada.to_string());
    ctx.insert(
        GOVERNING_LAW_DEFAULTED_MARKER.to_string(),
        "true".to_string(),
    );
}

/// Key notation-scoped answer rows into the placeholder context. Pure (no
/// DB) so the keying is unit-tested directly. Rows arrive in ascending-id
/// (answer) order, so the last answer for any key wins — append-only
/// latest-answer-wins, both for a re-answered state and for the bare code.
fn context_from_answers(
    answers: &[store::answers::Answer],
    code_by_id: &BTreeMap<Uuid, String>,
    choices: &BTreeMap<String, BTreeMap<String, String>>,
    declares_state: impl Fn(&str) -> bool,
) -> BTreeMap<String, String> {
    let mut ctx = BTreeMap::new();
    for a in answers {
        let code = code_by_id.get(&a.question_id);
        let raw = store::answers::display_value(&a.value);
        // A single/multiple-choice answer stores the choice *key*; render
        // its human *label* wherever a `{{state}}` / `{{code}}` placeholder
        // shows it; AcroForm callers omit labels and retain raw keys. Keyed on the
        // answer's full state, so the right question's options resolve;
        // falls back to the raw value for a free-text answer.
        let display = a
            .state_name
            .as_deref()
            .or(code.map(String::as_str))
            .and_then(|state| workflows::choice_label(choices, state, &raw))
            .unwrap_or_else(|| raw.clone());
        // A compatibility alias must not impersonate a separately declared question.
        if let Some(code) = code.filter(|code| {
            !declares_state(code)
                || a.state_name
                    .as_deref()
                    .is_none_or(|state| state == code.as_str())
        }) {
            ctx.insert(code.clone(), display.clone());
        }
        // Full `<type>__<role>` state → this answer (for `{{type__role}}`),
        // falling back to the bare code when the answer carries no role.
        // Storing the state on the row is what stops two records of one
        // type collapsing — no insertion-order alignment needed.
        if let Some(key) = a.state_name.clone().or_else(|| code.cloned()) {
            ctx.insert(key.clone(), display);
            insert_dotted_answer_fields(&mut ctx, &key, &a.value);
        }
    }
    ctx
}

fn insert_dotted_answer_fields(
    ctx: &mut BTreeMap<String, String>,
    key: &str,
    value: &serde_json::Value,
) {
    let Some(fields) = value.as_object() else {
        return;
    };
    for (field, value) in fields {
        if field == "value" {
            continue;
        }
        ctx.insert(format!("{key}.{field}"), json_scalar(value));
    }
}

fn json_scalar(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Bool(b) => b.to_string(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Null => String::new(),
        other => other.to_string(),
    }
}

pub(crate) async fn sync_notation_state(
    application_store: &store::application_store::ApplicationStore,
    notation_id: Uuid,
    new_state: &str,
) -> Result<(), String> {
    store::notations::update_state(application_store, notation_id, new_state)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// The linear fallback question order when the notation's frozen
/// snapshot cannot be read: the bundled retainer spec, which is linear
/// (`_` edge from BEGIN to END). The route-aware order lives in
/// `workflows::notation_session::questionnaire_chain_for_notation` —
/// `walker_progress` prefers it, so a branched questionnaire's progress
/// tracks the answers recorded so far; this helper never sees a branch.
fn questionnaire_chain(spec: &workflows::QuestionnaireSpec) -> Vec<StateName> {
    let mut order: Vec<StateName> = Vec::new();
    let mut here = StateName::begin();
    while let Some(next) = spec
        .transitions_from(&here)
        .and_then(|t| t.lookup("_"))
        .cloned()
    {
        if next == StateName::end() || order.contains(&next) {
            break;
        }
        order.push(next.clone());
        here = next;
    }
    order
}

/// Progress `(current, total)` for the walker's chrome, plus the ordered
/// chain itself — the same `StepList` a `QuestionStage` renders — sourced
/// from the notation's frozen questionnaire snapshot — the scoped
/// questionnaire the client actually answers when the pinned template
/// carried its own blob, not the compile-time bundled spec. Falls back to
/// the shipped retainer spec held in `AppState` if the snapshot can't be
/// read, so the retainer flow is unchanged.
async fn walker_progress(
    state: &AdminState,
    notation_id: Uuid,
    current_state: &StateName,
) -> (usize, usize, Vec<StateName>) {
    let order = match notation_session::questionnaire_chain_for_notation(
        &state.application_store,
        Some(&state.storage),
        notation_id,
    )
    .await
    {
        Ok(codes) => codes
            .into_iter()
            .map(|c| StateName::from(c.as_str()))
            .collect(),
        Err(_) => questionnaire_chain(&state.retainer_intake_questionnaire),
    };
    let (position, total) = progress_from_chain(&order, current_state);
    (position, total, order)
}

/// Humanize a questionnaire state's `<type>__<role>` grammar into a short
/// `StepList` marker label — `address__principal_office` → "Principal
/// office", `entity` → "Entity" (no `__`, so the whole name is humanized).
pub(crate) fn humanize_state_label(code: &str) -> String {
    let role = code.rsplit("__").next().unwrap_or(code);
    let mut label = role.replace('_', " ");
    if let Some(first) = label.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    label
}

/// The chain as `StepList` entries, one per question state.
pub(crate) fn step_metas(order: &[StateName]) -> Vec<webapp::components::StepMeta> {
    order
        .iter()
        .map(|s| webapp::components::StepMeta::new(s.as_str(), humanize_state_label(s.as_str())))
        .collect()
}

/// Progress `(current, total)` for a `current_state` within an ordered
/// question chain (BEGIN → … → END, minus the terminals). Takes the chain
/// rather than a spec so the walker can feed it the chain sourced from the
/// notation's frozen snapshot — the scoped questionnaire the client actually
/// answers — rather than re-deriving it from the template code.
fn progress_from_chain(order: &[StateName], current_state: &StateName) -> (usize, usize) {
    let total = order.len();
    let current = if current_state == &StateName::begin() {
        1
    } else {
        order
            .iter()
            .position(|s| s == current_state)
            .map_or(total, |i| i + 2)
            .min(total)
    };
    (current, total)
}

#[cfg(test)]
mod tests {
    use super::{
        context_from_answers, firm_legal_name_for_brand, progress_from_chain, questionnaire_chain,
        substitute_template_body, typst_body_from_template,
    };
    use axum::http::StatusCode;
    use std::collections::BTreeMap;
    use uuid::Uuid;
    use workflows::{retainer_intake_questionnaire, StateName};

    #[test]
    fn a_declared_brand_supplies_its_firm_legal_name() {
        let neon = firm_legal_name_for_brand("neon").expect("the default Brand names its Firm");
        assert_eq!(
            neon,
            views::brand::BrandKey::Neon
                .resolve_branding(&views::brand::DEFAULT_BRANDING)
                .firm
                .legal_entity
        );
        assert!(firm_legal_name_for_brand("not-a-brand").is_none());
        assert!(firm_legal_name_for_brand("").is_none());
    }

    #[test]
    fn review_path_refuses_ambiguous_and_action_required_intake() {
        for yaml in [
            "workflow:\n  BEGIN: { created: lawyer_review, submitted: lawyer_review }\n  lawyer_review: { approved: END }\n",
            "workflow:\n  BEGIN: { created: generate_pdf__engagement_pdf }\n  generate_pdf__engagement_pdf: { rendered: lawyer_review }\n  lawyer_review: { approved: END }\n",
            "workflow:\n  BEGIN: { created: intake_persisted__client }\n  intake_persisted__client: { ready: intake_persisted__other }\n  intake_persisted__other: { ready: lawyer_review }\n  lawyer_review: { approved: END }\n",
        ] {
            let spec = workflows::workflow_spec_from_yaml(yaml).unwrap();
            assert!(
                super::review_path(&spec).is_err(),
                "unsupported intake path must be refused before runtime start"
            );
        }
    }

    #[test]
    fn msa_summary_matches_the_pinned_render_and_exposes_unanswered_terms() {
        let template = rules::clauses::compile(include_str!(
            "../../templates/notations/neon_law/master_services_agreement.md"
        ))
        .unwrap();
        let answers = std::collections::BTreeMap::from([
            ("jurisdiction__seat".into(), "Nevada".into()),
            (
                "custom_text__business_fees".into(),
                "Fixed monthly fee".into(),
            ),
            ("custom_text__business_liability".into(), " ".into()),
        ]);
        let decisions = super::msa_drafting_decisions(&template, &answers);
        let value = |label: &str| {
            decisions
                .iter()
                .find(|decision| decision.label == label)
                .expect("decision must be present")
                .value
                .as_deref()
        };

        assert_eq!(
            value("Dispute resolution"),
            Some("AAA arbitration (dispute_resolution@1)")
        );
        assert_eq!(value("Arbitration seat"), Some("Nevada"));
        assert_eq!(value("Fees"), Some("Fixed monthly fee"));
        assert_eq!(value("Liability"), None);
        let html = views::notation::render_filled_in_with_display(&template, &answers, &answers);
        assert!(html.contains("final and binding arbitration"));
        assert!(html.contains("seated in Nevada"));
        assert!(html.contains("Fixed monthly fee"));
    }

    /// Build an answer row carrying `state_name` and a primitive value, as
    /// the walker write sites now do.
    fn answer_row(question_id: Uuid, state_name: &str, value: &str) -> store::answers::Answer {
        record_answer_row(question_id, state_name, store::answers::primitive(value))
    }

    fn record_answer_row(
        question_id: Uuid,
        state_name: &str,
        value: serde_json::Value,
    ) -> store::answers::Answer {
        store::answers::Answer {
            id: Uuid::now_v7(),
            question_id,
            person_id: Uuid::nil(),
            notation_id: Some(Uuid::nil()),
            state_name: Some(state_name.to_string()),
            value,
            source: store::answers::SOURCE_LAWYER.to_string(),
            authored_by_person_id: None,
            expires_at: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn progress_for_begin_is_step_1() {
        // Seven questions: entity, principal office, client identity,
        // engagement name, engagement start date, engagement scope,
        // governing law (N120 grounded the four bare placeholders the
        // retainer body used to leave undeclared).
        let spec = retainer_intake_questionnaire();
        assert_eq!(
            progress_from_chain(&questionnaire_chain(&spec), &StateName::begin()),
            (1, 7)
        );
    }

    #[test]
    fn progress_for_client_state_is_step_2() {
        // After answering the entity question, the next question is the
        // entity's principal office — the walker should display "step 2 of
        // 7."
        let spec = retainer_intake_questionnaire();
        assert_eq!(
            progress_from_chain(&questionnaire_chain(&spec), &StateName::from("entity")),
            (2, 7)
        );
    }

    #[test]
    fn progress_for_last_answered_question_caps_at_total() {
        let spec = retainer_intake_questionnaire();
        assert_eq!(
            progress_from_chain(
                &questionnaire_chain(&spec),
                &StateName::from("custom_single_choice__governing_law")
            ),
            (7, 7)
        );
    }

    #[test]
    fn matter_page_bindings_follow_the_project_brand_and_require_a_verified_origin() {
        let base = "https://www.vestaestateplanning.com";
        let code = "sample-matter";
        let body = "Read {{project.matter_page_url}} on {{project.host}}.";
        // Production frames each Brand on its own host; staging serves
        // every Brand on its one host.
        for (base, brand, host) in [
            (base, "vesta", "www.vestaestateplanning.com"),
            (base, "delete-your-data", "www.deleteyourdata.com"),
            (
                "https://www.neonlaw.com",
                "delete-your-data",
                "www.neonlaw.com",
            ),
        ] {
            let (matter_url, matter_host) = super::matter_page_bindings(brand, code, base).unwrap();
            let context = BTreeMap::from([
                (super::MATTER_PAGE_URL.into(), matter_url),
                (super::PROJECT_HOST.into(), matter_host),
            ]);
            super::require_matter_page_bindings(body, &context).unwrap();
            let actual = super::substitute_template_body(body, &context, &context);
            assert_eq!(
                actual,
                format!("Read https://{host}/portal/projects/{code} on {host}.")
            );
        }
        assert!(super::matter_page_bindings("unknown", code, base).is_none());
        assert!(
            super::matter_page_bindings("vesta", code, "https://unknown.example.test").is_none()
        );
        let empty = BTreeMap::new();
        assert!(matches!(
            super::require_matter_page_bindings(body, &empty),
            Err(super::ContextError::MatterPageOrigin)
        ));
        assert!(super::require_matter_page_bindings("Legacy body.", &empty).is_ok());
    }

    #[test]
    fn context_keys_role_state_and_bare_code() {
        // One `entity__company` answer keys both its full state and the
        // bare `entity` code for a `{{entity}}` placeholder.
        let entity_q = Uuid::now_v7();
        let code_by_id = BTreeMap::from([(entity_q, "entity".to_string())]);
        let answers = [answer_row(entity_q, "entity__company", "Libra LLC")];

        let ctx = context_from_answers(&answers, &code_by_id, &BTreeMap::new(), |_| false);

        assert_eq!(
            ctx.get("entity__company").map(String::as_str),
            Some("Libra LLC")
        );
        assert_eq!(ctx.get("entity").map(String::as_str), Some("Libra LLC"));
    }

    #[test]
    fn context_renders_single_choice_answers_as_labels_not_keys() {
        // A single-choice answer stores the choice *key* (`five_year`); the
        // render context must surface its *label* so the document reads
        // "Five years as a permanent resident", not "five_year". Keyed on
        // the answer's state, the choice metadata resolves via the
        // custom-question key (`eligibility_basis`).
        let basis_q = Uuid::now_v7();
        let code_by_id = BTreeMap::from([(basis_q, "custom_single_choice".to_string())]);
        let answers = [answer_row(
            basis_q,
            "custom_single_choice__eligibility_basis",
            "five_year",
        )];
        let choices = BTreeMap::from([(
            "eligibility_basis".to_string(),
            BTreeMap::from([(
                "five_year".to_string(),
                "Five years as a permanent resident".to_string(),
            )]),
        )]);

        let ctx = context_from_answers(&answers, &code_by_id, &choices, |_| false);

        assert_eq!(
            ctx.get("custom_single_choice__eligibility_basis")
                .map(String::as_str),
            Some("Five years as a permanent resident"),
        );
        // A free-text answer with no choice metadata falls back to the raw
        // value — unaffected by the label lookup.
        let text_q = Uuid::now_v7();
        let text_answers = [answer_row(text_q, "custom_text__time_outside_us", "45")];
        let text_ctx = context_from_answers(
            &text_answers,
            &BTreeMap::from([(text_q, "custom_text".to_string())]),
            &choices,
            |_| false,
        );
        assert_eq!(
            text_ctx
                .get("custom_text__time_outside_us")
                .map(String::as_str),
            Some("45"),
        );
    }

    #[test]
    fn context_keeps_single_choice_keys_for_form_fill_context() {
        // AcroForm fill paths pass no choice-label metadata into the pure
        // context builder, so a radio group receives the stored on-state key
        // instead of the human label used by Typst previews/documents.
        let basis_q = Uuid::now_v7();
        let code_by_id = BTreeMap::from([(basis_q, "custom_single_choice".to_string())]);
        let answers = [answer_row(
            basis_q,
            "custom_single_choice__eligibility_basis",
            "five_year",
        )];

        let ctx = context_from_answers(&answers, &code_by_id, &BTreeMap::new(), |_| false);

        assert_eq!(
            ctx.get("custom_single_choice__eligibility_basis")
                .map(String::as_str),
            Some("five_year"),
        );
        assert_eq!(
            ctx.get("custom_single_choice").map(String::as_str),
            Some("five_year"),
        );
    }

    #[test]
    fn governing_law_defaults_to_nevada_only_when_unanswered() {
        use super::{default_governing_law, ChoiceRendering};

        // A frozen intake that predates the fillable clause never stored a
        // governing_law answer. Document rendering (Labels) defaults to the
        // Nevada *label* so the binding retainer never shows the raw
        // `{{custom_single_choice__governing_law}}` placeholder.
        let mut labels = BTreeMap::new();
        default_governing_law(&mut labels, ChoiceRendering::Labels);
        assert_eq!(
            labels
                .get("custom_single_choice__governing_law")
                .map(String::as_str),
            Some("Nevada"),
        );
        assert_eq!(
            labels
                .get("custom_single_choice__governing_law.defaulted")
                .map(String::as_str),
            Some("true"),
        );

        // Form-fill (Keys) defaults to the stored *value*.
        let mut keys = BTreeMap::new();
        default_governing_law(&mut keys, ChoiceRendering::Keys);
        assert_eq!(
            keys.get("custom_single_choice__governing_law")
                .map(String::as_str),
            Some("nevada"),
        );
        assert_eq!(
            keys.get("custom_single_choice__governing_law.defaulted")
                .map(String::as_str),
            Some("true"),
        );

        // Answers win: a captured choice is never overwritten by the default.
        let mut answered = BTreeMap::from([(
            "custom_single_choice__governing_law".to_string(),
            "California".to_string(),
        )]);
        default_governing_law(&mut answered, ChoiceRendering::Labels);
        assert_eq!(
            answered
                .get("custom_single_choice__governing_law")
                .map(String::as_str),
            Some("California"),
        );
        assert!(!answered.contains_key("custom_single_choice__governing_law.defaulted"));

        // A chosen Nevada is the same fill value as the default, and must
        // still omit the defaulted marker.
        let mut chosen_nevada = BTreeMap::from([(
            "custom_single_choice__governing_law".to_string(),
            "Nevada".to_string(),
        )]);
        default_governing_law(&mut chosen_nevada, ChoiceRendering::Labels);
        assert_eq!(
            chosen_nevada
                .get("custom_single_choice__governing_law")
                .map(String::as_str),
            Some("Nevada"),
        );
        assert!(!chosen_nevada.contains_key("custom_single_choice__governing_law.defaulted"));
    }

    #[test]
    fn a_draft_jurisdiction_is_governing_law_without_the_nevada_default() {
        use super::{honor_draft_jurisdiction, ChoiceRendering};
        let template = "---\njurisdiction: WA\n---\nDear client\n";
        let mut labels = BTreeMap::new();
        honor_draft_jurisdiction(&mut labels, template, ChoiceRendering::Labels);
        assert_eq!(
            labels
                .get("custom_single_choice__governing_law")
                .map(String::as_str),
            Some("Washington")
        );
        assert!(!labels.contains_key("custom_single_choice__governing_law.defaulted"));
        let mut keys = BTreeMap::new();
        honor_draft_jurisdiction(&mut keys, template, ChoiceRendering::Keys);
        assert_eq!(
            keys.get("custom_single_choice__governing_law")
                .map(String::as_str),
            Some("wa")
        );
    }

    #[test]
    fn context_expands_singular_record_answer_fields() {
        let person_q = Uuid::now_v7();
        let code_by_id = BTreeMap::from([(person_q, "person".to_string())]);
        let answers = [record_answer_row(
            person_q,
            "person__client",
            serde_json::json!({
                "id": Uuid::now_v7(),
                "name": "Libra",
                "email": "libra@example.com",
            }),
        )];

        let ctx = context_from_answers(&answers, &code_by_id, &BTreeMap::new(), |_| false);

        assert_eq!(
            ctx.get("person__client.name").map(String::as_str),
            Some("Libra")
        );
        assert_eq!(
            ctx.get("person__client.email").map(String::as_str),
            Some("libra@example.com")
        );
    }

    #[test]
    fn final_document_payload_uses_shared_data_evaluator_before_signature_anchors() {
        let body = "Client: {{person__client.name}}\n\
Members:\n{{#for m in people__members}}- {{m.name}} from {{m.city}}\n{{/for}}\n\
Sign: {{client.signature}}";
        let ctx = BTreeMap::from([
            ("person__client.name".to_string(), "Libra Prime".to_string()),
            (
                "people__members".to_string(),
                r#"[{"name":"Aries","city":"Las Vegas"},{"name":"Virgo","city":"Reno"}]"#
                    .to_string(),
            ),
        ]);

        let data_filled = substitute_template_body(body, &ctx, &ctx);
        assert!(data_filled.contains("Client: Libra Prime"));
        assert!(data_filled.contains("- Aries from Las Vegas"));
        assert!(data_filled.contains("- Virgo from Reno"));
        assert!(
            data_filled.contains("{{client.signature}}"),
            "signature placeholders are expanded after data fill"
        );

        let (typst_source, fields) = crate::signature_render::expand_signatures(&data_filled);
        assert!(!typst_source.contains("{{person__client.name}}"));
        assert!(!typst_source.contains("{{#for"));
        assert!(!typst_source.contains("{{client.signature}}"));
        assert!(typst_source.contains("nlsig-client-signature-1"));
        assert_eq!(fields.len(), 1);
    }

    #[test]
    fn typst_conditions_use_numeric_keys_and_print_labels_without_unasked_branch_data() {
        let keys = BTreeMap::from([
            ("custom_single_choice__path".into(), "1".into()),
            ("custom_text__asked".into(), "Known".into()),
        ]);
        let labels = BTreeMap::from([
            ("custom_single_choice__path".into(), "First option".into()),
            ("custom_text__asked".into(), "Known".into()),
        ]);
        let body = "{{#if custom_single_choice__path=1}}SELECTED {{custom_single_choice__path}} {{custom_text__asked}}{{else}}{{custom_text__unasked}}{{/if}}";
        let source = typst_body_from_template(body, &keys, &labels, None);
        assert!(source.contains("SELECTED First option Known"));
        assert!(!source.contains("custom_text__unasked"));
        assert!(!source.contains("{{#if"));
    }

    #[test]
    fn stored_template_pdf_excludes_source_metadata() {
        let source = "---\nkind: onboarding\nquestionnaire:\n  BEGIN: {}\n---\n\nThe law of {{law}} governs.";
        let ctx = BTreeMap::from([("law".to_string(), "Nevada".to_string())]);
        let typst = typst_body_from_template(source, &ctx, &ctx, None);
        assert!(typst.contains("The law of Nevada governs."));
        assert!(!typst.contains("questionnaire"));
        assert!(!typst.contains("onboarding"));
        assert!(!typst.contains("BEGIN"));
    }

    #[test]
    fn typst_body_from_template_frames_a_letter_kind_on_letterhead() {
        // ENG-100: generate_pdf's assembled Typst source must select its
        // OutputFormat from the template's declared kind — the same
        // Kind::default_output derivation cli::run_render applies to a
        // preview — rather than always rendering plain, or a `kind: letter`
        // notation reaches object storage with no letterhead.
        let ctx = BTreeMap::new();
        let source = typst_body_from_template("Body.", &ctx, &ctx, Some("letter"));
        assert!(
            source.contains("logo-neon-law.png"),
            "a `kind: letter` template must render on the firm's letterhead: {source}"
        );
        let pdf = pdf::render(&source).expect("letter-framed body renders");
        assert!(pdf.starts_with(b"%PDF"));
    }

    #[tokio::test]
    async fn retainer_review_uses_the_project_brand_and_preserves_pinned_clause_wording() {
        use store::test_support::{
            seed_compiled_brands_postgres, seed_entity, with_required_postgres,
        };

        with_required_postgres(async {
            let store = store::application_store::ApplicationStore::uninitialized();
            seed_compiled_brands_postgres(&store).await;
            let project = store::projects::create(
                &store,
                &store::projects::NewProject {
                    code: "synthetic-retainer".into(),
                    name: "Synthetic Retainer".into(),
                    status: "open".into(),
                    brand: views::brand::BrandKey::GuiebShook.as_str().into(),
                    entity_id: seed_entity(&store).await,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

            let template = "---
kind: onboarding
jurisdiction: NV
questionnaire: [jurisdiction__governing_law, jurisdiction__arbitration_seat]
clauses:
  technology:
    source: engagement_technology@1
    inputs:
      law: jurisdiction__governing_law
  arbitration:
    source: engagement_arbitration@1
    inputs:
      law: jurisdiction__governing_law
      seat: jurisdiction__arbitration_seat
---

{{> technology}}

{{> arbitration}}
";
            let compiled = rules::clauses::compile(template).unwrap();
            let bold = compiled.replace(
                "The law of {{jurisdiction__governing_law}} governs",
                "The law of **{{jurisdiction__governing_law}}** governs",
            );
            let answers = BTreeMap::from([
                ("jurisdiction__governing_law".into(), "Nevada".into()),
                (
                    "jurisdiction__arbitration_seat".into(),
                    "Reno, Nevada".into(),
                ),
            ]);
            let format = pdf::OutputFormat::Letter(pdf::LetterBlocks::default());
            let assets = crate::test_support::fs_storage().await;
            let letterhead =
                super::project_letterhead(&store, &assets, project.id, template, &format)
                    .await
                    .unwrap()
                    .expect("a letter wears a letterhead")
                    .letterhead;
            let render_source = |body| {
                super::typst_body_with_letterhead(body, &answers, &answers, &format, &letterhead)
            };
            let regular = render_source(&compiled);
            let bold = render_source(&bold);

            assert_eq!(letterhead.mark, pdf::LetterheadMark::GuiebShook);
            assert!(regular.contains("The law of Nevada governs this letter."));
            assert!(bold.contains("The law of *Nevada* governs this letter."));
            assert_eq!(regular, bold.replace("*Nevada*", "Nevada"));
            assert!(regular.contains("our professional obligations in Nevada"));
            assert!(regular.contains("Reno, Nevada"));
            assert!(pdf::render(&regular).unwrap().starts_with(b"%PDF-"));
        })
        .await;
    }

    #[tokio::test]
    async fn a_letter_renders_on_the_project_brand_letterhead_the_cli_frames() {
        use store::test_support::{seed_compiled_brands_postgres, with_required_postgres};

        with_required_postgres(async {
            let store = store::application_store::ApplicationStore::uninitialized();
            seed_compiled_brands_postgres(&store).await;
            let key = views::brand::BrandKey::Daybridge.as_str();
            let project = store::projects::create(
                &store,
                &store::projects::NewProject {
                    code: format!("synthetic-letterhead-{}", Uuid::now_v7().simple()),
                    name: "Synthetic Letterhead".into(),
                    status: "open".into(),
                    brand: key.into(),
                    entity_id: store::test_support::seed_entity(&store).await,
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let pg = store::postgres::PostgresDb::from_env().await.unwrap();
            let brand = store::brands::find_by_key(&store, key)
                .await
                .unwrap()
                .unwrap();
            store::brand_letterheads::put(
                &pg,
                brand.id,
                &store::brand_letterheads::LetterheadFields {
                    wordmark: Some("Daybridge Letters".into()),
                    phone: Some("+1 555 010 0002".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let format = pdf::OutputFormat::Letter(pdf::LetterBlocks::default());
            let assets = crate::test_support::fs_storage().await;

            let server = super::project_letterhead(&store, &assets, project.id, "", &format)
                .await
                .unwrap()
                .expect("a letter wears a letterhead");
            // The CLI's local render reads the same row over the letterhead
            // door and frames it with the same function.
            let door = store::brand_letterheads::for_brand_key(&store, &pg, key)
                .await
                .unwrap()
                .unwrap();
            let (local, _) = views::brand::runtime_letterhead(&door, None, "");

            assert_eq!(server.brand_key, key);
            assert_eq!(server.revision, door.updated_at);
            assert!(server.revision.is_some(), "the row's revision is recorded");
            assert_eq!(server.letterhead, local);
            assert_eq!(server.letterhead.name, "Daybridge Letters");
            assert_ne!(server.letterhead, pdf::Letterhead::default());
        })
        .await;
    }

    #[test]
    fn typst_body_from_template_renders_plain_for_an_unset_or_unknown_kind() {
        let ctx = BTreeMap::new();
        for kind in [None, Some("bogus")] {
            let source = typst_body_from_template("Body.", &ctx, &ctx, kind);
            assert!(
                !source.contains("logo-neon-law.png"),
                "{kind:?} must not pick up letterhead: {source}"
            );
        }
    }

    #[test]
    fn typst_body_from_template_renders_plain_for_a_kind_defaulting_to_plain() {
        // `will` defaults to plain (Kind::default_output) — an instrument
        // between other parties never carries firm letterhead.
        let ctx = BTreeMap::new();
        let source = typst_body_from_template("Body.", &ctx, &ctx, Some("will"));
        assert!(!source.contains("logo-neon-law.png"), "{source}");
    }

    /// A bound Person carrying a distinct name/email, so a fixture can tell
    /// the answered value apart from the Person-row fallback.
    fn person_named(name: &str, email: &str) -> store::persons::Person {
        store::persons::Person {
            id: Uuid::now_v7(),
            name: name.to_string(),
            given_name: None,
            family_name: None,
            middle_name: None,
            email: email.to_string(),
            oidc_subject: None,
            microsoft_subject: None,
            apple_subject: None,
            role: store::persons::Role::Client,
            title: None,
            phone: None,
            accounting_contact_id: None,
            profile_image_url: None,
            linkedin_url: None,
            email_confirmed: false,
            attorney_email: None,
            inserted_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn person_client_structured_name_flattens_to_dotted_answer_keys() {
        // `seed_lawyer_answer_value` exposes the client's structured
        // legal-name parts on the `person__client` object; the flatten
        // must surface them as `person__client.family/given/middle` so
        // the re-authored N-400 fills Part 2 Line 1 (#311). An unset part
        // is JSON `null` → empty string, which the fill path skips,
        // leaving that name box for a lawyer.
        let mut ctx = BTreeMap::new();
        let value = serde_json::json!({
            "value": "María Santos Gómez",
            "name": "María Santos Gómez",
            "family": "Santos Gómez",
            "given": "María",
            "middle": serde_json::Value::Null,
            "email": "maria@example.com",
        });
        super::insert_dotted_answer_fields(&mut ctx, "person__client", &value);

        assert_eq!(
            ctx.get("person__client.family").map(String::as_str),
            Some("Santos Gómez")
        );
        assert_eq!(
            ctx.get("person__client.given").map(String::as_str),
            Some("María")
        );
        assert_eq!(
            ctx.get("person__client.middle").map(String::as_str),
            Some("")
        );
        assert_eq!(
            ctx.get("person__client.email").map(String::as_str),
            Some("maria@example.com")
        );
        // The `value` sentinel is the display string, never a dotted field.
        assert!(!ctx.contains_key("person__client.value"));
    }

    fn client_signature_field() -> crate::signature::SignatureField {
        crate::signature::SignatureField {
            recipient_role: "client".into(),
            kind: crate::signature::SignatureFieldKind::Signature,
            anchor: "{{client.signature}}".into(),
        }
    }

    #[test]
    fn the_triple_replayed_at_view_time_equals_the_one_the_manifest_sent() {
        // The pin for ENG-557's defect 2. DocuSign matches a captive
        // recipient on the `email` + `userName` + `clientUserId` triple, so
        // the view path must reproduce the send path's triple exactly or the
        // ceremony never opens — a permanent `502`, not a cosmetic drift.
        //
        // The fixture is the production shape that made this live rather than
        // hypothetical: the bound Person is created with `name = <email>`
        // until the questionnaire fills it, and the onboarding letter *does*
        // collect `person__client`. So the answer says "Libra Prime" while
        // the Person row still says "libra@example.com". Before the shared
        // resolve, the send path read the answer and the view path read only
        // the Person row, and the two names disagreed here.
        let notation_id = Uuid::now_v7();
        let ctx = BTreeMap::from([("person__client.name".to_string(), "Libra Prime".to_string())]);
        let client = person_named("libra@example.com", "libra@example.com");
        let fields = [client_signature_field()];

        let manifest = crate::signature_flow::build_signature_manifest(
            notation_id,
            &fields,
            &ctx,
            Some(&client),
            true,
            "",
            "",
        )
        .expect("the client recipient resolves");
        let sent = manifest
            .recipients
            .iter()
            .find(|r| r.role == "client")
            .expect("client recipient present");

        let replayed = super::resolve_client_recipient(notation_id, &ctx, Some(&client), true);

        assert_eq!(replayed.name, sent.name, "the userName leg must agree");
        assert_eq!(replayed.email, sent.email, "the email leg must agree");
        assert_eq!(
            replayed.client_user_id, sent.client_user_id,
            "the clientUserId leg must agree"
        );
        // Pin the value, not just the agreement: two sides agreeing on the
        // Person row's email-as-name would satisfy the equality above and
        // still be the bug.
        assert_eq!(
            replayed.name, "Libra Prime",
            "the answered legal name wins over the Person row's email-as-name"
        );
    }

    #[test]
    fn a_non_captive_recipient_resolves_no_client_user_id() {
        // `emailed` delivery sends a non-captive recipient, which carries no
        // `clientUserId` — and a recipient view is only valid for one that
        // does, which is why `esign_view` answers `409` rather than minting a
        // URL the provider will refuse.
        let client = person_named("Libra Prime", "libra@example.com");
        let replayed =
            super::resolve_client_recipient(Uuid::now_v7(), &BTreeMap::new(), Some(&client), false);
        assert_eq!(replayed.name, "Libra Prime");
        assert_eq!(replayed.email, "libra@example.com");
        assert_eq!(replayed.client_user_id, None);
    }

    #[test]
    fn context_does_not_collapse_two_records_of_one_type() {
        // The data-loss bug: `entity__company` and `entity__subsidiary`
        // both point at the bare `entity` question. Keying on the stored
        // state keeps them distinct — the old prefix-collapse let the
        // second overwrite the first.
        let entity_q = Uuid::now_v7();
        let code_by_id = BTreeMap::from([(entity_q, "entity".to_string())]);
        let answers = [
            answer_row(entity_q, "entity__company", "Libra LLC"),
            answer_row(entity_q, "entity__subsidiary", "Libra Sub LLC"),
        ];

        let ctx = context_from_answers(&answers, &code_by_id, &BTreeMap::new(), |_| false);

        assert_eq!(
            ctx.get("entity__company").map(String::as_str),
            Some("Libra LLC"),
            "the first record must survive the second"
        );
        assert_eq!(
            ctx.get("entity__subsidiary").map(String::as_str),
            Some("Libra Sub LLC")
        );
    }

    #[test]
    fn context_two_typed_states_keep_their_own_answers() {
        // Two `custom_text__*` states share the canonical `custom_text`
        // question; each placeholder renders the answer given for *that*
        // state.
        let custom_q = Uuid::now_v7();
        let code_by_id = BTreeMap::from([(custom_q, "custom_text".to_string())]);
        let answers = [
            answer_row(
                custom_q,
                "custom_text__mission_statement",
                "Expand legal access",
            ),
            answer_row(
                custom_q,
                "custom_text__revenue_strategy",
                "Flat-fee retainers",
            ),
        ];

        let ctx = context_from_answers(&answers, &code_by_id, &BTreeMap::new(), |_| false);

        assert_eq!(
            ctx.get("custom_text__mission_statement")
                .map(String::as_str),
            Some("Expand legal access")
        );
        assert_eq!(
            ctx.get("custom_text__revenue_strategy").map(String::as_str),
            Some("Flat-fee retainers")
        );
    }

    #[test]
    fn context_reanswered_state_uses_latest_answer() {
        // Append-only: two answers for one state resolve to the freshest,
        // since rows arrive in ascending-id order and the last write wins.
        let custom_q = Uuid::now_v7();
        let code_by_id = BTreeMap::from([(custom_q, "custom_text".to_string())]);
        let answers = [
            answer_row(custom_q, "custom_text__mission_statement", "First draft"),
            answer_row(custom_q, "custom_text__mission_statement", "Final answer"),
        ];

        let ctx = context_from_answers(&answers, &code_by_id, &BTreeMap::new(), |_| false);

        assert_eq!(
            ctx.get("custom_text__mission_statement")
                .map(String::as_str),
            Some("Final answer")
        );
    }

    /// A one-question onboarding Draft: a lawyer-audience single choice and a
    /// workflow that goes straight from BEGIN to lawyer review.
    const ONE_QUESTION_ONBOARDING: &str = "---
kind: onboarding
title: Synthetic one-question onboarding
respondent_type: person
confidential: true
prompts:
  governing_law: Which state's law governs?
audiences:
  governing_law: lawyer
choices:
  governing_law:
    nevada: Nevada
    washington: Washington
questionnaire:
  BEGIN:
    _: custom_single_choice__governing_law
  custom_single_choice__governing_law:
    _: END
  END: {}
clauses:
  arbitration:
    source: engagement_arbitration@1
    inputs:
      law: custom_single_choice__governing_law
      seat: custom_single_choice__governing_law
workflow:
  BEGIN:
    created: lawyer_review
  lawyer_review:
    approved: generate_pdf__engagement_pdf
  generate_pdf__engagement_pdf:
    generated: sent_for_signature__pending
  sent_for_signature__pending:
    signed: END
  END: {}
---

{{> arbitration}}

{{client.signature}} {{client.date}} {{firm.signature}} {{firm.date}}
";

    /// POST the walker form for `notation_id` as a participating lawyer.
    async fn post_step(
        state: &crate::admin::AdminState,
        notation_id: Uuid,
        lawyer: Uuid,
        fields: &[(&str, &str)],
    ) -> axum::response::Response {
        let mut session =
            crate::session::SessionData::fresh("synthetic-lawyer", store::persons::Role::Lawyer);
        session.person_id = Some(lawyer);
        super::step_post(
            axum::extract::State(state.clone()),
            axum::extract::Path(notation_id),
            Some(axum::Extension(session)),
            axum::Form(
                fields
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                    .collect(),
            ),
        )
        .await
    }

    /// A participating lawyer, a client, and a Project on the PostgreSQL
    /// fixture, with the one-question onboarding Draft published to it.
    async fn onboarding_matter(
        state: &crate::admin::AdminState,
        db: &store::application_store::ApplicationStore,
    ) -> (Uuid, Uuid, Uuid) {
        let project = store::test_support::seed_project(db, "Synthetic onboarding").await;
        let client = store::persons::create(
            db,
            &store::persons::NewPerson::new("Synthetic Client", "client@example.com"),
        )
        .await
        .unwrap();
        let lawyer = store::persons::create(
            db,
            &store::persons::NewPerson::with_role(
                "Synthetic Lawyer",
                "lawyer@example.com",
                store::persons::Role::Lawyer,
            ),
        )
        .await
        .unwrap();
        store::projects::add_participation(db, project.id, lawyer.id, "lawyer")
            .await
            .unwrap();
        store::template_source::persist_contents(
            db,
            &state.storage,
            project.id,
            "onboarding",
            ONE_QUESTION_ONBOARDING.into(),
            "synthetic-commit".into(),
        )
        .await
        .unwrap();
        (project.id, client.id, lawyer.id)
    }

    async fn open_notation(
        state: &crate::admin::AdminState,
        db: &store::application_store::ApplicationStore,
        code: &str,
        client: Uuid,
        project: Uuid,
    ) -> Uuid {
        workflows::start_notation(
            db,
            state.questionnaire_runtime.as_ref(),
            Some(&state.storage),
            code,
            client,
            project,
            None,
        )
        .await
        .unwrap()
        .notation_id
    }

    async fn notation_state(
        db: &store::application_store::ApplicationStore,
        notation_id: Uuid,
    ) -> String {
        store::notations::find_by_id(db, notation_id)
            .await
            .unwrap()
            .unwrap()
            .state
    }

    const GOVERNING_LAW: &str = "custom_single_choice__governing_law";

    async fn assert_prepare_requires_step(
        state: &crate::admin::AdminState,
        notation_id: Uuid,
        lawyer: Uuid,
        workflow_state: &str,
        missing_step: &str,
    ) {
        let ctx = super::SendFlowContext {
            application_store: &state.application_store,
            runtime: state.workflow_runtime.as_ref(),
            storage: &state.storage,
            acting: Some(lawyer),
        };
        let error = super::send_notation_for_signature(
            &ctx,
            notation_id,
            state.signature_provider.as_ref(),
            super::SendMode::Prepare,
        )
        .await
        .unwrap_err();
        let response = super::IntoResponse::into_response(crate::api::ApiError::from(error));
        assert_conflict_step(response, workflow_state, missing_step).await;
    }

    async fn assert_conflict_step(
        response: axum::response::Response,
        workflow_state: &str,
        missing_step: &str,
    ) {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let body = std::str::from_utf8(&body).unwrap();
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(
            body.contains(workflow_state) && body.contains(missing_step),
            "{body}"
        );
    }

    async fn create_private_draft(
        state: &crate::admin::AdminState,
        project_code: &str,
        session: crate::session::SessionData,
        source: &str,
    ) -> axum::response::Response {
        crate::notation_draft::create_notation_draft_post(
            axum::extract::State(state.clone()),
            axum::extract::Path(project_code.to_string()),
            Some(axum::Extension(session)),
            axum::Json(crate::notation_draft::NewNotationDraftBody {
                slug: "onboarding".into(),
                code: Some("onboarding".into()),
                source: source.into(),
                counsel_only: true,
            }),
        )
        .await
    }

    async fn read_private_draft(response: axum::response::Response) -> Uuid {
        let status = response.status();
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
        serde_json::from_slice::<crate::notation_draft::NotationDraftCreated>(&body)
            .unwrap()
            .notation_id
            .unwrap()
    }

    async fn assert_previews_stay_unpublished(
        db: &store::application_store::ApplicationStore,
        original: &store::notations::Notation,
        project_id: Uuid,
        preview: Uuid,
        replacement: Uuid,
    ) {
        assert_ne!(preview, replacement);
        let replacement = store::notations::find_by_id(db, replacement)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(
            original.counsel_preview_digest(),
            replacement.counsel_preview_digest()
        );
        let pinned = store::notations::find_by_id(db, preview)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            original.counsel_preview_digest(),
            pinned.counsel_preview_digest()
        );
        assert!(store::notations::list_by_project(db, project_id)
            .await
            .unwrap()
            .is_empty());
        assert!(!store::notations::has_unretired_run(db, project_id)
            .await
            .unwrap());
        let published = store::templates::resolve_exact(db, Some(project_id), "onboarding")
            .await
            .unwrap()
            .unwrap();
        assert!(published.is_current);
        assert_eq!(
            published.source_commit_sha.as_deref(),
            Some("synthetic-commit")
        );
    }

    async fn assert_review_pdf(
        state: &crate::admin::AdminState,
        db: &store::application_store::ApplicationStore,
        row: &store::notations::Notation,
        lawyer_session: &crate::session::SessionData,
        client_session: &crate::session::SessionData,
    ) {
        let preview = row.id;
        let project_id = row.project_id;
        let documents_before = store::assets::for_project(db, project_id)
            .await
            .unwrap()
            .len();
        let Err(download) =
            super::resolve_intake_review(state, preview, Some("pdf"), lawyer_session).await
        else {
            panic!("expected a review PDF response");
        };
        assert_eq!(download.status(), StatusCode::OK);
        assert_eq!(
            download.headers()[axum::http::header::CONTENT_TYPE],
            "application/pdf"
        );
        assert_eq!(
            download.headers()[axum::http::header::CACHE_CONTROL],
            "private, no-store"
        );
        assert!(download.headers()[axum::http::header::CONTENT_DISPOSITION]
            .to_str()
            .unwrap()
            .contains("-review-copy.pdf"));
        let bytes = axum::body::to_bytes(download.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(pdf::passage::read_text(&bytes).unwrap().contains("Nevada"));
        let unchanged = super::review_notation(state, preview, lawyer_session)
            .await
            .unwrap();
        assert_eq!(unchanged.state, "lawyer_review");
        assert_eq!(unchanged.rendered_at, row.rendered_at);
        assert_eq!(
            store::assets::for_project(db, project_id)
                .await
                .unwrap()
                .len(),
            documents_before
        );
        assert!(!super::document_pdf_ready(state.storage.as_ref(), preview)
            .await
            .unwrap());
        let refused =
            super::resolve_intake_review(state, preview, Some("pdf"), client_session).await;
        assert!(matches!(refused, Err(response) if response.status() == StatusCode::FORBIDDEN));
    }

    #[tokio::test]
    async fn counsel_draft_review_pins_a_private_run_and_refuses_approval_and_signature() {
        store::test_support::with_required_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project_id, client, lawyer) = onboarding_matter(&state, &db).await;
            let project = store::projects::find_by_id(&db, project_id)
                .await
                .unwrap()
                .unwrap();
            store::projects::add_participation(&db, project_id, client, "client")
                .await
                .unwrap();

            let mut client_session = crate::session::SessionData::fresh(
                "synthetic-client",
                store::persons::Role::Client,
            );
            client_session.person_id = Some(client);
            let refused = create_private_draft(
                &state,
                &project.code,
                client_session.clone(),
                ONE_QUESTION_ONBOARDING,
            )
            .await;
            assert_eq!(refused.status(), StatusCode::NOT_FOUND);

            let mut lawyer_session = crate::session::SessionData::fresh(
                "synthetic-lawyer",
                store::persons::Role::Lawyer,
            );
            lawyer_session.person_id = Some(lawyer);
            let local = ONE_QUESTION_ONBOARDING
                .replace("Synthetic one-question onboarding", "Working draft");
            let preview = read_private_draft(
                create_private_draft(&state, &project.code, lawyer_session.clone(), &local).await,
            )
            .await;
            let row = super::review_notation(&state, preview, &lawyer_session)
                .await
                .unwrap();
            assert_eq!(row.person_id, lawyer);
            assert_eq!(
                row.counsel_preview_digest(),
                Some(store::documents::sha256_hex(local.as_bytes()).as_str())
            );
            assert!(super::review_notation(&state, preview, &client_session)
                .await
                .is_err());

            let response = post_step(
                &state,
                preview,
                lawyer,
                &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, preview).await, "lawyer_review");
            assert_review_pdf(&state, &db, &row, &lawyer_session, &client_session).await;
            let data = super::resolve_intake_review(&state, preview, None, &lawyer_session)
                .await
                .unwrap();
            assert_eq!(
                data.counsel_preview_digest.as_deref(),
                row.counsel_preview_digest()
            );
            assert!(!data.document_ready);
            assert!(data
                .answers
                .iter()
                .any(|answer| answer.step.as_deref() == Some(GOVERNING_LAW)));

            let replacement_text = local.replace("Working draft", "Replacement draft");
            let replacement = read_private_draft(
                create_private_draft(&state, &project.code, lawyer_session, &replacement_text)
                    .await,
            )
            .await;
            assert_previews_stay_unpublished(&db, &row, project_id, preview, replacement).await;

            let approval =
                super::render_and_park(&super::render_deps(&state), preview, Some(lawyer)).await;
            assert!(matches!(
                approval,
                Err(super::WorkflowDriveError::ApprovalNotReady { .. })
            ));
            assert_prepare_requires_step(
                &state,
                preview,
                lawyer,
                "counsel preview",
                "Publish the Draft",
            )
            .await;
            assert!(store::signatures::request_id_for_notation(&db, preview)
                .await
                .unwrap()
                .is_none());
        })
        .await;
    }

    async fn cite_review_response(
        state: &crate::admin::AdminState,
        notation: Uuid,
        session: crate::session::SessionData,
    ) -> axum::response::Response {
        crate::record_citation_review::get(
            axum::extract::State(state.clone()),
            axum::extract::Path(notation),
            axum::extract::Query(crate::record_citation_review::Selection::default()),
            Some(axum::Extension(session)),
        )
        .await
        .unwrap_or_else(|response| response)
    }

    async fn citation_markup(response: axum::response::Response) -> String {
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), 1_048_576)
            .await
            .unwrap();
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    async fn post_citation_mark(
        state: &crate::admin::AdminState,
        notation: Uuid,
        session: Option<crate::session::SessionData>,
        pin: &str,
        decision: &str,
        note: &str,
    ) -> axum::response::Response {
        crate::record_citation_review::mark(
            axum::extract::State(state.clone()),
            axum::extract::Path(notation),
            session.map(axum::Extension),
            axum::Form(
                serde_json::from_value(serde_json::json!({
                    "citation": 0, "pin": pin, "decision": decision, "note": note,
                }))
                .unwrap(),
            ),
        )
        .await
        .unwrap_or_else(|response| response)
    }

    fn citation_pin(html: &str) -> &str {
        html.split_once("name=\"pin\" value=\"")
            .unwrap()
            .1
            .split_once('"')
            .unwrap()
            .0
    }

    async fn file_record_pdf(
        state: &crate::admin::AdminState,
        project_id: Uuid,
        filename: &str,
    ) -> store::documents::IngestedDocument {
        let pdf = pdf::render("Synthetic exhibit text.").unwrap();
        store::documents::ingest_bytes(
            &state.application_store,
            &state.storage,
            &store::documents::IngestArgs {
                project_id,
                source: "upload",
                filename,
                kind: "unclassified",
                content_type: "application/pdf",
                description: None,
                visibility: "internal",
                secondary_storage_key: None,
            },
            &pdf,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn record_citation_review_keeps_marks_on_the_verified_draft_and_pdf_revision() {
        store::test_support::with_required_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project_id, client, lawyer) = onboarding_matter(&state, &db).await;
            let project = store::projects::find_by_id(&db, project_id)
                .await
                .unwrap()
                .unwrap();
            let pdf = file_record_pdf(&state, project_id, "record.pdf").await;
            let mut session = crate::session::SessionData::fresh(
                "synthetic-lawyer",
                store::persons::Role::Lawyer,
            );
            session.person_id = Some(lawyer);
            let draft = format!("{ONE_QUESTION_ONBOARDING}\nRecord at 1 supports the choice of {{{{custom_single_choice__governing_law}}}}.\n");
            let notation = read_private_draft(
                create_private_draft(&state, &project.code, session.clone(), &draft).await,
            )
            .await;
            let answer = post_step(
                &state, notation, lawyer, &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            ).await;
            assert!(answer.status().is_redirection(), "{answer:?}");
            let html =
                citation_markup(cite_review_response(&state, notation, session.clone()).await)
                    .await;
            assert!(
                html.contains("Record at 1 supports the choice of")
                    && html.contains("Nevada")
                    && !html.contains("custom_single_choice__governing_law") && html.contains("data-pdf-page=\"1\""),
                "{html}"
            );
            let response = post_citation_mark(
                &state,
                notation,
                Some(session.clone()),
                citation_pin(&html),
                "ok",
                "Reviewed the source page.",
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let html =
                citation_markup(cite_review_response(&state, notation, session.clone()).await)
                    .await;
            assert!(html.contains("Reviewed the source page."));

            // A source filed without a name is still shown, and answers that cannot be read stop the review.
            let pg = db.postgres().await.unwrap();
            let rename = async |filename: Option<&str>| {
                sqlx::query("UPDATE asset SET filename=$1, slug='record' WHERE id=$2")
                    .bind(filename)
                    .bind(pdf.asset_id)
                    .execute(pg.pool())
                    .await
                    .unwrap()
            };
            rename(None).await;
            let unnamed =
                citation_markup(cite_review_response(&state, notation, session.clone()).await)
                    .await;
            rename(Some("record.pdf")).await;
            assert!(unnamed.contains("Cited PDF"));
            store::test_support::hide_table(&pg, "answer").await;
            let unread = cite_review_response(&state, notation, session.clone()).await;
            store::test_support::restore_table(&pg, "answer").await;
            assert_eq!(unread.status(), StatusCode::CONFLICT);
            let mut client_session = crate::session::SessionData::fresh(
                "synthetic-client",
                store::persons::Role::Client,
            );
            client_session.person_id = Some(client);
            assert_eq!(
                cite_review_response(&state, notation, client_session)
                    .await
                    .status(),
                StatusCode::FORBIDDEN
            );

            state
                .storage
                .put(&pdf.storage_key, b"Different bytes", "application/pdf")
                .await
                .unwrap();
            let unavailable =
                citation_markup(cite_review_response(&state, notation, session.clone()).await)
                    .await;
            assert!(!unavailable.contains("data-pdf-src"));
            assert!(unavailable.contains("Reviewed the source page."));
            let response = post_citation_mark(
                &state,
                notation,
                Some(session.clone()),
                citation_pin(&unavailable),
                "ok",
                "Try the damaged source.",
            )
            .await;
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

            let revision = format!("{draft}\nThe amended assertion differs.\n");
            let replacement = read_private_draft(
                create_private_draft(&state, &project.code, session.clone(), &revision).await,
            )
            .await;
            let refusal = post_citation_mark(
                &state,
                replacement,
                Some(session.clone()),
                citation_pin(&unavailable),
                "problem",
                "Try the prior draft pin.",
            )
            .await;
            assert_eq!(refusal.status(), StatusCode::CONFLICT);
            let html =
                citation_markup(cite_review_response(&state, replacement, session).await).await;
            assert!(!html.contains("Reviewed the source page."));
        })
        .await;
    }

    async fn assert_unverified_citation_rejects_writes(
        state: &crate::admin::AdminState,
        notation: Uuid,
        lawyer: &crate::session::SessionData,
        client: Uuid,
        pin: &str,
    ) {
        let mut client_session =
            crate::session::SessionData::fresh("synthetic-client", store::persons::Role::Client);
        client_session.person_id = Some(client);
        let long_note = "x".repeat(2_001);
        let cases = [
            (None, pin, "problem", "", StatusCode::NOT_FOUND),
            (
                Some(client_session),
                pin,
                "problem",
                "",
                StatusCode::FORBIDDEN,
            ),
            (
                Some(lawyer.clone()),
                "stale-pin",
                "problem",
                "",
                StatusCode::CONFLICT,
            ),
            (
                Some(lawyer.clone()),
                pin,
                "ok",
                "",
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
            (
                Some(lawyer.clone()),
                pin,
                "problem",
                long_note.as_str(),
                StatusCode::UNPROCESSABLE_ENTITY,
            ),
        ];
        for (session, pin, decision, note, expected) in cases {
            let response = post_citation_mark(state, notation, session, pin, decision, note).await;
            assert_eq!(response.status(), expected);
        }
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn record_citation_review_rejects_cross_project_sources_and_stale_posts() {
        store::test_support::with_required_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project_id, client, lawyer) = onboarding_matter(&state, &db).await;
            let project = store::projects::find_by_id(&db, project_id)
                .await
                .unwrap()
                .unwrap();
            let other =
                store::test_support::seed_project_id(&db, "Unrelated synthetic matter").await;
            let foreign = file_record_pdf(&state, other, "foreign.pdf").await.asset_id;
            let mut session = crate::session::SessionData::fresh(
                "synthetic-lawyer",
                store::persons::Role::Lawyer,
            );
            session.person_id = Some(lawyer);
            let draft = ONE_QUESTION_ONBOARDING.replacen(
                "---\n",
                &format!("---\nrecord_sources:\n  foreign: {foreign}\n"),
                1,
            );
            let draft = format!("{draft}\nForeign at 1 supports this sentence.\n");
            let notation = read_private_draft(
                create_private_draft(&state, &project.code, session.clone(), &draft).await,
            )
            .await;
            let review = cite_review_response(&state, notation, session.clone()).await;
            assert_eq!(
                review.headers()[axum::http::header::CACHE_CONTROL],
                "private, no-store"
            );
            let html = citation_markup(review).await;
            assert!(html.contains("Unresolved") && !html.contains(&foreign.to_string()));
            assert!(!html.contains("data-pdf-src") && !html.contains("value=\"ok\""));
            let pin = citation_pin(&html);
            let note = "Confirm the source.";
            assert_unverified_citation_rejects_writes(&state, notation, &session, client, pin)
                .await;

            for note in ["  Confirm the source.  ", note] {
                let saved = post_citation_mark(
                    &state,
                    notation,
                    Some(session.clone()),
                    pin,
                    "problem",
                    note,
                )
                .await;
                assert_eq!(saved.status(), StatusCode::SEE_OTHER);
                assert!(saved.headers()[axum::http::header::LOCATION]
                    .to_str()
                    .unwrap()
                    .ends_with("?citation=0"));
            }
            let events = store::notation_events::for_notation(&db, notation)
                .await
                .unwrap();
            let reviews: Vec<_> = events
                .iter()
                .filter(|event| event.machine_kind == "record_citation_review")
                .collect();
            assert_eq!(reviews.len(), 1);
            assert_eq!(reviews[0].acting_person_id, lawyer);
            let event: serde_json::Value =
                serde_json::from_str(reviews[0].payload.as_deref().unwrap()).unwrap();
            assert_eq!(event["note"], note);
            assert_eq!(event["decision"], "problem");
            let html =
                citation_markup(cite_review_response(&state, notation, session.clone()).await)
                    .await;
            assert!(html.contains("Confirm the source.") && html.contains("Problem"));

            let changed = post_citation_mark(
                &state,
                notation,
                Some(session.clone()),
                pin,
                "problem",
                "The page is wrong.",
            )
            .await;
            assert_eq!(changed.status(), StatusCode::SEE_OTHER);
            let events = store::notation_events::for_notation(&db, notation)
                .await
                .unwrap();
            assert!(events
                .iter()
                .any(|event| event.machine_kind == "record_citation_review"
                    && event.from_state == "Problem"));

            let anonymous = crate::record_citation_review::get(
                axum::extract::State(state.clone()),
                axum::extract::Path(notation),
                axum::extract::Query(crate::record_citation_review::Selection::default()),
                None,
            )
            .await;
            assert_eq!(anonymous.unwrap_err().status(), StatusCode::NOT_FOUND);
            let mut unstored = state.clone();
            unstored.storage = std::sync::Arc::new(store::test_support::MemoryStorage::default());
            let unread = cite_review_response(&unstored, notation, session).await;
            assert_eq!(unread.status(), StatusCode::CONFLICT);
        })
        .await;
    }

    #[tokio::test]
    async fn review_draft_without_a_reask_route_is_refused_before_journaling() {
        store::test_support::with_required_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            let notation = open_notation(&state, &db, "onboarding", client, project).await;
            let response = post_step(
                &state,
                notation,
                lawyer,
                &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");

            let mut session = crate::session::SessionData::fresh(
                "synthetic-lawyer",
                store::persons::Role::Lawyer,
            );
            session.person_id = Some(lawyer);
            let response = super::request_changes_post(
                axum::extract::State(state),
                axum::extract::Path(notation),
                Some(axum::Extension(session)),
                axum::Form(BTreeMap::from([(
                    format!("q:{GOVERNING_LAW}"),
                    "on".into(),
                )])),
            )
            .await;
            assert_eq!(response.status(), StatusCode::CONFLICT, "{response:?}");
            assert!(store::reask::latest_change_request(&db, notation)
                .await
                .unwrap()
                .is_none());
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");
        })
        .await;
    }

    /// LAW-465: filing the last lawyer-audience answer on a one-question
    /// onboarding notation advances it out of BEGIN to lawyer review.
    #[tokio::test]
    async fn the_last_lawyer_answer_advances_a_one_question_onboarding_to_review() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            let notation = open_notation(&state, &db, "onboarding", client, project).await;
            assert_prepare_requires_step(&state, notation, lawyer, "BEGIN", "questionnaire").await;
            let mut session = crate::session::SessionData::fresh(
                "synthetic-lawyer",
                store::persons::Role::Lawyer,
            );
            session.person_id = Some(lawyer);
            let approval = super::approve_send_post(
                axum::extract::State(state.clone()),
                axum::extract::Path(notation),
                Some(axum::Extension(session)),
            )
            .await;
            assert_conflict_step(approval, "BEGIN", "questionnaire").await;
            let response = post_step(
                &state,
                notation,
                lawyer,
                &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");
            assert_prepare_requires_step(&state, notation, lawyer, "lawyer_review", "Approve")
                .await;
        })
        .await;
    }

    /// LAW-657: an onboarding Draft the client never signs — its workflow
    /// ends at the render and its body draws only the Firm's signature — is
    /// refused at Approve with a 422, stays at lawyer review, and creates no
    /// envelope.
    /// Publish a Firm-only version of the one-question onboarding — its
    /// workflow ends at the render and its body draws only the Firm's
    /// signature — as a Draft published before N136 would have been,
    /// without the gate that now refuses it.
    async fn publish_firm_only_onboarding(
        state: &crate::admin::AdminState,
        db: &store::application_store::ApplicationStore,
        project: Uuid,
    ) {
        let firm_only = ONE_QUESTION_ONBOARDING
            .replace(
                "    generated: sent_for_signature__pending\n  sent_for_signature__pending:\n    signed: END\n",
                "    generated: END\n",
            )
            .replace("{{client.signature}} {{client.date}} ", "");
        assert!(rules::onboarding_client_signature_gap(&firm_only).is_some());
        let asset_id = store::assets::ingest_content(
            db,
            &state.storage,
            firm_only.as_bytes(),
            "text/markdown",
        )
        .await
        .unwrap();
        store::templates::save_version(
            db,
            Some(project),
            "onboarding",
            store::templates::Version {
                title: "Synthetic Firm-only onboarding".into(),
                respondent_type: "person".into(),
                asset_id: Some(asset_id),
                form_code: None,
                kind: Some("onboarding".into()),
                source_commit_sha: Some("synthetic-commit-2".into()),
            },
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn approving_an_onboarding_the_client_never_signs_is_refused() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            publish_firm_only_onboarding(&state, &db, project).await;
            let notation = open_notation(&state, &db, "onboarding", client, project).await;
            let response = post_step(
                &state,
                notation,
                lawyer,
                &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");

            let mut session = crate::session::SessionData::fresh(
                "synthetic-lawyer",
                store::persons::Role::Lawyer,
            );
            session.person_id = Some(lawyer);
            let approval = super::approve_send_post(
                axum::extract::State(state.clone()),
                axum::extract::Path(notation),
                Some(axum::Extension(session)),
            )
            .await;
            assert_eq!(approval.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let body = axum::body::to_bytes(approval.into_body(), 4096)
                .await
                .unwrap();
            let body = String::from_utf8_lossy(&body);
            assert!(body.contains("{{client.signature}}"), "{body}");

            let deps = super::RenderDeps {
                application_store: &state.application_store,
                runtime: state.workflow_runtime.as_ref(),
                storage: &state.storage,
                assets_storage: &state.assets_storage,
                forms_registry: &state.forms_registry,
            };
            let error = super::render_and_park(&deps, notation, Some(lawyer))
                .await
                .unwrap_err();
            let response =
                axum::response::IntoResponse::into_response(crate::api::ApiError::from(error));
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);

            assert_eq!(notation_state(&db, notation).await, "lawyer_review");
            assert!(store::signatures::latest_for_notation(&db, notation)
                .await
                .unwrap()
                .is_none());
        })
        .await;
    }

    /// LAW-657: a notation opened from a Firm-only Draft and approved
    /// before the Approve guard existed, parked at its render step, is not
    /// prepared; no envelope is recorded.
    #[tokio::test]
    async fn preparing_an_onboarding_envelope_the_client_never_signs_is_refused() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            publish_firm_only_onboarding(&state, &db, project).await;
            let notation = open_notation(&state, &db, "onboarding", client, project).await;
            let response = post_step(
                &state,
                notation,
                lawyer,
                &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            // Approved before the guard existed: the runtime's own approval,
            // which the Approve route now refuses to reach.
            let row = store::notations::find_by_id(&db, notation)
                .await
                .unwrap()
                .unwrap();
            let next = state
                .workflow_runtime
                .approve(notation, row.updated_at.timestamp_micros(), "{}", None)
                .await
                .unwrap()
                .expect("the approval advances the workflow");
            super::sync_notation_state(&db, notation, next.as_str())
                .await
                .unwrap();
            assert!(next.as_str().starts_with("generate_pdf"), "{next:?}");

            // The worker's rendered PDF, which this runtime does not render.
            state
                .storage
                .put(
                    &store::notations::document_pdf_storage_key(notation),
                    b"%PDF-1.7 synthetic",
                    "application/pdf",
                )
                .await
                .unwrap();
            let ctx = super::SendFlowContext {
                application_store: &state.application_store,
                runtime: state.workflow_runtime.as_ref(),
                storage: &state.storage,
                acting: Some(lawyer),
            };
            let error = super::send_notation_for_signature(
                &ctx,
                notation,
                state.signature_provider.as_ref(),
                super::SendMode::Prepare,
            )
            .await
            .unwrap_err();
            assert!(
                matches!(error, super::WorkflowDriveError::ClientSignerMissing(_)),
                "{error}"
            );
            assert!(store::signatures::latest_for_notation(&db, notation)
                .await
                .unwrap()
                .is_none());
        })
        .await;
    }

    async fn approved_onboarding_with_pdf(
        state: &crate::admin::AdminState,
        db: &store::application_store::ApplicationStore,
        project: Uuid,
        client: Uuid,
        lawyer: Uuid,
        pdf: &[u8],
    ) -> (Uuid, workflows::StateName) {
        store::template_source::persist_contents(
            db,
            &state.storage,
            project,
            "onboarding",
            ONE_QUESTION_ONBOARDING.into(),
            "synthetic-commit".into(),
        )
        .await
        .unwrap();
        let notation = open_notation(state, db, "onboarding", client, project).await;
        let response = post_step(
            state,
            notation,
            lawyer,
            &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
        )
        .await;
        assert!(response.status().is_redirection(), "{response:?}");
        let row = store::notations::find_by_id(db, notation)
            .await
            .unwrap()
            .unwrap();
        let approved = state
            .workflow_runtime
            .approve(notation, row.updated_at.timestamp_micros(), "{}", None)
            .await
            .unwrap()
            .expect("approval advances the workflow");
        super::sync_notation_state(db, notation, approved.as_str())
            .await
            .unwrap();
        state
            .storage
            .put(
                &store::notations::document_pdf_storage_key(notation),
                pdf,
                "application/pdf",
            )
            .await
            .unwrap();
        (notation, approved)
    }

    fn assert_client_mailbox_refusal(
        attempt: Result<
            (workflows::StateName, crate::signature::SignatureRequestId),
            super::WorkflowDriveError,
        >,
    ) {
        let error = attempt.unwrap_err();
        assert!(
            matches!(
                error,
                super::WorkflowDriveError::Signature(
                    crate::signature::SignatureError::ClientIdentity
                )
            ),
            "{error}"
        );
    }

    #[tokio::test]
    async fn onboarding_client_mailbox_preflight_refuses_internal_tags_and_accepts_external_tags() {
        use crate::signature::SignatureProvider;
        use store::persons::{NewPerson, Role};

        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (firm, _) =
                store::test_support::seed_firm_with_new_brand(&db, "synthetic-intake").await;
            store::firms::update(
                &db,
                Role::Owner,
                None,
                firm,
                &store::firms::FirmEdit {
                    approved_email_domain: Some("intake.example.test".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let lawyer = store::persons::create(
                &db,
                &NewPerson::with_role(
                    "Synthetic Lawyer",
                    "counsel@intake.example.test",
                    Role::Lawyer,
                ),
            )
            .await
            .unwrap();
            let answers = BTreeMap::from([(GOVERNING_LAW.to_string(), "nevada".to_string())]);
            let source = rules::clauses::compile(ONE_QUESTION_ONBOARDING).unwrap();
            let body =
                super::typst_body_from_template(&source, &answers, &answers, Some("onboarding"));
            let (typst, _) = crate::signature_render::expand_signatures(&body);
            let pdf = pdf::render(&typst).unwrap();
            let directory = tempfile::tempdir().unwrap();
            let provider = crate::signature::FakeSignatureProvider::new_in(directory.path());
            let ctx = super::SendFlowContext {
                application_store: &db,
                runtime: state.workflow_runtime.as_ref(),
                storage: &state.storage,
                acting: Some(lawyer.id),
            };

            for (address, refused) in [
                ("contact+matter@intake.example.test", true),
                ("contact+matter@external.example.test", false),
            ] {
                let project =
                    store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic intake")
                        .await;
                let client =
                    store::persons::create(&db, &NewPerson::new("Synthetic Client", address))
                        .await
                        .unwrap();
                store::projects::add_participation(&db, project.id, lawyer.id, "lawyer")
                    .await
                    .unwrap();
                let (notation, approved) = approved_onboarding_with_pdf(
                    &state, &db, project.id, client.id, lawyer.id, &pdf,
                )
                .await;

                let prepared = super::send_notation_for_signature(
                    &ctx,
                    notation,
                    &provider,
                    super::SendMode::Prepare,
                )
                .await;
                if refused {
                    assert_client_mailbox_refusal(prepared);
                    assert!(store::signatures::latest_for_notation(&db, notation)
                        .await
                        .unwrap()
                        .is_none());
                    let request =
                        record_synthetic_signature_draft(&db, &provider, notation, client.id, &pdf)
                            .await;
                    assert_client_mailbox_refusal(
                        super::send_notation_for_signature(
                            &ctx,
                            notation,
                            &provider,
                            super::SendMode::Send,
                        )
                        .await,
                    );
                    let draft = provider.sender_envelope_status(&request).await.unwrap();
                    assert!(draft.sent_at.is_none());
                    assert_eq!(notation_state(&db, notation).await, approved.as_str());
                } else {
                    let (_, request) = prepared.unwrap();
                    let draft = provider.sender_envelope_status(&request).await.unwrap();
                    assert!(draft.sent_at.is_none());
                    assert!(draft.signers.iter().any(|signer| signer.email == address));
                }
            }
        })
        .await;
    }

    const SYNTHETIC_CLIENT_DECLARATION: &str = "---
kind: declaration
title: Synthetic client declaration
respondent_type: person
confidential: true
prompts:
  governing_law: Which state's law governs?
audiences:
  governing_law: lawyer
choices:
  governing_law:
    nevada: Nevada
    washington: Washington
questionnaire:
  BEGIN:
    _: custom_single_choice__governing_law
  custom_single_choice__governing_law:
    _: END
  END: {}
workflow:
  BEGIN:
    created: lawyer_review
  lawyer_review:
    approved: generate_pdf__declaration
  generate_pdf__declaration:
    generated: sent_for_signature__pending
  sent_for_signature__pending:
    signed: END
  END: {}
---

I observed the synthetic event. The selected law was {{custom_single_choice__governing_law}}.

{{client.signature}} {{client.date}}
";

    async fn assert_approved_declaration_pdf(
        state: &crate::admin::AdminState,
        notation: Uuid,
        lawyer: Uuid,
        client: Uuid,
        bytes: &[u8],
    ) {
        state
            .storage
            .put(
                &store::notations::document_pdf_storage_key(notation),
                bytes,
                "application/pdf",
            )
            .await
            .unwrap();
        let mut session =
            crate::session::SessionData::fresh("synthetic-lawyer", store::persons::Role::Lawyer);
        session.person_id = Some(lawyer);
        let Err(download) =
            super::resolve_intake_review(state, notation, Some("approved-pdf"), &session).await
        else {
            panic!("approved PDF must return a download");
        };
        assert_eq!(download.status(), StatusCode::OK);
        assert_eq!(
            axum::body::to_bytes(download.into_body(), 4096)
                .await
                .unwrap()
                .as_ref(),
            bytes
        );
        let mut client_session =
            crate::session::SessionData::fresh("synthetic-client", store::persons::Role::Client);
        client_session.person_id = Some(client);
        let Err(refusal) =
            super::resolve_intake_review(state, notation, Some("approved-pdf"), &client_session)
                .await
        else {
            panic!("a client-side participant must not get the lawyer download");
        };
        assert_eq!(refusal.status(), StatusCode::FORBIDDEN);
    }

    async fn record_synthetic_signature_draft(
        db: &store::application_store::ApplicationStore,
        provider: &crate::signature::FakeSignatureProvider,
        notation: Uuid,
        draft_signer: Uuid,
        bytes: &[u8],
    ) -> crate::signature::SignatureRequestId {
        use crate::signature::{SignatureManifest, SignatureProvider, SignatureRecipient};

        let signer = store::persons::find_by_id(db, draft_signer)
            .await
            .unwrap()
            .unwrap();
        let request = provider
            .send_for_signature(
                notation,
                bytes,
                &SignatureManifest {
                    recipients: vec![SignatureRecipient {
                        role: "client".into(),
                        name: "Synthetic signer".into(),
                        email: signer.email,
                        routing_order: 1,
                        client_user_id: None,
                    }],
                    fields: Vec::new(),
                },
                super::SendMode::Prepare,
            )
            .await
            .unwrap();
        store::signatures::record_request(
            db,
            notation,
            store::signatures::SignatureProvider::DocuSign,
            &request.0,
        )
        .await
        .unwrap();
        request
    }

    #[tokio::test]
    async fn a_client_declaration_requires_the_client_respondent_even_when_a_draft_exists() {
        use crate::signature::{FakeSignatureProvider, SignatureProvider};

        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            open_notation(&state, &db, "onboarding", client, project).await;
            store::projects::add_participation(&db, project, client, "client")
                .await
                .unwrap();
            let code = "synthetic_client_declaration";
            store::template_source::persist_contents(
                &db,
                &state.storage,
                project,
                code,
                SYNTHETIC_CLIENT_DECLARATION.into(),
                "synthetic-declaration-commit".into(),
            )
            .await
            .unwrap();
            let ctx = super::SendFlowContext {
                application_store: &db,
                runtime: state.workflow_runtime.as_ref(),
                storage: &state.storage,
                acting: Some(lawyer),
            };
            let directory = tempfile::tempdir().unwrap();
            let provider = FakeSignatureProvider::new_in(directory.path());
            for (respondent, draft_signer, refusal) in [
                (lawyer, lawyer, Some("Project client")),
                (client, lawyer, Some("recorded draft")),
                (client, client, None),
            ] {
                let notation = open_notation(&state, &db, code, respondent, project).await;
                let step = post_step(
                    &state,
                    notation,
                    lawyer,
                    &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
                )
                .await;
                assert!(step.status().is_redirection());
                let row = store::notations::find_by_id(&db, notation)
                    .await
                    .unwrap()
                    .unwrap();
                let approved = state
                    .workflow_runtime
                    .approve(notation, row.updated_at.timestamp_micros(), "{}", None)
                    .await
                    .unwrap()
                    .expect("approval advances the workflow");
                super::sync_notation_state(&db, notation, approved.as_str())
                    .await
                    .unwrap();
                assert!(store::signatures::latest_for_notation(&db, notation)
                    .await
                    .unwrap()
                    .is_none());
                let bytes = b"%PDF-1.4\nSynthetic approved PDF";
                assert_approved_declaration_pdf(&state, notation, lawyer, client, bytes).await;
                let request =
                    record_synthetic_signature_draft(&db, &provider, notation, draft_signer, bytes)
                        .await;

                let prepare = super::send_notation_for_signature(
                    &ctx,
                    notation,
                    &provider,
                    super::SendMode::Prepare,
                )
                .await;
                if let Some(message) = refusal {
                    assert!(prepare.unwrap_err().to_string().contains(message));
                    let send = super::send_notation_for_signature(
                        &ctx,
                        notation,
                        &provider,
                        super::SendMode::Send,
                    )
                    .await;
                    assert!(send.unwrap_err().to_string().contains(message));
                    assert_eq!(notation_state(&db, notation).await, approved.as_str());
                    assert!(provider
                        .sender_envelope_status(&request)
                        .await
                        .unwrap()
                        .sent_at
                        .is_none());
                } else {
                    let (_, prepared) = prepare.unwrap();
                    assert_eq!(prepared.0, request.0);
                }
            }
        })
        .await;
    }

    /// LAW-559: a recorded onboarding envelope supersedes its notation once
    /// voided, or once completed from a Draft that never collected the
    /// client's signature — never while out, and never once the client
    /// signed. Superseding frees the matter's onboarding.
    #[tokio::test]
    async fn a_voided_or_firm_only_onboarding_envelope_supersedes_its_notation() {
        use super::super::signature_flow::{supersede_onboarding_envelope, SupersedeRefusal};
        use store::signatures::SignatureProvider::DocuSign;
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, _lawyer) = onboarding_matter(&state, &db).await;
            let supersede = |envelope: String| {
                let db = db.clone();
                let storage = state.storage.clone();
                async move {
                    supersede_onboarding_envelope(&db, &storage, &envelope)
                        .await
                        .unwrap()
                }
            };
            let unknown = Uuid::now_v7().to_string();
            assert_eq!(
                supersede(unknown).await.unwrap_err(),
                SupersedeRefusal::NotRecorded
            );

            // The client signs this Draft: out, then signed, it stays live.
            let signed = open_notation(&state, &db, "onboarding", client, project).await;
            let envelope = Uuid::now_v7().to_string();
            store::signatures::record_request(&db, signed, DocuSign, &envelope)
                .await
                .unwrap();
            assert_eq!(
                supersede(envelope.clone()).await.unwrap_err(),
                SupersedeRefusal::StillOut
            );
            store::signatures::stamp_signed(&db, DocuSign, &envelope, "2026-12-01T00:00:00Z")
                .await
                .unwrap();
            assert_eq!(
                supersede(envelope.clone()).await.unwrap_err(),
                SupersedeRefusal::ClientSigned
            );
            assert_eq!(
                store::notations::live_onboarding(&db, project)
                    .await
                    .unwrap()
                    .map(|n| n.id),
                Some(signed)
            );

            // A void supersedes at once; superseding again keeps that instant.
            let reissue = open_notation(&state, &db, "onboarding", client, project).await;
            let voided = Uuid::now_v7().to_string();
            store::signatures::record_request(&db, reissue, DocuSign, &voided)
                .await
                .unwrap();
            store::signatures::stamp_voided(&db, DocuSign, &voided)
                .await
                .unwrap();
            let stamped = store::notations::find_by_id(&db, reissue)
                .await
                .unwrap()
                .and_then(|n| n.superseded_at);
            assert!(stamped.is_some(), "a void supersedes its notation");
            let (notation, at) = supersede(voided).await.unwrap();
            assert_eq!((notation.id, Some(at)), (reissue, stamped));
            assert_eq!(
                store::notations::live_onboarding(&db, project)
                    .await
                    .unwrap()
                    .map(|n| n.id),
                Some(signed)
            );

            // A Firm-only Draft's completed envelope supersedes.
            publish_firm_only_onboarding(&state, &db, project).await;
            let firm_only = open_notation(&state, &db, "onboarding", client, project).await;
            let completed = Uuid::now_v7().to_string();
            store::signatures::record_request(&db, firm_only, DocuSign, &completed)
                .await
                .unwrap();
            store::signatures::stamp_signed(&db, DocuSign, &completed, "2026-12-02T00:00:00Z")
                .await
                .unwrap();
            assert_eq!(
                store::notations::live_onboarding(&db, project)
                    .await
                    .unwrap()
                    .map(|n| n.id),
                Some(firm_only)
            );
            let (notation, _) = supersede(completed).await.unwrap();
            assert_eq!(notation.id, firm_only);
            assert_eq!(
                store::notations::live_onboarding(&db, project)
                    .await
                    .unwrap()
                    .map(|n| n.id),
                Some(signed)
            );
        })
        .await;
    }

    /// LAW-559: a revised onboarding Draft opens a new notation while the
    /// live one is unsent; once an envelope goes out, that notation holds the
    /// matter until a void supersedes it.
    #[tokio::test]
    async fn a_sent_onboarding_holds_the_matter_until_superseded() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, _lawyer) = onboarding_matter(&state, &db).await;
            let held = || async {
                let template = store::templates::resolve(&db, Some(project), "onboarding")
                    .await
                    .unwrap()
                    .expect("onboarding template");
                crate::project_notation::unfinished_run(
                    &db,
                    project,
                    &template,
                    "client@example.com",
                )
                .await
                .unwrap()
            };
            let first = open_notation(&state, &db, "onboarding", client, project).await;
            assert_eq!(held().await, Some(first));
            publish_firm_only_onboarding(&state, &db, project).await;
            assert_eq!(
                held().await,
                None,
                "a revised Draft opens beside an unsent one"
            );

            let revised = open_notation(&state, &db, "onboarding", client, project).await;
            let envelope = Uuid::now_v7().to_string();
            let docusign = store::signatures::SignatureProvider::DocuSign;
            store::signatures::record_request(&db, revised, docusign, &envelope)
                .await
                .unwrap();
            publish_firm_only_onboarding(&state, &db, project).await;
            assert_eq!(
                held().await,
                Some(revised),
                "a sent notation holds the matter"
            );
            store::signatures::stamp_voided(&db, docusign, &envelope)
                .await
                .unwrap();
            assert_eq!(held().await, None, "a void frees the matter");
        })
        .await;
    }

    /// LAW-465: the bundled catalog onboarding letter reaches lawyer review
    /// when its last, lawyer-audience answer is filed through the walker.
    #[tokio::test]
    async fn the_last_lawyer_answer_advances_the_catalog_onboarding_letter_to_review() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            let notation = open_notation(&state, &db, "onboarding__letter", client, project).await;
            for (code, value) in [
                ("entity", "Synthetic Ventures LLC"),
                ("address__principal_office", "1 Example Way, Reno, NV 89501"),
                ("person__client", "Synthetic Client"),
                ("project__engagement", "Synthetic engagement"),
                ("custom_datetime__engagement_start_date", "2026-09-01"),
                ("custom_text__engagement_scope", "Synthetic scope."),
            ] {
                workflows::answer_step(
                    &db,
                    state.questionnaire_runtime.as_ref(),
                    Some(&state.storage),
                    notation,
                    code,
                    value,
                    workflows::AnswerAuthor::lawyer(Some(lawyer)),
                )
                .await
                .unwrap_or_else(|e| panic!("`{code}`: {e}"));
            }
            let response = post_step(
                &state,
                notation,
                lawyer,
                &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");
        })
        .await;
    }

    /// LAW-465: the bundled catalog mutual NDA reaches lawyer review when its
    /// last answer is filed through the walker. Filed answers stay readable,
    /// a retried fill does not advance a second time, and the completed step
    /// page lands on lawyer review.
    #[tokio::test]
    async fn the_last_lawyer_answer_advances_the_catalog_mutual_nda_to_review() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            let notation = open_notation(&state, &db, "mutual_nda", client, project).await;
            assert_eq!(notation_state(&db, notation).await, "BEGIN");

            let people = [
                ("p0_name", "Avery Example"),
                ("p0_email", "avery@example.com"),
                ("p1_name", "Jordan Example"),
                ("p1_email", "jordan@example.com"),
            ];
            let scalar_steps: &[(&str, &str)] = &[
                ("entity__company", "Example Research LLC"),
                ("entity__other_party", "Jordan Example"),
                ("custom_datetime__effective_date", "2026-01-01"),
                ("custom_text__business_purpose", "a software prototype"),
                ("custom_text__business_term", "one year"),
                ("custom_text__business_survival", "three years"),
                ("jurisdiction__law", "Nevada"),
                ("jurisdiction__seat", "Nevada"),
            ];
            for (code, value) in scalar_steps {
                let response = post_step(
                    &state,
                    notation,
                    lawyer,
                    &[("value", value), ("_nav_question_code", code)],
                )
                .await;
                assert!(response.status().is_redirection(), "`{code}`: {response:?}");
                assert_eq!(
                    notation_state(&db, notation).await,
                    "BEGIN",
                    "`{code}` stays at BEGIN until the last answer"
                );
            }

            let mut notice_fields = people.to_vec();
            notice_fields.push(("_nav_question_code", "people__notices"));
            let response = post_step(&state, notation, lawyer, &notice_fields).await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "BEGIN");

            let mut signatory_fields = people.to_vec();
            signatory_fields.push(("_nav_question_code", "people__signatories"));
            let response = post_step(&state, notation, lawyer, &signatory_fields).await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(
                response.headers()[axum::http::header::LOCATION]
                    .to_str()
                    .unwrap(),
                format!("/app/lawyer/notations/{notation}/review")
            );
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");

            let answers = store::answers::current_for_notation(&db, project, notation)
                .await
                .unwrap();
            let filed: Vec<_> = answers
                .iter()
                .filter_map(|answer| answer.step.as_deref())
                .collect();
            for code in scalar_steps
                .iter()
                .map(|(code, _)| *code)
                .chain(["people__notices", "people__signatories"])
            {
                assert!(
                    filed.contains(&code),
                    "missing filed answer `{code}`: {filed:?}"
                );
            }

            let retry = post_step(&state, notation, lawyer, &[("_nav_action", "resume")]).await;
            assert_ne!(retry.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");
            let events = workflows::StateMachineRuntime::events(
                state.workflow_runtime.as_ref(),
                workflows::MachineKind::Workflow,
                notation,
            )
            .await;
            assert_eq!(events.len(), 1, "the workflow advanced exactly once");

            let Err(redirect) = super::resolve_walker_step(&state, notation, None).await else {
                panic!("a complete questionnaire leaves the step page");
            };
            assert!(redirect.status().is_redirection(), "{redirect:?}");
            assert_eq!(
                redirect.headers()[axum::http::header::LOCATION]
                    .to_str()
                    .unwrap(),
                format!("/app/lawyer/notations/{notation}/review")
            );
        })
        .await;
    }

    /// LAW-465: once the questionnaire is complete, GET `/step` continues to
    /// the lawyer review page.
    #[tokio::test]
    async fn a_completed_questionnaire_step_page_redirects_to_review() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            let notation = open_notation(&state, &db, "onboarding", client, project).await;
            let response = post_step(
                &state,
                notation,
                lawyer,
                &[("value", "nevada"), ("_nav_question_code", GOVERNING_LAW)],
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");

            let Err(redirect) = super::resolve_walker_step(&state, notation, None).await else {
                panic!("a complete questionnaire leaves the step page");
            };
            assert!(redirect.status().is_redirection(), "{redirect:?}");
            assert_eq!(
                redirect.headers()[axum::http::header::LOCATION]
                    .to_str()
                    .unwrap(),
                format!("/app/lawyer/notations/{notation}/review")
            );

            let Err(json) = super::resolve_walker_step(&state, notation, Some("json")).await else {
                panic!("json stays on the machine surface");
            };
            assert_eq!(json.status(), StatusCode::OK);
            let body = axum::body::to_bytes(json.into_body(), 4096).await.unwrap();
            let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(body["complete"], true);
        })
        .await;
    }

    /// The catalog onboarding letter at lawyer review goes back to the client
    /// for the flagged answer and returns to review once it is re-collected.
    #[tokio::test]
    async fn the_catalog_onboarding_letter_goes_back_for_changes_and_returns_to_review() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            let notation = open_notation(&state, &db, "onboarding__letter", client, project).await;
            for (code, value) in [
                ("entity", "Synthetic Ventures LLC"),
                ("address__principal_office", "1 Example Way, Reno, NV 89501"),
                ("person__client", "synthetic@example.test"),
                ("project__engagement", "Synthetic engagement"),
                ("custom_datetime__engagement_start_date", "2026-09-01"),
                ("custom_text__engagement_scope", "Synthetic scope."),
                (GOVERNING_LAW, "nevada"),
            ] {
                workflows::answer_step(
                    &db,
                    state.questionnaire_runtime.as_ref(),
                    Some(&state.storage),
                    notation,
                    code,
                    value,
                    workflows::AnswerAuthor::lawyer(Some(lawyer)),
                )
                .await
                .unwrap_or_else(|e| panic!("`{code}`: {e}"));
            }
            let response = post_step(&state, notation, lawyer, &[("_nav_action", "resume")]).await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");

            let mut session = crate::session::SessionData::fresh(
                "synthetic-lawyer",
                store::persons::Role::Lawyer,
            );
            session.person_id = Some(lawyer);
            let response = super::request_changes_post(
                axum::extract::State(state.clone()),
                axum::extract::Path(notation),
                Some(axum::Extension(session)),
                axum::Form(BTreeMap::from([
                    ("q:person__client".to_string(), "on".to_string()),
                    ("note".to_string(), "Use the client's name.".to_string()),
                ])),
            )
            .await;
            assert!(response.status().is_redirection(), "{response:?}");
            assert_eq!(notation_state(&db, notation).await, "reask__client");
            let request = store::reask::latest_change_request(&db, notation)
                .await
                .unwrap()
                .expect("the change request is recorded");
            assert_eq!(
                request.flagged_questions,
                vec!["person__client".to_string()]
            );

            super::resubmit_reask(
                &db,
                state.workflow_runtime.as_ref(),
                Some(&state.storage),
                notation,
                Some(lawyer),
                &BTreeMap::from([("person__client".to_string(), "Synthetic Client".to_string())]),
            )
            .await
            .unwrap();
            assert_eq!(notation_state(&db, notation).await, "lawyer_review");
        })
        .await;
    }

    /// LAW-465: the last answer was filed and the questionnaire completed,
    /// but the request failed before the workflow began, leaving the
    /// notation at BEGIN. A retried fill begins the workflow, and a further
    /// retry does not advance it a second time.
    #[tokio::test]
    async fn a_retried_fill_resumes_an_interrupted_completion_exactly_once() {
        store::test_support::with_postgres(async {
            let (state, db) = postgres_walk_state().await;
            let (project, client, lawyer) = onboarding_matter(&state, &db).await;
            let notation = open_notation(&state, &db, "onboarding", client, project).await;
            let completed = workflows::answer_step(
                &db,
                state.questionnaire_runtime.as_ref(),
                Some(&state.storage),
                notation,
                GOVERNING_LAW,
                "nevada",
                workflows::AnswerAuthor::lawyer(Some(lawyer)),
            )
            .await
            .unwrap();
            assert_eq!(completed, workflows::NextStep::QuestionnaireComplete);
            assert_eq!(notation_state(&db, notation).await, "BEGIN");

            for _ in 0..2 {
                let response =
                    post_step(&state, notation, lawyer, &[("_nav_action", "resume")]).await;
                assert_ne!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
                assert_eq!(notation_state(&db, notation).await, "lawyer_review");
            }
            let events = workflows::StateMachineRuntime::events(
                state.workflow_runtime.as_ref(),
                workflows::MachineKind::Workflow,
                notation,
            )
            .await;
            assert_eq!(events.len(), 1, "the workflow advanced exactly once");
        })
        .await;
    }

    async fn postgres_walk_state() -> (
        crate::admin::AdminState,
        store::application_store::ApplicationStore,
    ) {
        let db = store::application_store::ApplicationStore::uninitialized();
        let app = crate::test_support::app_state(db.clone()).await;
        store::seed::seed_canonical(&db, &app.storage)
            .await
            .expect("canonical seed");
        let state = crate::admin::AdminState {
            application_store: app.application_store,
            workflow_runtime: app.workflow_runtime,
            signature_provider: app.signature_provider,
            retainer_intake_questionnaire: workflows::retainer_intake_questionnaire(),
            questionnaire_runtime: app.questionnaire_runtime,
            storage: app.storage,
            assets_storage: app.assets_storage,
            forms_registry: app.forms_registry,
            email: app.email,
            billing_provider: app.billing_provider,
            contract_reviewer: app.contract_reviewer,
            bootstrap_owner_email: app.bootstrap_owner_email,
            on_call_lawyer_email: app.on_call_lawyer_email,
            bootstrap_company: crate::admin::bootstrap_company_from_env(),
            sessions: app.sessions,
            secure_cookies: false,
            attachment_scanner: app.attachment_scanner,
            runtime_kms: app.runtime_kms,
            twilio_registry: None,
        };
        (state, db)
    }
}
