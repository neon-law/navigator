//! `create_notation` MCP tool.
//!
//! Kick off a conversational notation from a template. The tool
//! creates the Notation row, starts the questionnaire runtime,
//! and returns the first question so the LLM can ask the user
//! and then call `answer_notation` with the answer. The
//! server is the sole owner of questionnaire state; the LLM is
//! the UI.
//!
//! A lawyer chooses the existing Project explicitly. When the MCP
//! boundary has populated a [`crate::Principal`], the tool verifies that
//! principal is lawyer and has scope for the chosen Project. The notation's
//! respondent is always the Project's client-side DRI; it is never inferred
//! from the authenticated lawyer.
//!
//! This door opens the notation through the policy-free
//! [`workflows::notation_session::start_notation`] primitive, so the
//! engagement-first rule the `web` and CLI create path applies
//! ([`workflows::notation_session::create_notation_from_repo`]) does NOT
//! constrain Navigator MCP: a lawyer directing the agent may bind any kind as a
//! matter's first notation. Gating this door would forbid Navigator MCP from ever
//! opening a filing or letter on a fresh matter, which is the agent's
//! ordinary use. The authorization that does apply is the project scope
//! check above — the actor must be lawyer and in scope.
//!
//! The principal is absent only in the pass-through dev path (KIND, where
//! no auth layer ran). A deployed environment cannot reach this code
//! without one: `GOOGLE_OAUTH_CLIENT_IDS` is a boot invariant
//! (`store::deployment::WEB_REQUIREMENTS`), so `portal::google_oauth` is
//! always enforced and `portal::mcp_principal` always injects — the scope
//! check below cannot be skipped by a missing env var.

use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;
use workflows::{notation_session, NextStep, NotationSessionError, StateMachineRuntime};

use crate::principal::Principal;

use super::ToolError;

/// Tool descriptor advertised by `tools/list`.
#[must_use]
pub fn descriptor() -> Value {
    json!({
        "name": "create_notation",
        "description":
            "Start a conversational notation from a template. Looks up the \
             existing Project, creates a Notation for that Project's client \
             DRI, starts \
             the questionnaire state machine, and returns the first question \
             to ask. Reply to the user with the returned `prompt` verbatim; \
             once they answer, call `answer_notation` with \
             `notation_id`, `question_code`, and `value` to advance. \
             Returns `next_question` (with `code`, `prompt`, `answer_type`) \
             while the questionnaire is in progress, or `status: \"complete\"` \
             if the template has no questions. The caller must choose an \
             existing Project; creating a Project is a separate lawyer action.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "template_code": {
                    "type": "string",
                    "description":
                        "Stable template code, e.g. `onboarding__letter`, \
                         `nv__llc_formation`. Provide this or `draft_code`, \
                         not both. Trimmed; must not be blank."
                },
                "draft_code": {
                    "type": "string",
                    "description":
                        "The same template code under the lawyer's name for \
                         a Template (a Draft). Provide this or \
                         `template_code`, not both. Trimmed; must not be blank."
                },
                "project_id": {
                    "type": "string",
                    "description":
                        "UUID of the existing Project (matter) on which to \
                         start the notation. Required."
                }
            },
            "required": ["project_id"],
            "oneOf": [
                { "required": ["template_code"] },
                { "required": ["draft_code"] }
            ],
            "additionalProperties": false
        }
    })
}

#[derive(Debug, Deserialize)]
struct Args {
    /// Canonical template code. `draft_code` is that same code under the
    /// lawyer's name for a Template. Serde rejects both keys, including
    /// when the values are equal, because they decode into this one field.
    #[serde(alias = "draft_code")]
    template_code: String,
    project_id: Uuid,
}

pub async fn call(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn StateMachineRuntime,
    storage: Option<&std::sync::Arc<dyn cloud::StorageService>>,
    principal: Option<&Principal>,
    arguments: &Value,
) -> Result<Value, ToolError> {
    let args: Args = super::decode_args(arguments)?;

    let template_code = args.template_code.trim();
    if template_code.is_empty() {
        return Err(ToolError::InvalidArguments(
            "`template_code` must not be blank".into(),
        ));
    }

    let project = store::projects::find_by_id(application_store, args.project_id)
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?
        .ok_or_else(|| ToolError::NotFound(format!("project_id={}", args.project_id)))?;
    if let Some(principal) = principal {
        let actor = principal.person(application_store).await?.ok_or_else(|| {
            ToolError::NotFound(format!("person with email `{}`", principal.email))
        })?;
        if !store::projects::can_access_as_lawyer(
            application_store,
            Some(actor.id),
            actor.role,
            project.id,
        )
        .await
        .map_err(|error| ToolError::Database(error.to_string()))?
        {
            return Err(ToolError::Forbidden(format!(
                "the authenticated lawyer cannot act on project_id={}",
                project.id
            )));
        }
    }

    // The respondent is always a client-side DRI — Navigator MCP cannot name one.
    // Resolved after the authorization check so an unauthorized caller never
    // triggers the lookup.
    //
    // A matter may have several client DRIs, and a notation is addressed to one
    // person, so this picks the **longest-standing** one rather than whichever
    // row the scan returned first: an arbitrary pick would send the same
    // questionnaire to a different client contact on different days. Letting the
    // caller name a respondent among them is a separate decision.
    let mut client_dris: Vec<_> =
        store::projects::participations_for_project(application_store, project.id)
            .await
            .map_err(|error| ToolError::Database(error.to_string()))?
            .into_iter()
            .filter(|row| row.is_client_dri)
            .collect();
    client_dris.sort_by(|a, b| {
        a.inserted_at
            .cmp(&b.inserted_at)
            .then_with(|| a.person_id.cmp(&b.person_id))
    });
    let client_dri_person_id = client_dris
        .first()
        .map(|row| row.person_id)
        .ok_or_else(|| {
            ToolError::InvalidArguments(format!("project_id={} has no client-side DRI", project.id))
        })?;

    let outcome = notation_session::start_notation(
        application_store,
        runtime,
        storage,
        template_code,
        client_dri_person_id,
        project.id,
        Some(project.entity_id),
    )
    .await
    .map_err(map_notation_err)?;

    let payload = match outcome.next {
        NextStep::NeedsAnswer { question } => json!({
            "notation_id": outcome.notation_id,
            "status": "needs_answer",
            "next_question": {
                "code": question.code,
                "prompt": question.prompt,
                "answer_type": question.answer_type,
            }
        }),
        NextStep::QuestionnaireComplete => json!({
            "notation_id": outcome.notation_id,
            "status": "complete",
        }),
    };

    let summary = match payload["status"].as_str() {
        Some("needs_answer") => format!(
            "Started notation {}. Ask the user: {}",
            outcome.notation_id, payload["next_question"]["prompt"]
        ),
        _ => format!(
            "Started notation {} (template has no questions; ready for workflow).",
            outcome.notation_id
        ),
    };

    Ok(json!({
        "content": [{ "type": "text", "text": summary }],
        "structuredContent": payload,
    }))
}

/// Classify a notation-session failure for the MCP caller: what the agent can
/// correct is invalid arguments or not found; everything else is internal.
pub(super) fn map_notation_err(err: NotationSessionError) -> ToolError {
    match err {
        NotationSessionError::TemplateNotFound(c) => ToolError::NotFound(format!("template `{c}`")),
        NotationSessionError::EngagementMustBeFirst { code, kind } => {
            ToolError::InvalidArguments(format!(
                "the first notation on a matter must be the engagement that opens it — a retainer \
                 or an onboarding — not `{code}` (kind: {kind})"
            ))
        }
        NotationSessionError::TemplateHasNoQuestionnaire(c) => {
            ToolError::InvalidArguments(format!("template `{c}` has no questionnaire to walk"))
        }
        NotationSessionError::NotationNotFound(id) => {
            ToolError::NotFound(format!("notation `{id}`"))
        }
        NotationSessionError::QuestionMismatch { expected, got } => ToolError::InvalidArguments(
            format!("questionnaire is currently asking `{expected}`, not `{got}`"),
        ),
        NotationSessionError::AlreadyComplete => {
            ToolError::InvalidArguments("questionnaire is already complete".into())
        }
        // Defensive: the parse gate refuses route dead ends at assembly
        // time, so a session can only land here on store drift.
        NotationSessionError::RouteDeadEnd { state } => ToolError::Internal(format!(
            "questionnaire route dead end at `{state}` — the walk stops before END"
        )),
        NotationSessionError::Db(e) => ToolError::Database(e),
        // The questionnaire's questions, answers, and the notation itself
        // live in SurrealDB (ENG-121), so a session can now fail in either
        // engine.
        NotationSessionError::Question(e) => ToolError::Internal(e.to_string()),
        NotationSessionError::Template(e) => ToolError::Internal(e.to_string()),
        NotationSessionError::FirmLibrary(e) => {
            ToolError::InvalidArguments(format!("reading template from the Firm Library: {e}"))
        }
        NotationSessionError::Answer(e) => ToolError::Internal(e.to_string()),
        NotationSessionError::Notation(e) => ToolError::Internal(e.to_string()),
        NotationSessionError::Reask(e) => ToolError::Internal(e.to_string()),
        NotationSessionError::Address(e) => ToolError::Internal(e.to_string()),
        NotationSessionError::QuestionNotSeeded(c) => {
            ToolError::Internal(format!("question `{c}` not seeded in store"))
        }
        NotationSessionError::QuestionNotClientFacing(c) => {
            ToolError::InvalidArguments(format!("question `{c}` is not a client-facing question"))
        }
        error @ (NotationSessionError::QuestionNotOnRoute
        | NotationSessionError::QuestionnaireRouteChanged
        | NotationSessionError::EntityRoleSigner { .. }
        | NotationSessionError::ClientDri(_)
        | NotationSessionError::QuestionnaireAuthorityMissing) => {
            ToolError::InvalidArguments(error.to_string())
        }
        error @ (NotationSessionError::QuestionnaireStorageRequired
        | NotationSessionError::TemplateBody(_)) => ToolError::Internal(error.to_string()),
        NotationSessionError::QuestionNotFlagged(c) => ToolError::InvalidArguments(format!(
            "question `{c}` was not flagged for re-collection by the lawyer review"
        )),
        // The agent proposed a value the question never declared. Invalid
        // arguments, so the model is told the declared options and can retry
        // with one of them rather than an arbitrary string reaching the
        // document this answer renders into. The rejected value is a client
        // answer and is not echoed back.
        NotationSessionError::UndeclaredChoice { state, declared } => {
            ToolError::InvalidArguments(format!(
                "question `{state}` accepts only these options: {}",
                declared.join(", ")
            ))
        }
        NotationSessionError::Runtime(e) => ToolError::Internal(format!("workflow runtime: {e}")),
        NotationSessionError::Spec(e) => ToolError::Internal(format!("spec parse: {e}")),
        NotationSessionError::SnapshotEncode(e) | NotationSessionError::SnapshotDecode(e) => {
            ToolError::Internal(format!("questionnaire snapshot: {e}"))
        }
        NotationSessionError::TemplateSource(e) => {
            ToolError::InvalidArguments(format!("reading template from the project repo: {e}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{call, descriptor};
    use crate::principal::Principal;
    use crate::tools::ToolError;
    use serde_json::{json, Value};
    use tower::ServiceExt;
    use uuid::Uuid;
    use workflows::InMemoryRuntime;

    /// Seed the template these tests open, declaring `kind`.
    ///
    /// The code stays `onboarding__letter` because its questionnaire is
    /// bundled at compile time (`workflows::specs::BUNDLED_SPEC_YAML`), so
    /// it is what resolves with no project repo and no stored body. `kind`
    /// is the axis under test: a matter's first notation may declare any
    /// kind, so a caller passing `filing` here is asserting exactly that.
    async fn seed_template(
        application_store: &store::application_store::ApplicationStore,
        kind: &str,
    ) {
        store::templates::save_version(
            application_store,
            None,
            "onboarding__letter",
            store::templates::Version {
                title: "Retainer".into(),
                respondent_type: "person".into(),
                asset_id: None,
                form_code: None,
                kind: Some(kind.into()),
                source_commit_sha: None,
            },
        )
        .await
        .unwrap();
        // The retainer's leading entity / principal-office questions.
        store::questions::create(
            application_store,
            &store::questions::NewQuestion::new("entity", "Which entity?", "entity"),
        )
        .await
        .unwrap();
        store::questions::create(
            application_store,
            &store::questions::NewQuestion::new("address", "What is the address?", "address"),
        )
        .await
        .unwrap();
        store::questions::create(
            application_store,
            &store::questions::NewQuestion::new("person", "Who is the person?", "person"),
        )
        .await
        .unwrap();
        store::questions::create(
            application_store,
            &store::questions::NewQuestion::new("project", "What is the project?", "project"),
        )
        .await
        .unwrap();
        store::questions::create(
            application_store,
            &store::questions::NewQuestion::new("custom_text", "Prompt for custom text", "string"),
        )
        .await
        .unwrap();
    }

    /// Seed an Admin identity before granting it membership in a Firm.
    async fn seed_admin(application_store: &store::application_store::ApplicationStore) -> Uuid {
        store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(
                "Firm Principal",
                "principal@example.com",
                store::persons::Role::Admin,
            ),
        )
        .await
        .unwrap()
        .id
    }

    /// Seed a `Role::Lawyer` person — the tier project scoping actually
    /// constrains. Lawyer reach a matter only through a firm-side participation
    /// row; the `lawyer_dri` participation names the accountable lawyer.
    async fn seed_lawyer(
        application_store: &store::application_store::ApplicationStore,
        email: &str,
    ) -> Uuid {
        store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(email, email, store::persons::Role::Lawyer),
        )
        .await
        .unwrap()
        .id
    }

    async fn seed_person(
        application_store: &store::application_store::ApplicationStore,
        email: &str,
    ) -> Uuid {
        store::persons::create(
            application_store,
            &store::persons::NewPerson::with_role(email, email, store::persons::Role::Client),
        )
        .await
        .unwrap()
        .id
    }

    async fn seed_project(
        application_store: &store::application_store::ApplicationStore,
        client_dri: Uuid,
        lawyer_dri: Option<Uuid>,
    ) -> Uuid {
        crate::test_fixtures::seed_brands(application_store).await;
        let project = store::projects::create(
            application_store,
            &store::projects::NewProject {
                code: format!("notation-matter-{}", Uuid::now_v7()),
                name: "Matter".into(),
                status: "open".into(),
                entity_id: store::test_support::seed_entity(application_store).await,
                ..Default::default()
            },
        )
        .await
        .unwrap();
        store::projects::designate_dri(
            application_store,
            project.id,
            client_dri,
            store::projects::DriSide::Client,
        )
        .await
        .unwrap();
        if let Some(lawyer_dri) = lawyer_dri {
            link_lawyer_dri(application_store, lawyer_dri, project.id).await;
        }
        project.id
    }

    async fn link_lawyer_dri(
        application_store: &store::application_store::ApplicationStore,
        person_id: Uuid,
        project_id: Uuid,
    ) {
        store::projects::designate_dri(
            application_store,
            project_id,
            person_id,
            store::projects::DriSide::Lawyer,
        )
        .await
        .unwrap();
    }

    async fn storage() -> std::sync::Arc<dyn cloud::StorageService> {
        std::sync::Arc::new(
            cloud::FsStorage::new(std::env::temp_dir().join("navigator-mcp-create-notation"))
                .await
                .unwrap(),
        )
    }

    #[test]
    fn descriptor_names_the_tool_under_tool_namespace() {
        let d = descriptor();
        assert_eq!(d["name"], "create_notation");
        assert_eq!(d["inputSchema"]["additionalProperties"], false);
        let required: Vec<&str> = d["inputSchema"]["required"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(required.contains(&"project_id"));
        assert!(!required.contains(&"template_code"));
        assert!(!required.contains(&"draft_code"));
        assert!(!required.contains(&"person_email"));
        assert!(d["inputSchema"]["properties"]["template_code"].is_object());
        assert!(d["inputSchema"]["properties"]["draft_code"].is_object());
        let branches = d["inputSchema"]["oneOf"]
            .as_array()
            .expect("exactly-one oneOf");
        assert_eq!(branches.len(), 2);
    }

    #[tokio::test]
    async fn creates_a_notation_on_an_explicit_project() {
        store::test_support::with_postgres(async {
            // The lawyer names the matter; Navigator MCP opens no Project of its own.
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let client = seed_person(&application_store, "libra@example.com").await;
            let project_id = seed_project(&application_store, client, None).await;
            let runtime = InMemoryRuntime::new();
            let storage = storage().await;

            let out = call(
                &application_store,
                &runtime,
                Some(&storage),
                None,
                &json!({
                    "template_code": "onboarding__letter",
                    "project_id": project_id,
                }),
            )
            .await
            .unwrap();

            assert_eq!(out["structuredContent"]["status"], "needs_answer");
            assert!(out["structuredContent"]["notation_id"].is_string());
            assert_eq!(out["structuredContent"]["next_question"]["code"], "entity");
        })
        .await;
    }

    #[tokio::test]
    async fn the_longest_standing_client_dri_receives_the_notation() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let first = seed_person(&application_store, "first-client@example.com").await;
            let project_id = seed_project(&application_store, first, None).await;
            let second = seed_person(&application_store, "second-client@example.com").await;
            store::projects::designate_dri(
                &application_store,
                project_id,
                second,
                store::projects::DriSide::Client,
            )
            .await
            .unwrap();
            let runtime = InMemoryRuntime::new();
            let storage = storage().await;
            let out = call(
                &application_store,
                &runtime,
                Some(&storage),
                None,
                &json!({"template_code": "onboarding__letter", "project_id": project_id}),
            )
            .await
            .unwrap();
            let notation: Uuid =
                serde_json::from_value(out["structuredContent"]["notation_id"].clone()).unwrap();
            let notation = store::notations::find_by_id(&application_store, notation)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(notation.person_id, first);
        })
        .await;
    }

    #[tokio::test]
    async fn a_filing_may_open_a_matter_through_mcp() {
        store::test_support::with_postgres(async {
            // Navigator MCP is lawyer-directed and opens the notation through the
            // policy-free primitive, so the engagement-first rule that governs
            // the `web`/CLI create path does not apply here: a filing on a
            // fresh matter is the agent's ordinary use, not an error.
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "filing").await;
            let client = seed_person(&application_store, "libra@example.com").await;
            let project_id = seed_project(&application_store, client, None).await;
            let runtime = InMemoryRuntime::new();
            let storage = storage().await;

            let out = call(
                &application_store,
                &runtime,
                Some(&storage),
                None,
                &json!({
                    "template_code": "onboarding__letter",
                    "project_id": project_id,
                }),
            )
            .await
            .unwrap();
            assert_eq!(out["structuredContent"]["status"], "needs_answer");
        })
        .await;
    }

    #[tokio::test]
    async fn authenticated_lawyer_acts_for_the_projects_client_dri() {
        store::test_support::with_postgres(async {
            // A `Role::Lawyer` actor is in scope through the disclosed lawyer-DRI
            // participation — not admin, so the scope check admits this call.
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let client = seed_person(&application_store, "libra@example.com").await;
            let lawyer = seed_lawyer(&application_store, "dri@example.com").await;
            let project_id = seed_project(&application_store, client, Some(lawyer)).await;
            link_lawyer_dri(&application_store, lawyer, project_id).await;
            let runtime = InMemoryRuntime::new();
            let principal = Principal::new("dri@example.com");
            let storage = storage().await;

            let out = call(
                &application_store,
                &runtime,
                Some(&storage),
                Some(&principal),
                &json!({
                    "template_code": "onboarding__letter",
                    "project_id": project_id,
                }),
            )
            .await
            .unwrap();
            assert_eq!(out["structuredContent"]["status"], "needs_answer");

            // The authenticated lawyer is the actor, not the respondent.
            let row = store::notations::find_by_id(
                &application_store,
                serde_json::from_value::<Uuid>(out["structuredContent"]["notation_id"].clone())
                    .unwrap(),
            )
            .await
            .unwrap()
            .unwrap();
            assert_eq!(row.person_id, client);
        })
        .await;
    }

    #[tokio::test]
    async fn authenticated_principal_with_unknown_email_is_not_found() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let client = seed_person(&application_store, "libra@example.com").await;
            let project_id = seed_project(&application_store, client, None).await;
            let runtime = InMemoryRuntime::new();
            let principal = Principal::new("ghost@example.com");
            let storage = storage().await;
            let err = call(
                &application_store,
                &runtime,
                Some(&storage),
                Some(&principal),
                &json!({ "template_code": "onboarding__letter", "project_id": project_id }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&err, ToolError::NotFound(m) if m.contains("person")),
                "{err:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn authenticated_lawyer_outside_project_scope_is_forbidden() {
        store::test_support::with_postgres(async {
            // The actor is `Role::Lawyer` and the matter is someone else's: not
            // has no firm-side participation row. Seeding an admin here would
            // prove nothing — admin bypasses scoping entirely.
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let client = seed_person(&application_store, "libra@example.com").await;
            let dri = seed_lawyer(&application_store, "dri@example.com").await;
            let _outsider = seed_lawyer(&application_store, "outsider@example.com").await;
            let project_id = seed_project(&application_store, client, Some(dri)).await;
            let runtime = InMemoryRuntime::new();
            let storage = storage().await;
            let err = call(
                &application_store,
                &runtime,
                Some(&storage),
                Some(&Principal::new("outsider@example.com")),
                &json!({
                    "template_code": "onboarding__letter",
                    "project_id": project_id,
                }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::Forbidden(_)));
        })
        .await;
    }

    #[tokio::test]
    async fn a_firm_admin_acts_on_a_matter_without_project_participation() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let client = seed_person(&application_store, "libra@example.com").await;
            let dri = seed_lawyer(&application_store, "dri@example.com").await;
            let admin = seed_admin(&application_store).await;
            crate::test_fixtures::seed_brands(&application_store).await;
            let firm_id = store::firms::firm_id_for_brand_key(&application_store, "neon")
                .await
                .unwrap()
                .unwrap();
            let project = store::test_support::seed_project_on_firm(
                &application_store,
                Some(firm_id),
                "Matter",
            )
            .await;
            let project_id = project.id;
            store::projects::designate_dri(
                &application_store,
                project_id,
                client,
                store::projects::DriSide::Client,
            )
            .await
            .unwrap();
            link_lawyer_dri(&application_store, dri, project_id).await;
            store::test_support::grant_project_firm_admin(&application_store, project_id, admin)
                .await;
            let runtime = InMemoryRuntime::new();
            let storage = storage().await;

            let out = call(
                &application_store,
                &runtime,
                Some(&storage),
                Some(&Principal::new("principal@example.com")),
                &json!({
                    "template_code": "onboarding__letter",
                    "project_id": project_id,
                }),
            )
            .await
            .unwrap();
            assert_eq!(out["structuredContent"]["status"], "needs_answer");
        })
        .await;
    }

    #[tokio::test]
    async fn project_must_exist() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let runtime = InMemoryRuntime::new();
            let err = call(
                &application_store,
                &runtime,
                None,
                None,
                &json!({
                    "template_code": "onboarding__letter",
                    "project_id": Uuid::nil(),
                }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::NotFound(_)));
        })
        .await;
    }

    #[tokio::test]
    async fn unknown_template_is_not_found() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let client = seed_person(&application_store, "libra@example.com").await;
            let project_id = seed_project(&application_store, client, None).await;
            let runtime = InMemoryRuntime::new();
            let storage = storage().await;
            let err = call(
                &application_store,
                &runtime,
                Some(&storage),
                None,
                &json!({
                    "template_code": "does_not_exist",
                    "project_id": project_id,
                }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&err, ToolError::NotFound(m) if m.contains("template")),
                "{err:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn project_without_client_dri_is_rejected() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let entity_id = store::test_support::seed_entity(&application_store).await;
            crate::test_fixtures::seed_brands(&application_store).await;
            let project_id = store::projects::create(
                &application_store,
                &store::projects::NewProject {
                    code: format!("unassigned-matter-{}", Uuid::now_v7()),
                    name: "Unassigned matter".into(),
                    status: "open".into(),
                    entity_id,
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .id;
            let runtime = InMemoryRuntime::new();
            let err = call(
                &application_store,
                &runtime,
                None,
                None,
                &json!({
                    "template_code": "onboarding__letter",
                    "project_id": project_id,
                }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&err, ToolError::InvalidArguments(m) if m.contains("client-side DRI")),
                "{err:?}"
            );
        })
        .await;
    }

    #[test]
    fn session_failures_the_agent_can_correct_are_caller_errors_and_the_rest_internal() {
        use workflows::NotationSessionError as E;
        let id = Uuid::nil();
        let not_found = [
            E::TemplateNotFound("synthetic".into()),
            E::NotationNotFound(id),
        ];
        let caller = [
            E::EngagementMustBeFirst {
                code: "synthetic".into(),
                kind: "memo".into(),
            },
            E::TemplateHasNoQuestionnaire("synthetic".into()),
            E::QuestionMismatch {
                expected: "first".into(),
                got: "second".into(),
            },
            E::AlreadyComplete,
            E::FirmLibrary(Box::new(
                store::firm_library::FirmLibraryError::FirmNotFound(id),
            )),
            E::QuestionNotClientFacing("synthetic".into()),
            E::QuestionNotOnRoute,
            E::QuestionnaireRouteChanged,
            E::ClientDri("synthetic"),
            E::QuestionnaireAuthorityMissing,
            E::EntityRoleSigner {
                role: "manager".into(),
                entity_state: "NV".into(),
                reason: "synthetic",
            },
            E::QuestionNotFlagged("synthetic".into()),
            E::UndeclaredChoice {
                state: "synthetic".into(),
                declared: vec!["yes".into(), "no".into()],
            },
            E::TemplateSource(store::template_source::TemplateSourceError::RepoEmpty(id)),
        ];
        let internal = [
            E::RouteDeadEnd {
                state: "synthetic".into(),
            },
            E::Question(store::questions::QuestionError::CodeTaken),
            E::Template(store::templates::TemplateError::CurrentVersionTaken),
            E::Answer(store::answers::AnswerError::WriteReturnedNothing),
            E::Notation(store::notations::NotationError::RetirementRefused),
            E::Reask(store::reask::ReaskError::Encode("synthetic".into())),
            E::Address(store::addresses::AddressError::NoSuchPerson(id)),
            E::QuestionNotSeeded("synthetic".into()),
            E::QuestionnaireStorageRequired,
            E::TemplateBody(store::templates::TemplateBodyError::NotUtf8),
            E::Runtime(workflows::WorkflowRuntimeError::AlreadyTerminal(
                "END".into(),
            )),
            E::Spec(workflows::WorkflowSpecError::MissingBegin),
            E::SnapshotEncode("synthetic".into()),
            E::SnapshotDecode("synthetic".into()),
        ];
        for error in not_found {
            assert!(matches!(
                super::map_notation_err(error),
                ToolError::NotFound(_)
            ));
        }
        for error in caller {
            let mapped = super::map_notation_err(error);
            assert!(
                matches!(mapped, ToolError::InvalidArguments(_)),
                "{mapped:?}"
            );
        }
        for error in internal {
            let mapped = super::map_notation_err(error);
            assert!(matches!(mapped, ToolError::Internal(_)), "{mapped:?}");
        }
        assert!(matches!(
            super::map_notation_err(E::Db("synthetic".into())),
            ToolError::Database(_)
        ));
    }

    #[tokio::test]
    async fn missing_project_id_is_invalid_arguments() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let runtime = InMemoryRuntime::new();
            let err = call(
                &application_store,
                &runtime,
                None,
                None,
                &json!({ "template_code": "onboarding__letter" }),
            )
            .await
            .unwrap_err();
            assert!(
                matches!(&err, ToolError::InvalidArguments(m) if m.contains("project_id")),
                "{err:?}"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn blank_template_code_is_invalid_arguments() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            let runtime = InMemoryRuntime::new();
            let err = call(
                &application_store,
                &runtime,
                None,
                None,
                &json!({ "template_code": "  ", "project_id": Uuid::nil() }),
            )
            .await
            .unwrap_err();
            assert!(matches!(err, ToolError::InvalidArguments(_)));
        })
        .await;
    }

    #[test]
    fn the_schema_checker_reads_each_json_type_and_object_constraint() {
        for (ty, accepted, refused) in [
            ("boolean", json!(true), json!("true")),
            ("number", json!(1.5), json!("1.5")),
            ("integer", json!(3), json!(3.5)),
            ("array", json!([]), json!({})),
            ("null", json!(null), json!(0)),
            ("tuple", json!(null), json!(null)),
        ] {
            let schema = json!({ "type": ty });
            assert_eq!(schema_accepts(&schema, &accepted), ty != "tuple", "{ty}");
            assert!(!schema_accepts(&schema, &refused), "{ty}");
        }
        let object =
            json!({ "required": ["a"], "additionalProperties": false, "properties": { "a": {} } });
        assert!(!schema_accepts(&object, &json!("not an object")));
        assert!(!schema_accepts(&json!({ "required": [1] }), &json!({})));
        assert!(!schema_accepts(&object, &json!({})));
        assert!(!schema_accepts(&object, &json!({ "a": 1, "b": 2 })));
        assert!(schema_accepts(&object, &json!({ "a": 1 })));
        let either = json!({ "oneOf": [{ "type": "string" }, { "type": "string" }] });
        assert!(!schema_accepts(&either, &json!("both")));
    }

    /// `inputSchema` and `decode_args` accept the same objects. A string that
    /// is empty or only whitespace decodes, then the existing trim check
    /// rejects it. Anything else the schema rejects fails before a write.
    fn schema_accepts(schema: &Value, instance: &Value) -> bool {
        if let Some(branches) = schema.get("oneOf").and_then(Value::as_array) {
            let matches = branches
                .iter()
                .filter(|branch| schema_accepts(branch, instance))
                .count();
            if matches != 1 {
                return false;
            }
        }
        if let Some(ty) = schema.get("type").and_then(Value::as_str) {
            let type_ok = match ty {
                "object" => instance.is_object(),
                "string" => instance.is_string(),
                "boolean" => instance.is_boolean(),
                "number" => instance.is_number(),
                "integer" => instance.as_i64().is_some() || instance.as_u64().is_some(),
                "array" => instance.is_array(),
                "null" => instance.is_null(),
                _ => false,
            };
            if !type_ok {
                return false;
            }
        }
        let constrains_object = schema.get("properties").is_some()
            || schema.get("required").is_some()
            || schema.get("additionalProperties").is_some();
        if constrains_object {
            let Some(object) = instance.as_object() else {
                return false;
            };
            let required = schema.get("required").and_then(Value::as_array);
            if required.is_some_and(|keys| {
                keys.iter()
                    .any(|key| !key.as_str().is_some_and(|key| object.contains_key(key)))
            }) {
                return false;
            }
            let properties = schema.get("properties").and_then(Value::as_object);
            if schema.get("additionalProperties") == Some(&Value::Bool(false))
                && properties.is_some_and(|known| object.keys().any(|key| !known.contains_key(key)))
            {
                return false;
            }
            if let Some(properties) = properties {
                for (key, property) in properties {
                    if let Some(value) = object.get(key) {
                        if !schema_accepts(property, value) {
                            return false;
                        }
                    }
                }
            }
        }
        true
    }

    /// `Create` and `Blank` are strings the published schema accepts.
    /// `Blank` then fails the existing trim check. `Reject` is refused by
    /// the schema and by decoding, before that check.
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CodeExpect {
        Create,
        Blank,
        Reject,
    }

    fn code_cases() -> Vec<(&'static str, Value, CodeExpect)> {
        vec![
            (
                "canonical",
                json!({"template_code": "onboarding__letter"}),
                CodeExpect::Create,
            ),
            (
                "alias",
                json!({"draft_code": "onboarding__letter"}),
                CodeExpect::Create,
            ),
            (
                "padded alias",
                json!({"draft_code": "  onboarding__letter  "}),
                CodeExpect::Create,
            ),
            (
                "both equal",
                json!({"template_code": "onboarding__letter", "draft_code": "onboarding__letter"}),
                CodeExpect::Reject,
            ),
            (
                "both different",
                json!({"template_code": "onboarding__letter", "draft_code": "other__letter"}),
                CodeExpect::Reject,
            ),
            ("neither", json!({}), CodeExpect::Reject),
            (
                "canonical null",
                json!({"template_code": null}),
                CodeExpect::Reject,
            ),
            (
                "alias null",
                json!({"draft_code": null}),
                CodeExpect::Reject,
            ),
            (
                "canonical number",
                json!({"template_code": 1}),
                CodeExpect::Reject,
            ),
            (
                "alias bool",
                json!({"draft_code": true}),
                CodeExpect::Reject,
            ),
            (
                "canonical empty",
                json!({"template_code": ""}),
                CodeExpect::Blank,
            ),
            ("alias empty", json!({"draft_code": ""}), CodeExpect::Blank),
            (
                "canonical whitespace",
                json!({"template_code": "  "}),
                CodeExpect::Blank,
            ),
            (
                "alias whitespace",
                json!({"draft_code": " \n\t "}),
                CodeExpect::Blank,
            ),
        ]
    }

    struct CreatedNotation {
        id: Uuid,
        template_id: Uuid,
    }

    struct CodeCase<'a> {
        application_store: &'a store::application_store::ApplicationStore,
        runtime: &'a InMemoryRuntime,
        storage: &'a std::sync::Arc<dyn cloud::StorageService>,
        state: &'a crate::server::McpState,
        principal: &'a Principal,
        schema: &'a Value,
        project_id: Uuid,
    }

    async fn record_code_case(
        case: &CodeCase<'_>,
        label: &str,
        arguments: &Value,
        expect: CodeExpect,
    ) -> Vec<CreatedNotation> {
        let schema_ok = schema_accepts(case.schema, arguments);
        let outcome = crate::tools::call_tool(
            case.state,
            Some(case.principal),
            "create_notation",
            arguments,
        )
        .await;
        let direct = call(
            case.application_store,
            case.runtime,
            Some(case.storage),
            Some(case.principal),
            arguments,
        )
        .await;
        match expect {
            CodeExpect::Create => {
                assert!(schema_ok, "{label} schema rejected {arguments}");
                created_from_success(
                    case.application_store,
                    case.project_id,
                    label,
                    outcome,
                    direct,
                )
                .await
            }
            CodeExpect::Blank => {
                assert!(
                    schema_ok,
                    "{label} is a string the schema accepts; validation rejects it"
                );
                for err in [outcome.expect_err(label), direct.expect_err(label)] {
                    assert!(
                        matches!(&err, ToolError::InvalidArguments(m) if m.contains("blank")),
                        "{label}: {err:?}"
                    );
                }
                Vec::new()
            }
            CodeExpect::Reject => {
                assert!(!schema_ok, "{label} schema accepted {arguments}");
                let err = outcome.expect_err(label);
                assert!(
                    matches!(err, ToolError::InvalidArguments(_)),
                    "{label}: {err:?}"
                );
                assert!(
                    matches!(direct.expect_err(label), ToolError::InvalidArguments(_)),
                    "{label}"
                );
                if label.starts_with("both") {
                    let message = err.to_string();
                    assert!(
                        message.contains("duplicate"),
                        "{label} must reject both keys: {message}"
                    );
                }
                Vec::new()
            }
        }
    }

    async fn created_from_success(
        application_store: &store::application_store::ApplicationStore,
        project_id: Uuid,
        label: &str,
        outcome: Result<Value, ToolError>,
        direct: Result<Value, ToolError>,
    ) -> Vec<CreatedNotation> {
        let out = outcome.expect(label);
        let direct = direct.expect(label);
        assert!(
            out["structuredContent"].get("draft_code").is_none(),
            "{label}"
        );
        assert!(
            out["structuredContent"].get("template_code").is_none(),
            "{label}"
        );
        assert_eq!(out["structuredContent"]["status"], "needs_answer");
        assert_eq!(direct["structuredContent"]["status"], "needs_answer");
        let mut created = Vec::new();
        for payload in [&out, &direct] {
            let id = payload["structuredContent"]["notation_id"]
                .as_str()
                .unwrap()
                .parse::<Uuid>()
                .unwrap();
            let row = store::notations::find_by_id(application_store, id)
                .await
                .unwrap()
                .unwrap();
            let stored = serde_json::to_value(&row).unwrap();
            assert!(stored.get("draft_code").is_none(), "{label}");
            assert_eq!(row.project_id, project_id);
            created.push(CreatedNotation {
                id,
                template_id: row.template_id,
            });
        }
        created
    }

    async fn refuse_unauthorized_spellings(
        application_store: &store::application_store::ApplicationStore,
        state: &crate::server::McpState,
        project_id: Uuid,
    ) {
        let _ = seed_lawyer(application_store, "outsider@example.com").await;
        let before = store::notations::list_by_project(application_store, project_id)
            .await
            .unwrap()
            .len();
        let outsider = Principal::new("outsider@example.com");
        for arguments in [
            json!({"draft_code": "onboarding__letter", "project_id": project_id}),
            json!({"template_code": "onboarding__letter", "project_id": project_id}),
        ] {
            let err =
                crate::tools::call_tool(state, Some(&outsider), "create_notation", &arguments)
                    .await
                    .unwrap_err();
            assert!(matches!(err, ToolError::Forbidden(_)), "{err:?}");
        }
        let client = Principal::new("libra@example.com");
        let err = crate::tools::call_tool(
            state,
            Some(&client),
            "create_notation",
            &json!({"draft_code": "onboarding__letter", "project_id": project_id}),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, ToolError::Forbidden(_)), "{err:?}");
        assert_eq!(
            store::notations::list_by_project(application_store, project_id)
                .await
                .unwrap()
                .len(),
            before
        );
    }

    async fn refuse_unsupervised_mcp(
        application_store: &store::application_store::ApplicationStore,
        project_id: Uuid,
    ) {
        let before = store::notations::list_by_project(application_store, project_id)
            .await
            .unwrap()
            .len();
        let router = crate::server::build_router(crate::server::McpState::new(
            application_store.clone(),
            std::sync::Arc::new(InMemoryRuntime::new()),
        ));
        let response = router
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        serde_json::to_vec(&json!({
                            "jsonrpc": "2.0",
                            "id": 9,
                            "method": "tools/call",
                            "params": {
                                "name": "create_notation",
                                "arguments": {
                                    "draft_code": "onboarding__letter",
                                    "project_id": project_id
                                }
                            }
                        }))
                        .unwrap(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(body["result"]["isError"], true);
        let text = body["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("approval"), "{text}");
        assert_eq!(
            store::notations::list_by_project(application_store, project_id)
                .await
                .unwrap()
                .len(),
            before
        );
    }

    #[tokio::test]
    async fn code_spellings_match_the_schema_and_write_only_when_exactly_one_is_valid() {
        store::test_support::with_postgres(async {
            let application_store = crate::test_fixtures::handle();
            seed_template(&application_store, "onboarding").await;
            let client = seed_person(&application_store, "libra@example.com").await;
            let lawyer = seed_lawyer(&application_store, "dri@example.com").await;
            let project_id = seed_project(&application_store, client, Some(lawyer)).await;
            link_lawyer_dri(&application_store, lawyer, project_id).await;
            let runtime = InMemoryRuntime::new();
            let storage = storage().await;
            let principal = Principal::new("dri@example.com");
            let schema = descriptor()["inputSchema"].clone();
            let catalog = crate::tools::list_tools()
                .into_iter()
                .find(|tool| tool["name"] == "create_notation")
                .expect("full catalog publishes create_notation");
            assert_eq!(catalog["inputSchema"], schema);
            let mut state = crate::server::McpState::new(
                application_store.clone(),
                std::sync::Arc::new(InMemoryRuntime::new()),
            );
            state.storage = Some(storage.clone());

            let mut created = Vec::new();
            for (label, mut arguments, expect) in code_cases() {
                arguments
                    .as_object_mut()
                    .unwrap()
                    .insert("project_id".into(), json!(project_id));
                created.extend(
                    record_code_case(
                        &CodeCase {
                            application_store: &application_store,
                            runtime: &runtime,
                            storage: &storage,
                            state: &state,
                            principal: &principal,
                            schema: &schema,
                            project_id,
                        },
                        label,
                        &arguments,
                        expect,
                    )
                    .await,
                );
            }
            let template_id = created[0].template_id;
            assert!(created.iter().all(|row| row.template_id == template_id));
            let ids: std::collections::BTreeSet<_> = created.iter().map(|row| row.id).collect();
            assert_eq!(ids.len(), created.len());

            refuse_unauthorized_spellings(&application_store, &state, project_id).await;
            refuse_unsupervised_mcp(&application_store, project_id).await;
        })
        .await;
    }

    /// A failed read is a database error, never "no such project" or "no
    /// client-side DRI", and it starts no Notation.
    #[tokio::test]
    async fn an_unreadable_project_or_roster_starts_nothing() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            seed_template(&db, "onboarding").await;
            let client = seed_person(&db, "roster@example.com").await;
            let project_id = seed_project(&db, client, None).await;
            let pg = db.postgres().await.unwrap();
            let runtime = InMemoryRuntime::new();
            for table in ["project", "person_project_role"] {
                store::test_support::hide_table(&pg, table).await;
                let refused = call(
                    &db,
                    &runtime,
                    None,
                    None,
                    &json!({"template_code": "onboarding__letter", "project_id": project_id}),
                )
                .await;
                assert!(matches!(refused, Err(ToolError::Database(_))));
                store::test_support::restore_table(&pg, table).await;
            }
            let started: i64 = sqlx::query_scalar("SELECT count(*) FROM notation")
                .fetch_one(pg.pool())
                .await
                .unwrap();
            assert_eq!(started, 0);
        })
        .await;
    }

    /// Whichever statement fails, the lawyer is told the Notation did not open.
    #[tokio::test]
    async fn every_failed_statement_is_reported_to_the_lawyer() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            seed_template(&db, "onboarding").await;
            let client = seed_person(&db, "libra@example.com").await;
            let lawyer = seed_lawyer(&db, "dri@example.com").await;
            let project_id = seed_project(&db, client, Some(lawyer)).await;
            let storage = storage().await;
            let pg = db.postgres().await.unwrap();
            let silent = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let storage = storage.clone();
                Box::pin(async move {
                    call(
                        &db,
                        &InMemoryRuntime::new(),
                        Some(&storage),
                        Some(&Principal::new("dri@example.com")),
                        &json!({"template_code": "onboarding__letter", "project_id": project_id}),
                    )
                    .await
                    .is_err()
                })
            })
            .await;
            assert_eq!(silent, Vec::<String>::new());
        })
        .await;
    }

    /// Two client DRIs who joined at the same instant are told apart by their
    /// ID, and a Template with no questions is complete as soon as it opens.
    #[tokio::test]
    async fn dris_who_joined_together_are_ordered_by_id() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            seed_template(&db, "onboarding").await;
            let first = seed_person(&db, "first@example.com").await;
            let second = seed_person(&db, "second@example.com").await;
            let project_id = seed_project(&db, second, None).await;
            store::projects::designate_dri(
                &db,
                project_id,
                first,
                store::projects::DriSide::Client,
            )
            .await
            .unwrap();
            let pg = db.postgres().await.unwrap();
            sqlx::query("UPDATE person_project_role SET inserted_at='2026-01-15T00:00:00Z'")
                .execute(pg.pool())
                .await
                .unwrap();
            let storage = storage().await;
            let out = call(
                &db,
                &InMemoryRuntime::new(),
                Some(&storage),
                None,
                &json!({"template_code": "onboarding__letter", "project_id": project_id}),
            )
            .await
            .unwrap();
            let id = out["structuredContent"]["notation_id"].as_str().unwrap();
            let opened = store::notations::find_by_id(&db, id.parse().unwrap())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(opened.person_id, first.min(second));
        })
        .await;
    }

    #[tokio::test]
    async fn a_template_that_asks_nothing_starts_ready_for_its_workflow() {
        store::test_support::with_postgres(async {
            let db = crate::test_fixtures::handle();
            let client = seed_person(&db, "client@example.com").await;
            let project = seed_project(&db, client, None).await;
            let storage: std::sync::Arc<dyn cloud::StorageService> =
                std::sync::Arc::new(store::test_support::MemoryStorage::default());
            let body = b"---\ntitle: Sample\nrespondent_type: person\nquestionnaire:\n  \
                BEGIN:\n    _: END\n  END: {}\nworkflow:\n  BEGIN:\n    next: END\n  \
                END: {}\n---\n\nSample body.\n";
            let asset = store::assets::ingest_content(&db, &storage, body, "text/markdown")
                .await
                .unwrap();
            store::templates::save_version(
                &db,
                None,
                "sample__no_questions",
                store::templates::Version {
                    title: "Sample".into(),
                    respondent_type: "person".into(),
                    asset_id: Some(asset),
                    form_code: None,
                    kind: Some("letter".into()),
                    source_commit_sha: None,
                },
            )
            .await
            .unwrap();
            let started = call(
                &db,
                &InMemoryRuntime::new(),
                Some(&storage),
                None,
                &json!({"template_code": "sample__no_questions", "project_id": project}),
            )
            .await
            .unwrap();
            assert_eq!(started["structuredContent"]["status"], "complete");
            let text = started["content"][0]["text"].as_str().unwrap();
            assert!(text.contains("ready for workflow"), "{text}");
        })
        .await;
    }
}
