//! `POST /app/projects/{project_code}/notations/new` — open a
//! notation for an **existing** Project from a template authored in that
//! Project's git repo.
//!
//! This is the project-scoped half of the one `notation create` front door
//! (issue #252, slice 2). It is a thin adapter: it resolves the project and
//! the client Person, then hands off to
//! [`workflows::prepare_notation_from_repo`], which runs the shared
//! `read-repo → validate → persist` engine ([`store::template_source`]) and
//! opens the notation pinned to the just-saved immutable version — the same
//! function the CLI's `notation create --project` drives over HTTP, so both
//! surfaces auto-save the template the same way with no separate `import`
//! step. Creation is lawyer-only *and* matter-scoped: the route lives under
//! `/app/projects` and additionally requires the acting lawyer to participate
//! in the target project (`access::can_see_project`; admin bypasses), so a
//! lawyer session cannot open a notation in a matter outside its scope.
//! `lawyer_review` remains the gate before any binding step (enforced
//! downstream by N116 + the workflow).

use std::sync::Arc;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::{Extension, Form};
use serde::Deserialize;
use uuid::Uuid;

use crate::admin::AdminState;
use crate::session::SessionData;
use store::persons::Role;
use store::postgres::notation_creation_attempts as attempts;
use store::template_source::TemplateSourceError;
use workflows::{NotationSessionError, StateMachineRuntime};

/// POST body — the template code to read from the repo and the client the
/// notation is bound to. Everything else the questionnaire collects.
#[derive(Debug, Clone, Deserialize)]
pub struct NewProjectNotationBody {
    pub template_code: String,
    pub client_email: String,
    #[serde(default)]
    pub delivery: store::notations::SigningDelivery,
    /// The Draft's source as the caller's Project checkout holds it at
    /// `commit_sha`. When present it is the template, so a Project whose
    /// repository the server does not host still opens its own Draft rather
    /// than the shared catalog's template of the same code.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub commit_sha: Option<String>,
}

impl NewProjectNotationBody {
    fn checkout(&self) -> Option<workflows::CheckoutDraft> {
        Some(workflows::CheckoutDraft {
            contents: self.source.clone()?,
            commit_sha: self.commit_sha.clone()?,
        })
    }
}

/// Whether the request opened a Notation or found the unfinished one.
pub enum ProjectNotationStart {
    Created(Uuid),
    Existing(Uuid),
}

impl ProjectNotationStart {
    pub(crate) const fn notation_id(&self) -> Uuid {
        match self {
            Self::Created(id) | Self::Existing(id) => *id,
        }
    }
}

/// The matter-open notation command, shared by the lawyer browser form
/// ([`project_notation_new_post`]) and the REST door
/// (`POST /app/api/projects/{id}/notations`). It resolves the matter and the
/// client Person, enforces matter scope, then hands off to the shared
/// `read-repo → validate → persist` engine ([`workflows::prepare_notation_from_repo`]).
/// Both doors converge here so the matter-scope rule and the client-resolution
/// behavior can never drift between the browser and the API — the convergence
/// issue #355 applies to every write.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_lines)] // Keep the authorization checks beside the effect.
pub async fn create_project_notation(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn StateMachineRuntime,
    storage: &Arc<dyn cloud::StorageService>,
    acting_person_id: Option<Uuid>,
    acting_role: Role,
    project_id: Uuid,
    template_code: &str,
    client_email: &str,
    delivery: store::notations::SigningDelivery,
    checkout: Option<workflows::CheckoutDraft>,
) -> Result<ProjectNotationStart, CreateProjectNotationError> {
    let code = template_code.trim();
    let email = client_email.trim();
    if code.is_empty() || email.is_empty() {
        return Err(CreateProjectNotationError::EmptyInput);
    }

    let project =
        scoped_project(application_store, acting_person_id, acting_role, project_id).await?;
    let checkout =
        match store::template_source::forgejo_draft_tree(application_store, &project).await {
            Ok(Some(tree)) => match tree.draft(code) {
                Ok((contents, commit_sha)) => Some(workflows::CheckoutDraft {
                    contents,
                    commit_sha,
                }),
                Err(error) => return Err(CreateProjectNotationError::Session(error.into())),
            },
            Ok(None) => checkout,
            Err(error) => return Err(CreateProjectNotationError::Session(error.into())),
        };
    let database = attempts::database()
        .await
        .map_err(|error| CreateProjectNotationError::Db(error.to_string()))?;
    // Serialize duplicate detection with interactive create and the daily retainer check.
    let _lane = store::notation_machine_state::acquire_lane(&database, project_id)
        .await
        .map_err(|error| CreateProjectNotationError::Db(error.to_string()))?;
    let pleading = checkout
        .as_ref()
        .and_then(|draft| rules::frontmatter::extract(&draft.contents))
        .and_then(|fm| rules::frontmatter::field(fm, "kind"))
        .as_deref()
        == Some("pleading");
    let started_at = chrono::Utc::now();
    let prepared = async {
        if let Some(draft) = checkout {
            return workflows::prepare_notation_from_checkout(
                application_store,
                storage,
                draft,
                code,
                project_id,
            )
            .await
            .map_err(CreateProjectNotationError::Session);
        }
        let repo = repos::RepoStore::from_env().map_err(|error| {
            tracing::error!(%error, "create_project_notation: git repo storage not configured");
            CreateProjectNotationError::RepoUnconfigured
        })?;
        workflows::prepare_notation_from_repo(application_store, storage, &repo, code, project_id)
            .await
            .map_err(CreateProjectNotationError::Session)
    }
    .await;
    if let Ok(prepared) = &prepared {
        if let Some(id) =
            unfinished_run(application_store, project_id, prepared.template(), email).await?
        {
            return Ok(ProjectNotationStart::Existing(id));
        }
    }
    let person_id = find_or_create_client(application_store, email, project_id).await?;
    let outcome = match prepared {
        Ok(prepared) => prepared
            .start(
                application_store,
                runtime,
                storage,
                person_id,
                Some(project.entity_id),
                delivery,
            )
            .await
            .map_err(CreateProjectNotationError::Session),
        Err(error) => Err(error),
    };
    let recorded = match &outcome {
        Ok(opened) => {
            attempts::link_retry(
                &database,
                project_id,
                code,
                person_id,
                opened.notation_id,
                started_at,
            )
            .await
        }
        Err(CreateProjectNotationError::Session(NotationSessionError::TemplateNotFound(_))) => {
            Ok(())
        }
        Err(_) if pleading => Ok(()),
        Err(_) => attempts::record_failure(&database, project_id, code, person_id).await,
    };
    if let Err(error) = recorded {
        tracing::error!(%project_id, %error, "could not record notation creation outcome");
    }
    outcome.map(|opened| ProjectNotationStart::Created(opened.notation_id))
}

async fn scoped_project(
    application_store: &store::application_store::ApplicationStore,
    acting_person_id: Option<Uuid>,
    acting_role: Role,
    project_id: Uuid,
) -> Result<store::projects::Project, CreateProjectNotationError> {
    // The matter must already exist — this command opens a notation *within*
    // it, unlike the onboarding retainer walk that creates the project.
    let project = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| CreateProjectNotationError::Db(error.to_string()))?
        .ok_or(CreateProjectNotationError::ProjectNotFound)?;

    // Matter-scoped: creation is not merely lawyer-tier, it is bound to the
    // matter. The acting lawyer must participate in this project (admin
    // bypasses), the same rule the contract-review routes enforce. A miss maps
    // to "not found" so neither door discloses a project outside the caller's
    // scope.
    let in_scope = store::access::can_see_project_as_lawyer(
        application_store,
        acting_person_id,
        acting_role,
        project_id,
    )
    .await
    .unwrap_or(false);
    if !in_scope {
        return Err(CreateProjectNotationError::ProjectNotFound);
    }

    Ok(project)
}

pub(crate) async fn unfinished_run(
    application_store: &store::application_store::ApplicationStore,
    project_id: Uuid,
    template: &store::templates::Template,
    email: &str,
) -> Result<Option<Uuid>, CreateProjectNotationError> {
    // Once a live onboarding notation has an envelope, it holds the matter
    // until superseded (LAW-559); an unsent one yields to a revised Draft.
    if template.kind.as_deref() == Some("onboarding") {
        let db = |error: String| CreateProjectNotationError::Db(error);
        if let Some(live) = store::notations::live_onboarding(application_store, project_id)
            .await
            .map_err(|error| db(error.to_string()))?
        {
            if store::signatures::latest_for_notation(application_store, live.id)
                .await
                .map_err(|error| db(error.to_string()))?
                .is_some()
            {
                return Ok(Some(live.id));
            }
        }
    }
    let person = if store::projects::template_opens_a_matter(template.kind.as_deref()) {
        None
    } else {
        let Some(person) = store::persons::find_by_email_ci(application_store, email)
            .await
            .map_err(CreateProjectNotationError::Person)?
        else {
            return Ok(None);
        };
        Some(person.id)
    };
    store::notations::unfinished_run(application_store, project_id, template.id, person)
        .await
        .map_err(|error| CreateProjectNotationError::Db(error.to_string()))
}

/// Typed failure of [`create_project_notation`]. Each door renders it its own
/// way — the lawyer form to friendly text plus a redirect on success, the REST
/// door to a typed JSON `ApiError` — but the *decisions* live here, once.
#[derive(Debug)]
pub enum CreateProjectNotationError {
    /// `template_code` or `client_email` was blank.
    EmptyInput,
    /// No such matter, or the acting lawyer does not participate in it. Both
    /// collapse to "not found" so the door never discloses an out-of-scope
    /// project.
    ProjectNotFound,
    /// The client email already belongs to a different Person.
    ///
    /// Nothing constructs this now. [`find_or_create_client`] resolves an
    /// email to whichever person holds it — including one created a
    /// moment earlier by a concurrent request — so there is no longer a
    /// case where the address is "someone else's". The variant and its
    /// documented `409` stay because they are part of the published API
    /// contract (`openapi.rs`); retiring them is an API decision rather
    /// than a consequence of this port.
    ClientEmailTaken,
    /// The repo storage backend is not configured on this process.
    RepoUnconfigured,
    /// The shared notation engine refused — template missing, engagement
    /// ordering, invalid paper, or an internal failure.
    Session(NotationSessionError),
    /// A database read or write failed.
    Db(String),
    /// A read or write against the person directory failed.
    Person(store::persons::PersonError),
}

impl CreateProjectNotationError {
    /// Render for the lawyer browser form — friendly text and the same statuses
    /// the handler returned before the command was extracted.
    fn into_lawyer_response(self) -> Response {
        match self {
            Self::EmptyInput => (
                StatusCode::BAD_REQUEST,
                "template_code and client_email are required",
            )
                .into_response(),
            Self::ProjectNotFound => (StatusCode::NOT_FOUND, "project not found").into_response(),
            Self::Person(e) => {
                tracing::error!(error = %e, "project_notation_new: person directory failed");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
            }
            Self::ClientEmailTaken => (
                StatusCode::CONFLICT,
                "that client email already belongs to another person",
            )
                .into_response(),
            Self::RepoUnconfigured => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "git repo storage is not configured",
            )
                .into_response(),
            Self::Session(error) => session_error_to_lawyer_response(error),
            Self::Db(e) => {
                tracing::error!(error = %e, "project_notation_new: database error");
                (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
            }
        }
    }
}

fn session_error_to_lawyer_response(error: NotationSessionError) -> Response {
    match error {
        // The code was authored in neither this Project's repo nor the
        // bundled firm catalog. (A repo miss alone falls back to the
        // catalog inside `create_notation_from_repo`; this fires only when
        // the catalog has no such code either.)
        NotationSessionError::TemplateNotFound(code) => {
            (StatusCode::NOT_FOUND, missing_template_message(&code)).into_response()
        }
        // The matter has no notation yet and this template is not an
        // engagement (a retainer or an onboarding).
        NotationSessionError::EngagementMustBeFirst { code, kind } => (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "the first notation on this matter must be the engagement that opens it — \
                 a retainer or an onboarding — `{code}` is kind `{kind}`. Open the \
                 engagement first, then add this."
            ),
        )
            .into_response(),
        NotationSessionError::TemplateSource(TemplateSourceError::PublicationUnavailable) => (
            StatusCode::SERVICE_UNAVAILABLE,
            publication_unavailable_message(),
        )
            .into_response(),
        NotationSessionError::TemplateSource(TemplateSourceError::TemplateNotFound { code }) => (
            StatusCode::NOT_FOUND,
            missing_forgejo_draft_message(&code),
        )
            .into_response(),
        NotationSessionError::TemplateSource(TemplateSourceError::UnsupportedKind {
            code,
            kind,
        }) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            unsupported_kind_message(&code, &kind),
        )
            .into_response(),
        NotationSessionError::TemplateSource(TemplateSourceError::Invalid { code, violations }) => {
            tracing::warn!(%code, count = violations.len(), "project_notation_new: template refused");
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                invalid_template_message(&code, &violations),
            )
                .into_response()
        }
        // The template's declared workflow/questionnaire failed the
        // engine's parse — the cause lives in the template, not the
        // server (LAW-200: this answered `500 internal`).
        NotationSessionError::Spec(e) => {
            (StatusCode::UNPROCESSABLE_ENTITY, format!("template spec: {e}")).into_response()
        }
        // The project repo carries both blueprint directories — the
        // lawyer removes one so the template is unambiguous (LAW-200).
        NotationSessionError::TemplateSource(TemplateSourceError::AmbiguousBlueprintDirectories) => {
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                "the project repo contains both `templates/` and `drafts/` blueprint directories; remove one so the template is unambiguous",
            )
                .into_response()
        }
        NotationSessionError::TemplateSource(TemplateSourceError::InvalidLayout(details)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("invalid project blueprint layout: {details}"),
        )
            .into_response(),
        NotationSessionError::TemplateSource(TemplateSourceError::NotUtf8(path)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("template `{path}` body is not valid UTF-8"),
        )
            .into_response(),
        NotationSessionError::TemplateSource(TemplateSourceError::Composition(details)) => (
            StatusCode::UNPROCESSABLE_ENTITY,
            format!("clause composition: {details}"),
        )
            .into_response(),
        e => {
            if let Some(message) = e.lawyer_fault() {
                tracing::warn!(error = %e, "project_notation_new: lawyer-fixable create failure");
                return (StatusCode::UNPROCESSABLE_ENTITY, message).into_response();
            }
            tracing::error!(error = %e, "project_notation_new: create failed");
            (StatusCode::INTERNAL_SERVER_ERROR, "internal").into_response()
        }
    }
}

pub(crate) const SITE_NOTATION_CREATE: &str = "navigator site notation create";

/// Catalog and hosted-repo miss: name the register command.
pub(crate) fn missing_template_message(code: &str) -> String {
    format!(
        "no template `{code}` in this project's repo or the firm catalog; publish the Draft on the Project's authoritative Forgejo main and retry {SITE_NOTATION_CREATE}"
    )
}

pub(crate) fn missing_forgejo_draft_message(code: &str) -> String {
    format!(
        "no Draft `{code}` on the Project's authoritative Forgejo main; publish the Draft and retry {SITE_NOTATION_CREATE}"
    )
}

pub(crate) fn publication_unavailable_message() -> String {
    format!(
        "Draft sync from the Project's authoritative Forgejo repository is pending or unavailable. Check Project source access and retry {SITE_NOTATION_CREATE} once the merge's cd run is green."
    )
}

pub(crate) fn unsupported_kind_message(code: &str, kind: &str) -> String {
    format!(
        "Draft `{code}` is kind `{kind}`, which cannot open a Notation. Use a notation-family kind and retry {SITE_NOTATION_CREATE}"
    )
}

/// First line of a refused Draft: the rule code and message, plus how many
/// other violations the CLI's one-line report would otherwise hide.
pub(crate) fn invalid_template_message(code: &str, violations: &[rules::Violation]) -> String {
    let detail = violations.first().map_or_else(
        || "the template failed validation".to_string(),
        |violation| format!("{}: {}", violation.code, violation.message),
    );
    let more = violations.len().saturating_sub(1);
    let suffix = if more > 0 {
        format!(" (+{more} more)")
    } else {
        String::new()
    };
    format!(
        "template `{code}` is invalid: {detail}{suffix}; fix the Draft and retry {SITE_NOTATION_CREATE}"
    )
}

pub async fn project_notation_new_post(
    State(state): State<AdminState>,
    AxumPath(project_code): AxumPath<String>,
    session: Option<Extension<SessionData>>,
    Form(body): Form<NewProjectNotationBody>,
) -> Response {
    let Some(project_id) =
        store::projects::id_for_code(&state.application_store, &project_code).await
    else {
        return (StatusCode::NOT_FOUND, "matter not found").into_response();
    };

    // The route lives under `/app/lawyer`, so the tier is already enforced; the
    // command re-checks matter scope from the session. No session → no scope.
    let (acting_person_id, acting_role) = match session.as_deref() {
        Some(s) => (s.person_id, s.role),
        None => (None, Role::Client),
    };

    let started = match create_project_notation(
        &state.application_store,
        state.questionnaire_runtime.as_ref(),
        &state.storage,
        acting_person_id,
        acting_role,
        project_id,
        &body.template_code,
        &body.client_email,
        body.delivery,
        body.checkout(),
    )
    .await
    {
        Ok(started) => started,
        Err(e) => return e.into_lawyer_response(),
    };
    let id = started.notation_id();
    let mut response = Redirect::to(&format!("/app/lawyer/notations/{id}/step")).into_response();
    if matches!(started, ProjectNotationStart::Existing(_)) {
        response.headers_mut().insert(
            "x-navigator-notation-existing",
            axum::http::HeaderValue::from_static("true"),
        );
    } else if body
        .source
        .as_deref()
        .and_then(rules::frontmatter::extract)
        .and_then(|frontmatter| rules::frontmatter::field(frontmatter, "kind"))
        .is_some_and(|kind| store::projects::template_opens_a_matter(Some(&kind)))
    {
        if let Some(warning) = crate::signature_flow::client_signature_warning(
            &state.application_store,
            project_id,
            &body.client_email,
        )
        .await
        {
            response.headers_mut().insert(
                "x-navigator-client-signature-warning",
                axum::http::HeaderValue::from_static(warning),
            );
        }
    }
    response
}

/// Resolve the client Person by email, creating a `client`-role Person on
/// first sight, and ensure they participate in the project (so the matter's
/// client can see their own notation). Mirrors `link_retainer_rows`.
async fn find_or_create_client(
    application_store: &store::application_store::ApplicationStore,
    email: &str,
    project_id: Uuid,
) -> Result<Uuid, CreateProjectNotationError> {
    // `find_or_create` rather than look-then-create: two lawyers naming the
    // same new client at once would otherwise leave the slower one holding
    // a unique-index violation there is no honest way to report — it is
    // not "this email belongs to someone else", it is the very client
    // being added, a moment earlier.
    let person_id = match store::persons::find_or_create(
        application_store,
        &store::persons::NewPerson::with_role(email, email, store::persons::Role::Client),
    )
    .await
    {
        Ok(person) => person.id,
        Err(e) => {
            tracing::error!(error = %e, "project_notation_new: person lookup failed");
            return Err(CreateProjectNotationError::Person(e));
        }
    };

    // Attach client participation if not already present (idempotent).
    if store::projects::participation_for_person(application_store, person_id, project_id)
        .await
        .map_err(|error| CreateProjectNotationError::Db(error.to_string()))?
        .is_none()
    {
        store::projects::add_participation(application_store, project_id, person_id, "client")
            .await
            .map_err(|error| CreateProjectNotationError::Db(error.to_string()))?;
    }

    Ok(person_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use http_body_util::BodyExt;
    use workflows::WorkflowSpecError;

    async fn body_text(response: Response) -> String {
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("body")
            .to_bytes();
        String::from_utf8(bytes.to_vec()).expect("utf-8 body")
    }

    /// LAW-200: the persist layer's template miss is a lawyer-facing cause —
    /// the sibling-repo filename churn — not an internal failure.
    #[tokio::test]
    async fn a_repo_template_miss_reaches_the_lawyer_as_a_typed_404() {
        let response = CreateProjectNotationError::Session(NotationSessionError::TemplateNotFound(
            "onboarding".to_string(),
        ))
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let text = body_text(response).await;
        assert!(
            text.contains("no template `onboarding`")
                && text.contains("navigator site notation create"),
            "the cause must name the missed code and the register command: {text}"
        );
    }

    #[tokio::test]
    async fn a_forgejo_draft_miss_names_publication_and_the_register_command() {
        let response = CreateProjectNotationError::Session(NotationSessionError::TemplateSource(
            TemplateSourceError::TemplateNotFound {
                code: "declaration".into(),
            },
        ))
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let text = body_text(response).await;
        assert!(
            text.contains("no Draft `declaration`")
                && text.contains("authoritative")
                && text.contains("navigator site notation create"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn an_unsupported_kind_names_the_kind_and_the_register_command() {
        let response = CreateProjectNotationError::Session(NotationSessionError::TemplateSource(
            TemplateSourceError::UnsupportedKind {
                code: "blog".into(),
                kind: "post".into(),
            },
        ))
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let text = body_text(response).await;
        assert!(
            text.contains("`blog`")
                && text.contains("`post`")
                && text.contains("navigator site notation create"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn pending_forgejo_sync_names_the_reason_and_the_register_command() {
        let response = CreateProjectNotationError::Session(NotationSessionError::TemplateSource(
            TemplateSourceError::PublicationUnavailable,
        ))
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let text = body_text(response).await;
        assert!(
            text.contains("pending") && text.contains("navigator site notation create"),
            "{text}"
        );
    }

    /// LAW-200: a questionnaire that fails the engine's runtime parse names
    /// the offending shape instead of answering `500 internal`.
    #[tokio::test]
    async fn a_questionnaire_spec_failure_reaches_the_lawyer_as_a_typed_422() {
        let response = CreateProjectNotationError::Session(NotationSessionError::Spec(
            WorkflowSpecError::QuestionnaireCondition {
                state: "custom_single_choice__governing_law".to_string(),
                condition: "nevada".to_string(),
            },
        ))
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let text = body_text(response).await;
        assert!(
            text.contains("nevada"),
            "the cause must name the offending condition: {text}"
        );
    }

    /// LAW-273: a refused Draft names the rule on the first line, which is all
    /// `notation create` prints. A count alone does not say what to fix.
    #[tokio::test]
    async fn an_invalid_template_names_the_blocking_rule() {
        let response = CreateProjectNotationError::Session(NotationSessionError::TemplateSource(
            TemplateSourceError::Invalid {
                code: "offboarding__letter".to_string(),
                violations: vec![rules::Violation {
                    code: "N123",
                    path: std::path::PathBuf::from("offboarding__letter.md"),
                    line: 1,
                    range: 0..0,
                    message: "`kind: offboarding` must carry a Harvard outline".to_string(),
                }],
            },
        ))
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let text = body_text(response).await;
        assert!(
            text.contains("N123")
                && text.contains("Harvard outline")
                && text.contains("navigator site notation create"),
            "the cause must name the rule: {text}"
        );
        assert!(!text.contains("internal"), "{text}");
    }

    /// LAW-273: a template the engine cannot walk is a 422 that names the
    /// template, not `500 internal`.
    #[tokio::test]
    async fn a_template_without_a_questionnaire_names_itself() {
        let response = CreateProjectNotationError::Session(
            NotationSessionError::TemplateHasNoQuestionnaire("offboarding__letter".to_string()),
        )
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        let text = body_text(response).await;
        assert!(
            text.contains("offboarding__letter") && text.contains("questionnaire"),
            "the cause must name the template: {text}"
        );
    }

    /// A failed project read or question write is the store, not the Draft.
    #[tokio::test]
    async fn a_store_failure_stays_internal() {
        let response = CreateProjectNotationError::Session(NotationSessionError::TemplateSource(
            TemplateSourceError::Store("database: down".into()),
        ))
        .into_lawyer_response();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(body_text(response).await, "internal");
    }
}
