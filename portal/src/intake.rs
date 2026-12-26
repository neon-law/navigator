//! `/app/projects/{project_code}/intake/:notation_id` — the client self-serve
//! intake surface (the magic link).
//!
//! A client answers (or confirms) the client-facing questions on a
//! notation, one per step, pre-filled with anything lawyer already entered
//! on their behalf. It is the demand-side mirror of the admin walker
//! (`portal::retainer_walk`): same notation, both authorships interleaved.
//!
//! Auth is the same cookie-session + row-scope every other `/app/*`
//! page uses — no second token scheme. A non-participant gets `404`, never
//! `403`. The client may edit only while the notation is *still in
//! intake*: once it has gone out for signature the answers are frozen, so
//! the page shows the "your part is done" landing instead of a form.
//!
//! Two routes:
//!
//! - `GET …/intake/:notation_id` — the current client step, or the
//!   completion landing.
//! - `POST …/intake/:notation_id` — save one answer (`source = client`)
//!   and advance.

use axum::extract::{Extension, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use uuid::Uuid;

use store::question_registry::{Cardinality, QuestionType};
use workflows::notation_session::{self, ClientIntakeStep};
use String;

use crate::admin::AdminState;
use crate::session::SessionData;

/// A notation past intake — gone out for signature or finished — no
/// longer takes client edits; its assembled bytes are being signed.
fn is_past_intake(state: &str) -> bool {
    state.starts_with("sent_for_signature") || state == workflows::StateName::END
}

/// Find the first notation on a client-visible matter whose client-facing
/// questionnaire still needs an answer. The matter visibility check is kept
/// here beside the intake route's authoritative check; the matter page only
/// receives a link after the same client-side participation predicate passes.
pub(crate) async fn pending_client_intake_for_project(
    application_store: &store::application_store::ApplicationStore,
    storage: &std::sync::Arc<dyn cloud::StorageService>,
    session: &SessionData,
    project_id: Uuid,
) -> Result<Option<Uuid>, String> {
    if session.role != store::persons::Role::Client || session.person_id.is_none() {
        return Ok(None);
    }
    let visible =
        store::projects::can_access_as_client(application_store, session.person_id, project_id)
            .await
            .map_err(|e| e.to_string())?;
    if !visible {
        return Ok(None);
    }

    let notations = store::notations::current_by_projects(application_store, &[project_id])
        .await
        .map_err(|e| e.to_string())?;
    for notation in notations.into_iter().rev() {
        if notation.superseded_at.is_some() || is_past_intake(&notation.state) {
            continue;
        }
        let step = match notation_session::client_intake_step(
            application_store,
            Some(storage),
            notation.id,
        )
        .await
        {
            // A matter can carry a document-only notation. It has no
            // client-facing questionnaire to continue, but that should not
            // make the matter page itself unavailable.
            Err(
                workflows::notation_session::NotationSessionError::TemplateHasNoQuestionnaire(_)
                | workflows::notation_session::NotationSessionError::QuestionNotSeeded(_),
            ) => {
                continue;
            }
            Err(error) => return Err(error.to_string()),
            Ok(step) => step,
        };
        if matches!(step, ClientIntakeStep::NeedsAnswer { .. }) {
            return Ok(Some(notation.id));
        }
    }
    Ok(None)
}

/// Seeded jurisdiction names a question's select offers, per the
/// registry's `jurisdiction_type_filter` (today: `country` questions).
/// Empty for every other `answer_type`, so callers can pass it
/// unconditionally.
pub(crate) async fn jurisdiction_option_names(
    application_store: &store::application_store::ApplicationStore,
    answer_type: &str,
) -> Vec<String> {
    let Some(filter) =
        QuestionType::from_token(answer_type).and_then(|t| t.jurisdiction_type_filter())
    else {
        return Vec::new();
    };
    match store::jurisdictions::list_by_type(application_store, filter).await {
        Ok(rows) => rows.into_iter().map(|r| r.name).collect(),
        Err(e) => {
            tracing::error!(error = %e, answer_type, "intake: loading jurisdiction options failed");
            Vec::new()
        }
    }
}

/// One selectable existing row for a record/reference question — the
/// `{id, name}` a DB-backed picker offers to the site intake flow.
/// CLI walker numbers into a pick-list. `id` is what a picker selection
/// posts back (over the free-typed `value`), so the stored answer carries
/// the row it selected, not just its display string.
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct Candidate {
    pub id: uuid::Uuid,
    pub name: String,
    /// The person's mailbox — empty for a non-person candidate (a
    /// jurisdiction/country row, or the matter's entity). ENG-454's browser
    /// `Field::person_picker` needs it; the CLI pick-list and
    /// `resolve_reference_answer`'s id/name matching never read it.
    #[serde(default)]
    pub email: String,
}

/// The existing rows a record/reference **singular** question may pick
/// from. Global seed reference data (`country`/`jurisdiction`) lists every
/// seeded row; `person`/`entity` are **project-scoped** to the notation's
/// matter (the people on the matter, the matter's entity) — never every
/// row in the DB (see the `authorization-model` skill). Empty for free-text
/// primitives, aggregates, and any type with no candidate source.
///
/// Errors on a DB failure rather than returning an empty list: a swallowed
/// error would make a partial/empty candidate set look *authoritative*, and
/// the POST resolver would then reject a valid pick as off-list. Callers
/// choose the failure mode — the GET step tolerates it (empty display), the
/// POST resolver propagates it (a loud `500`, never a silent no-advance).
pub(crate) async fn reference_candidates(
    application_store: &store::application_store::ApplicationStore,
    answer_type: &str,
    notation_id: uuid::Uuid,
) -> Result<Vec<Candidate>, CandidateError> {
    let Some(qt) = QuestionType::from_token(answer_type) else {
        return Ok(Vec::new());
    };
    if qt.cardinality() != Cardinality::Singular {
        return Ok(Vec::new());
    }
    match qt {
        QuestionType::Country | QuestionType::Jurisdiction => {
            Ok(jurisdiction_candidates(application_store, qt.jurisdiction_type_filter()).await?)
        }
        QuestionType::Person => project_person_candidates(application_store, notation_id).await,
        QuestionType::Entity => {
            Ok(project_entity_candidates(application_store, notation_id).await?)
        }
        // entity_type / product / project keep the free-text path
        // for now — no picker yet.
        _ => Ok(Vec::new()),
    }
}

/// Seeded jurisdictions, optionally narrowed to one `jurisdiction_type`
/// (`country`). Global reference data — no project scope. The table
/// lives in SurrealDB since ENG-20.
async fn jurisdiction_candidates(
    application_store: &store::application_store::ApplicationStore,
    type_filter: Option<&str>,
) -> Result<Vec<Candidate>, store::jurisdictions::JurisdictionError> {
    let rows = match type_filter {
        Some(filter) => store::jurisdictions::list_by_type(application_store, filter).await?,
        None => store::jurisdictions::list_governing(application_store).await?,
    };
    Ok(rows
        .into_iter()
        .map(|r| Candidate {
            id: r.id,
            name: r.name,
            email: String::new(),
        })
        .collect())
}

/// The project a notation belongs to, for project-scoped candidate lists.
/// `Ok(None)` means the notation or its project row is genuinely absent;
/// a DB failure propagates so a transient error isn't read as "no scope".
async fn project_for_notation(
    application_store: &store::application_store::ApplicationStore,
    notation_id: uuid::Uuid,
) -> Result<Option<store::projects::Project>, CandidateError> {
    let Some(notation) = store::notations::find_by_id(application_store, notation_id).await? else {
        return Ok(None);
    };
    Ok(store::projects::find_by_id(application_store, notation.project_id).await?)
}

/// People on the notation's matter — everyone with a `person_project_roles`
/// row on the project, plus the client/lawyer DRIs (who may be named on the
/// project directly without a participation row). Project-scoped, so the
/// picker never offers a person from an unrelated matter. A failed role
/// lookup errors rather than truncating the list to just the DRIs.
/// A candidate lookup that failed.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CandidateError {
    #[error("database: {0}")]
    Db(String),
    #[error(transparent)]
    Person(#[from] store::persons::PersonError),
    #[error(transparent)]
    Jurisdiction(#[from] store::jurisdictions::JurisdictionError),
    #[error(transparent)]
    Project(#[from] store::projects::ProjectStoreError),
    #[error(transparent)]
    Entity(#[from] store::entities::EntityError),
    #[error(transparent)]
    Notation(#[from] store::notations::NotationError),
}

impl From<String> for CandidateError {
    fn from(message: String) -> Self {
        Self::Db(message)
    }
}

async fn project_person_candidates(
    application_store: &store::application_store::ApplicationStore,
    notation_id: uuid::Uuid,
) -> Result<Vec<Candidate>, CandidateError> {
    let Some(project) = project_for_notation(application_store, notation_id).await? else {
        return Ok(Vec::new());
    };
    // Every person on the matter, DRIs included — they are membership rows
    // now, so there is nothing to union in separately.
    let ids: Vec<uuid::Uuid> =
        store::projects::participations_for_project(application_store, project.id)
            .await?
            .into_iter()
            .map(|role| role.person_id)
            .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Ok(store::persons::find_by_ids(application_store, &ids)
        .await?
        .into_iter()
        .map(|p| Candidate {
            id: p.id,
            name: p.name,
            email: p.email,
        })
        .collect())
}

/// The matter's entity — the one legal Entity the notation's project is
/// bound to. Project-scoped: a single candidate (or none if it vanished).
async fn project_entity_candidates(
    application_store: &store::application_store::ApplicationStore,
    notation_id: uuid::Uuid,
) -> Result<Vec<Candidate>, CandidateError> {
    let Some(project) = project_for_notation(application_store, notation_id).await? else {
        return Ok(Vec::new());
    };
    Ok(
        store::entities::find_by_id(application_store, project.entity_id)
            .await?
            .map(|e| Candidate {
                id: e.id,
                name: e.name,
                email: String::new(),
            })
            .into_iter()
            .collect(),
    )
}

/// Whether a submitted display name must match a seeded row from the
/// closed candidate list rather than being kept as free text. Only
/// `country` today: the browser `<select>` and the CLI pick-list both offer
/// the full seeded set, so an off-list value is a mistake to reject. Every
/// other reference (`jurisdiction`/`project`/…) and every record type keeps
/// the free-text path — a picker selection still resolves its id through the
/// posted `id` field regardless.
fn reference_requires_pick(answer_type: &str) -> bool {
    matches!(
        QuestionType::from_token(answer_type),
        Some(QuestionType::Country)
    )
}

/// How a submitted scalar answer to a record/reference question resolves.
pub(crate) enum ReferenceResolution {
    /// Store `value` (the row's display name), embedding `id` when the
    /// answer selected — or resolved to — an existing row.
    Resolved {
        value: String,
        id: Option<uuid::Uuid>,
    },
    /// A reference pick that names no in-scope row; the walk must not
    /// advance. Carries the message a re-rendered form shows.
    Rejected(&'static str),
}

/// Resolve a scalar POST body for one record/reference question. A picker
/// selection posts `id` (the CLI, and a future id-posting select); the
/// browser's `country` `<select>` still posts the display name as `value`,
/// which resolves to the same seeded row's id. A record type (`person`/
/// `entity`) with no `id` keeps the free-text create path. Both write sites
/// (lawyer [`crate::retainer_walk::step_post`] and client [`intake_save`])
/// share this so the `id`-in-envelope contract holds either side.
pub(crate) async fn resolve_reference_answer(
    application_store: &store::application_store::ApplicationStore,
    answer_type: &str,
    notation_id: uuid::Uuid,
    body: &[(String, String)],
) -> Result<ReferenceResolution, CandidateError> {
    // ENG-505: a `multiple_choice` answer posts several `value` fields, one
    // per checked card — an ordered-pairs body (rather than a `BTreeMap`,
    // which can hold only the last of any repeated key) is what lets this
    // read every one of them. Stored as one JSON array; the closed-choice
    // guard (`workflows::notation_session::ensure_declared_choice`) checks
    // each selected key against the question's declared set on write.
    if answer_type == "multiple_choice" {
        let selected: Vec<&str> = body
            .iter()
            .filter(|(k, _)| k == "value")
            .map(|(_, v)| v.as_str())
            .collect();
        let value = serde_json::to_string(&selected).unwrap_or_else(|_| "[]".to_string());
        return Ok(ReferenceResolution::Resolved { value, id: None });
    }
    // Propagate a candidate-lookup failure as an error (the caller maps it to
    // a `500`) rather than validating a pick against a silently-empty list.
    let candidates = reference_candidates(application_store, answer_type, notation_id).await?;
    // A picker selection: `id` names the chosen row. Validate it against the
    // in-scope candidates so a hand-crafted POST can't smuggle an
    // out-of-scope id (an unrelated matter's person, a made-up uuid).
    if let Some(id_str) = body
        .iter()
        .find(|(k, _)| k == "id")
        .map(|(_, v)| v.trim())
        .filter(|s| !s.is_empty())
    {
        let Ok(id) = uuid::Uuid::parse_str(id_str) else {
            return Ok(ReferenceResolution::Rejected(
                "Choose an option from the list.",
            ));
        };
        return Ok(match candidates.iter().find(|c| c.id == id) {
            Some(c) => ReferenceResolution::Resolved {
                value: c.name.clone(),
                id: Some(c.id),
            },
            None => ReferenceResolution::Rejected("Choose an option from the list."),
        });
    }
    // No `id`: the display-name path. `value` names the row.
    let value = body
        .iter()
        .find(|(k, _)| k == "value")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if reference_requires_pick(answer_type) {
        // A `country` must match a seeded row; resolve its id from the name
        // and reject an off-list value, exactly as the `<select>` enforced —
        // now also storing the id.
        return Ok(match candidates.iter().find(|c| c.name == value) {
            Some(c) => ReferenceResolution::Resolved {
                value: c.name.clone(),
                id: Some(c.id),
            },
            None => ReferenceResolution::Rejected("Choose an option from the list."),
        });
    }
    // A record type may create a new row: free text, no resolved id.
    Ok(ReferenceResolution::Resolved { value, id: None })
}

/// Resolve `(project_id, notation_id)` to a notation the caller may see,
/// or a `404` response. Enforces, in order: the notation exists, it
/// belongs to *this* project, and the caller may see the project.
async fn visible_notation(
    application_store: &store::application_store::ApplicationStore,
    session: &SessionData,
    project_id: Uuid,
    notation_id: Uuid,
) -> Result<(store::notations::Notation, bool), Response> {
    let notation = store::notations::find_by_id(application_store, notation_id)
        .await
        .ok()
        .flatten()
        .ok_or_else(not_found)?;
    if notation.is_counsel_preview() {
        return Err(not_found());
    }
    if notation.project_id != project_id {
        if let Some(owner) = session.person_id.filter(|id| *id == notation.person_id) {
            if let Some(url) = store::personal_projects::moved_intake(
                project_id,
                notation_id,
                owner,
                views::brand::brand_key().as_str(),
            )
            .await
            .map_err(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())?
            {
                return Err(
                    Redirect::to(&crate::client_portal::path_for_role(session.role, url))
                        .into_response(),
                );
            }
        }
        return Err(not_found());
    }
    let visible = store::projects::can_access_as_client(
        application_store,
        session.person_id,
        project_id,
    )
    .await
    .map_err(|e| {
        tracing::error!(error = %e, %project_id, %notation_id, "intake: client visibility lookup failed");
        (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
    })?;
    if !visible {
        return Err(not_found());
    }
    let Some(person) = session.person_id else {
        return Err(not_found());
    };
    let personal = store::personal_projects::owner_access(
        project_id,
        person,
        views::brand::brand_key().as_str(),
    )
    .await
    .map_err(|error| {
        tracing::error!(%error, "personal Project lookup failed");
        StatusCode::SERVICE_UNAVAILABLE.into_response()
    })?;
    if personal == Some(false) || (personal == Some(true) && notation.person_id != person) {
        return Err(not_found());
    }
    Ok((notation, personal == Some(true)))
}

/// The bound template's title, for the page chrome. Falls back to a
/// generic label if the template vanished.
async fn flow_label(
    application_store: &store::application_store::ApplicationStore,
    template_id: Uuid,
) -> String {
    store::templates::find_by_id(application_store, template_id)
        .await
        .ok()
        .flatten()
        .map_or_else(|| "intake".to_string(), |t| t.title)
}

/// Resolve the client's current intake state for `GET
/// /app/projects/{project_code}/intake/:notation_id`, in the wasm-safe shape the Dioxus
/// page renders (#956 Phase 4).
///
/// The Dioxus route's pre-layer calls this and injects the result, because
/// resolving a step means calling `workflows::notation_session` and `webapp`
/// does not depend on `workflows`. `Err` is the response to return instead of
/// rendering — a `404` for an unknown or unauthorised notation (never a `403`,
/// so the page never confirms a matter exists), or a `500` on a read failure.
pub(crate) async fn resolve_intake_state(
    state: &AdminState,
    session: Option<&SessionData>,
    project_id: Uuid,
    notation_id: Uuid,
    requested_question: Option<&str>,
) -> Result<webapp::client_intake::IntakeState, Response> {
    let session = session.ok_or_else(not_found)?;
    let (notation, personal) =
        visible_notation(&state.application_store, session, project_id, notation_id).await?;
    let project = store::projects::find_by_id(&state.application_store, project_id)
        .await
        .map_err(|e| {
            tracing::error!(error = %e, %project_id, "intake: project lookup failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        })?
        .ok_or_else(not_found)?;
    let flow_label = flow_label(&state.application_store, notation.template_id).await;

    let step = notation_session::client_intake_step_at(
        &state.application_store,
        Some(&state.storage),
        notation_id,
        requested_question,
    )
    .await
    .map_err(|e| {
        tracing::error!(error = %e, %notation_id, "intake: client_intake_step failed");
        (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
    })?;

    // Completed client intake is the completion landing, not an editable form.
    if is_past_intake(&notation.state) {
        return Ok(completed_intake(
            session.role,
            personal,
            notation_id,
            project.code,
            flow_label,
            total_of(&step),
        ));
    }

    Ok(match step {
        ClientIntakeStep::NeedsAnswer {
            question,
            prior_value,
            position,
            total,
            steps,
        } => {
            let steps = steps
                .iter()
                .map(|code| {
                    webapp::components::StepMeta::new(
                        code.as_str(),
                        crate::retainer_walk::humanize_state_label(code),
                    )
                })
                .collect();
            let country_options =
                jurisdiction_option_names(&state.application_store, &question.answer_type).await;
            let choices = question
                .choices
                .into_iter()
                .map(|c| (c.value, c.label))
                .collect();
            // Same tolerance as the lawyer walker's render path: an empty
            // list (free-text path) rather than failing the whole step.
            let person_candidates = reference_candidates(
                &state.application_store,
                &question.answer_type,
                notation_id,
            )
            .await
            .unwrap_or_else(|e| {
                tracing::error!(error = %e, %notation_id, "intake: reference_candidates failed");
                Vec::new()
            })
            .into_iter()
            .map(|c| webapp::components::PersonChoice::new(c.id.to_string(), c.name, c.email))
            .collect();
            webapp::client_intake::IntakeState::NeedsAnswer(Box::new(
                webapp::client_intake::IntakeStepData {
                    project_id: project_id.to_string(),
                    project_code: project.code,
                    notation_id: notation_id.to_string(),
                    flow_label,
                    question_code: question.code,
                    question_prompt: question.prompt,
                    answer_type: question.answer_type,
                    help_text: question.help_text,
                    prior_value: prior_value.unwrap_or_default(),
                    country_options,
                    choices,
                    person_candidates,
                    steps,
                    position,
                    total,
                },
            ))
        }
        ClientIntakeStep::Complete { total } => completed_intake(
            session.role,
            personal,
            notation_id,
            project.code,
            flow_label,
            total,
        ),
    })
}

fn completed_intake(
    role: store::persons::Role,
    personal: bool,
    notation_id: Uuid,
    project_code: String,
    flow_label: String,
    total: usize,
) -> webapp::client_intake::IntakeState {
    if personal {
        webapp::client_intake::IntakeState::SelfServeComplete {
            draft_url: crate::client_portal::path_for_role(
                role,
                format!("/portal/projects/{project_code}/intake/{notation_id}/draft.pdf"),
            ),
        }
    } else {
        webapp::client_intake::IntakeState::Complete {
            project_code,
            flow_label,
            total,
        }
    }
}

/// Owner-only copy of the filled government form for a self-service formation.
pub async fn formation_draft(
    State(state): State<AdminState>,
    Path((code, id)): Path<(String, Uuid)>,
    session: Option<Extension<SessionData>>,
) -> Response {
    let Some(Extension(session)) = session else {
        return not_found();
    };
    let Some(project) = store::projects::id_for_code(&state.application_store, &code).await else {
        return not_found();
    };
    let (notation, true) =
        (match visible_notation(&state.application_store, &session, project, id).await {
            Ok(visible) => visible,
            Err(response) => return response,
        })
    else {
        return not_found();
    };
    render_formation_draft(&state, notation).await
}

/// A participating lawyer may download the selected client's formation draft.
pub async fn lawyer_formation_draft(
    State(state): State<AdminState>,
    Path(id): Path<Uuid>,
    session: Option<Extension<SessionData>>,
) -> Response {
    let Some(Extension(session)) = session else {
        return not_found();
    };
    let Ok(Some(notation)) = store::notations::find_by_id(&state.application_store, id).await
    else {
        return not_found();
    };
    let Ok(projects) = store::access::formation_projects_for_lawyer(
        &state.application_store,
        session.person_id,
        session.role,
        views::brand::brand_key().as_str(),
    )
    .await
    else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    if !projects
        .iter()
        .any(|(p, respondent)| p.id == notation.project_id && *respondent == notation.person_id)
    {
        return not_found();
    }
    render_formation_draft(&state, notation).await
}

async fn render_formation_draft(
    state: &AdminState,
    notation: store::notations::Notation,
) -> Response {
    let id = notation.id;
    let template =
        store::templates::find_by_id(&state.application_store, notation.template_id).await;
    if !matches!(template, Ok(Some(t)) if t.code == store::personal_projects::FORMATION && t.form_code.as_deref() == Some(store::personal_projects::FORMATION))
    {
        return not_found();
    }
    let result: anyhow::Result<Vec<u8>> = async {
        let form = state
            .forms_registry
            .iter()
            .find(|form| form.code == store::personal_projects::FORMATION)
            .ok_or_else(|| anyhow::anyhow!("missing formation form"))?;
        let blank = state.assets_storage.get(form.object_path).await?;
        form.verify(&blank.bytes)?;
        let (keys, _) = crate::retainer_walk::build_answer_context(
            &state.application_store,
            Some(&state.storage),
            id,
        )
        .await?;
        let fields = forms::fill_values(form.code, &keys)?
            .ok_or_else(|| anyhow::anyhow!("missing formation field map"))?;
        Ok(
            tokio::task::spawn_blocking(move || pdf::fill_acroform(&blank.bytes, &fields))
                .await??,
        )
    }
    .await;
    match result {
        Ok(bytes) => (
            [
                (axum::http::header::CONTENT_TYPE, "application/pdf"),
                (
                    axum::http::header::CONTENT_DISPOSITION,
                    "attachment; filename=nevada-llc-draft.pdf",
                ),
                (axum::http::header::CACHE_CONTROL, "private, no-store"),
            ],
            bytes,
        )
            .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            "Your draft PDF is temporarily unavailable.",
        )
            .into_response(),
    }
}

/// `POST /app/projects/{project_code}/intake/{notation_id}` — save one
/// client-sourced answer and advance. The body is the whole form: one
/// `value` field for scalar questions, or the `people_list` widget's
/// `p{row}_{part}` inputs assembled into a JSON answer.
pub async fn intake_save(
    State(state): State<AdminState>,
    Path((project_code, notation_id)): Path<(String, Uuid)>,
    session: Option<Extension<SessionData>>,
    // Ordered pairs, not a `BTreeMap`: a `multiple_choice` question posts
    // several same-named `value` fields (one per checked card), and a map
    // can hold only the last of any repeated key.
    axum::Form(pairs): axum::Form<Vec<(String, String)>>,
) -> Response {
    let body: std::collections::BTreeMap<String, String> = pairs.iter().cloned().collect();
    let Some(Extension(session)) = session else {
        return not_found();
    };
    let Some(project_id) =
        store::projects::id_for_code(&state.application_store, &project_code).await
    else {
        return not_found();
    };
    let (notation, _) =
        match visible_notation(&state.application_store, &session, project_id, notation_id).await {
            Ok(n) => n,
            Err(resp) => return resp,
        };
    // An answer must be attributable to a person; an anonymous session
    // can't author one.
    let Some(person_id) = session.person_id else {
        return not_found();
    };
    let back = crate::client_portal::path_for_role(
        session.role,
        format!("/portal/projects/{project_code}/intake/{notation_id}"),
    );
    // Frozen: bounce back to GET, which renders the completion landing.
    if is_past_intake(&notation.state) {
        return Redirect::to(&back).into_response();
    }

    // Re-derive which question the client is on so a stale or hand-crafted
    // POST can't write an answer out of order.
    let requested_code = body.get("_nav_question_code").map(String::as_str);
    let step = match notation_session::client_intake_step_at(
        &state.application_store,
        Some(&state.storage),
        notation_id,
        requested_code,
    )
    .await
    {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "intake: client_intake_step failed");
            if requested_code.is_some() {
                return Redirect::to(&format!(
                    "{back}?error={}",
                    crate::admin::encode_query_value("That question is no longer available.")
                ))
                .into_response();
            }
            return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
        }
    };
    if body
        .get("_nav_action")
        .is_some_and(|action| action == "back")
    {
        let ClientIntakeStep::NeedsAnswer {
            steps, position, ..
        } = step
        else {
            return Redirect::to(&back).into_response();
        };
        let Some(previous) = position.checked_sub(2).and_then(|index| steps.get(index)) else {
            return Redirect::to(&back).into_response();
        };
        return Redirect::to(&format!("{back}?question={previous}")).into_response();
    }
    let ClientIntakeStep::NeedsAnswer {
        question,
        position,
        steps,
        ..
    } = step
    else {
        // Already done — nothing to save.
        return Redirect::to(&back).into_response();
    };
    save_client_intake_answer(ClientIntakeSave {
        state: &state,
        notation_id,
        back: &back,
        person_id,
        question,
        position,
        steps,
        body: &body,
        pairs: &pairs,
    })
    .await
}

struct ClientIntakeSave<'a> {
    state: &'a AdminState,
    notation_id: Uuid,
    back: &'a str,
    person_id: Uuid,
    question: notation_session::QuestionDescriptor,
    position: usize,
    steps: Vec<String>,
    body: &'a std::collections::BTreeMap<String, String>,
    pairs: &'a [(String, String)],
}

async fn save_client_intake_answer(input: ClientIntakeSave<'_>) -> Response {
    let ClientIntakeSave {
        state,
        notation_id,
        back,
        person_id,
        question,
        position,
        steps,
        body,
        pairs,
    } = input;
    let (value, reference_id) = if store::question_registry::answer_type_is_aggregate(
        &question.answer_type,
    ) {
        (crate::people_list_answer::assemble(body), None)
    } else {
        let resolved = match resolve_reference_answer(
            &state.application_store,
            &question.answer_type,
            notation_id,
            pairs,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::error!(error = %e, %notation_id, "intake: resolve_reference_answer failed");
                return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
            }
        };
        match resolved {
            ReferenceResolution::Resolved { value, id } => (value, id),
            // The page renders through Dioxus on the `GET`, so the rejection
            // redirects back to it (post/redirect/get) with the reason as the
            // `?error=` flash it reads. The answer is not recorded, so the same
            // question comes back with what the client already had.
            ReferenceResolution::Rejected(error) => {
                return Redirect::to(&format!(
                    "{back}?error={}",
                    crate::admin::encode_query_value(error)
                ))
                .into_response();
            }
        }
    };

    if let Err(e) = notation_session::record_client_answer_with_reference(
        &state.application_store,
        Some(&state.storage),
        notation_id,
        question.code.as_str(),
        value.as_str(),
        reference_id,
        person_id,
    )
    .await
    {
        // An off-list choice takes the same post/redirect/get flash the
        // rejected reference pick above uses: the answer is not recorded, so
        // the same question comes back rather than the walk stalling on a
        // `500`. The radio group cannot post an off-list value, so this is a
        // hand-crafted POST.
        if let notation_session::NotationSessionError::UndeclaredChoice { state, .. } = &e {
            tracing::warn!(
                %notation_id,
                %state,
                "intake: refused an answer naming an undeclared choice"
            );
            return Redirect::to(&format!(
                "{back}?error={}",
                crate::admin::encode_query_value("Choose an option from the list.")
            ))
            .into_response();
        }
        tracing::error!(error = %e, %notation_id, "intake: record_client_answer failed");
        return (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response();
    }
    match steps.get(position) {
        Some(next_question) => {
            Redirect::to(&format!("{back}?question={next_question}")).into_response()
        }
        None => Redirect::to(back).into_response(),
    }
}

/// Pull the `total` out of either step variant.
fn total_of(step: &ClientIntakeStep) -> usize {
    match step {
        ClientIntakeStep::NeedsAnswer { total, .. } | ClientIntakeStep::Complete { total } => {
            *total
        }
    }
}

/// The `404` the Dioxus intake route's pre-layer returns for an unknown or
/// unauthorised notation — the same page the handler returned, and never a
/// `403`, which would confirm the matter exists.
pub(crate) fn client_intake_not_found() -> Response {
    not_found()
}

fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        webapp::error_pages::not_found_signed_in(),
    )
        .into_response()
}

#[cfg(test)]
mod tests {}
