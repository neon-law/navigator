//! The Notation Run: one pass through a Notation's own embedded workflow,
//! resolved for `/app/lawyer/notations/{id}/run` and the review page header.
//!
//! The run reads the Notation's pinned workflow, its Notation Events (when
//! each state was entered and who acted), its render provenance, and its
//! envelope, and names the next action on the state it advances. Re-rendering
//! a stale render supersedes this attempt and opens the next one on the same
//! Draft; the superseded attempt stays in the run's history.

use std::collections::BTreeMap;

use axum::extract::{Path as AxumPath, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use uuid::Uuid;

use crate::admin::AdminState;
use crate::session::SessionData;
use webapp::notation_run::{MatterHeader, NotationRunData, Reviewer, RunAction, RunAttempt};
use webapp::notation_workflow::{RunProgress, RunStep, WorkflowStateView};

/// The matter a Notation belongs to: its Project, client, and Brand.
pub(crate) async fn matter_header(
    application_store: &store::application_store::ApplicationStore,
    notation: &store::notations::Notation,
) -> Option<MatterHeader> {
    let project = store::projects::find_by_id(application_store, notation.project_id)
        .await
        .ok()
        .flatten()?;
    let client_id = project.client_dri_person_id.unwrap_or(notation.person_id);
    let client = store::persons::find_by_id(application_store, client_id)
        .await
        .ok()
        .flatten()
        .map(|person| person.name);
    Some(MatterHeader {
        brand_key: views::brand::letterhead_brand_key(&project.brand).to_owned(),
        project_name: project.name,
        project_code: project.code,
        client,
    })
}

/// The workflow transitions into `state`, newest last: the durable Notation
/// Event journal's and the runtime's own log, each carrying its actor.
async fn actors_into(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn workflows::StateMachineRuntime,
    notation: &store::notations::Notation,
    state: &str,
) -> Vec<Uuid> {
    let journal = store::notation_events::for_notation(application_store, notation.id)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|event| {
            event.machine_kind == store::notation_events::MACHINE_WORKFLOW
                && event.to_state == state
        })
        .map(|event| event.acting_person_id);
    let log = runtime
        .events(workflows::MachineKind::Workflow, notation.id)
        .await
        .into_iter()
        .filter(|event| event.to.as_str() == state)
        .filter_map(|event| event.acting_person_id);
    journal.chain(log).collect()
}

/// The lawyer a Notation's review is routed to: the lawyer-tier Person whose
/// session last moved it into `lawyer_review`, the identity
/// `navigator site whoami` reports for that session. `None` while no lawyer
/// has moved it there.
pub(crate) async fn reviewer(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn workflows::StateMachineRuntime,
    notation: &store::notations::Notation,
) -> Option<Reviewer> {
    let actors = actors_into(application_store, runtime, notation, "lawyer_review").await;
    for actor in actors.into_iter().rev() {
        let Some(person) = store::persons::find_by_id(application_store, actor)
            .await
            .ok()
            .flatten()
        else {
            continue;
        };
        if person.role.is_lawyer_tier() {
            return Some(Reviewer {
                name: person.name,
                email: person.email,
            });
        }
    }
    None
}

/// The workflow states the run entered, and when, where the durable journal
/// recorded it.
async fn entered_states(
    application_store: &store::application_store::ApplicationStore,
    runtime: &dyn workflows::StateMachineRuntime,
    notation: &store::notations::Notation,
) -> BTreeMap<String, Option<String>> {
    let mut entered = BTreeMap::new();
    entered.insert("BEGIN".to_string(), Some(notation.inserted_at.to_rfc3339()));
    for event in runtime
        .events(workflows::MachineKind::Workflow, notation.id)
        .await
    {
        entered.entry(event.to.0).or_insert(None);
    }
    let events = store::notation_events::for_notation(application_store, notation.id)
        .await
        .unwrap_or_default();
    for event in events
        .into_iter()
        .filter(|event| event.machine_kind == store::notation_events::MACHINE_WORKFLOW)
    {
        entered.insert(event.to_state, Some(event.recorded_at));
    }
    entered.entry(notation.state.clone()).or_insert(None);
    entered
}

/// The rendered PDF's digest, when the worker persisted it.
async fn document_digest(state: &AdminState, notation_id: Uuid) -> Option<String> {
    let key = store::notations::document_pdf_storage_key(notation_id);
    let object = state.storage.get(&key).await.ok()?;
    let digest = model::documents::sha256_hex(&object.bytes);
    Some(format!(
        "PDF sha256 {}",
        digest.get(..12).unwrap_or(&digest)
    ))
}

/// What a state produced, by the state's workflow prefix.
fn artifact_for(
    state_name: &str,
    document: Option<&str>,
    envelope: &crate::signature_status::EnvelopeStatusReport,
) -> Option<String> {
    let prefix = workflows::StateName(state_name.to_string())
        .prefix()
        .to_string();
    match prefix.as_str() {
        "generate_pdf" => document.map(str::to_owned),
        "sent_for_signature" => envelope
            .signature_request_id
            .as_deref()
            .map(|id| format!("envelope {id}")),
        "END" if envelope.state.as_deref() == Some("completed") => {
            Some("signed PDF and Certificate of Completion filed".to_string())
        }
        _ => None,
    }
}

/// The next action on the state it advances.
fn next_actions(
    notation: &store::notations::Notation,
    stale: bool,
    document_ready: bool,
    envelope: &crate::signature_status::EnvelopeStatusReport,
) -> Vec<(String, RunAction)> {
    let base = format!("/app/lawyer/notations/{}", notation.id);
    let post = |label: &str, action: &str| RunAction::Post {
        label: label.to_string(),
        action: format!("{base}/{action}"),
    };
    let current = notation.state.clone();
    let no_envelope = envelope.signature_request_id.is_none();
    let prefix = workflows::StateName(current.clone()).prefix().to_string();
    let mut actions = Vec::new();
    if stale && no_envelope && current != "END" {
        actions.push((
            current.clone(),
            post("Re-render from the published Draft", "rerender"),
        ));
    } else if current == "lawyer_review" && no_envelope {
        actions.push((
            current.clone(),
            post("Approve and render PDF", "approve-send"),
        ));
    } else if prefix == "generate_pdf" && no_envelope && document_ready {
        actions.push((
            current.clone(),
            RunAction::Link {
                label: "Review the PDF, signers, and signing fields".to_string(),
                href: format!("{base}/review#signature-placements"),
            },
        ));
    }
    if let Some(href) = envelope
        .sender_view_href
        .clone()
        .filter(|_| envelope.state.as_deref() != Some("completed"))
    {
        actions.push((
            current,
            RunAction::Link {
                label: "Open the DocuSign sender view".to_string(),
                href,
            },
        ));
    }
    actions
}

/// Every attempt at this Notation's Draft on its Project, newest first.
async fn attempts(
    application_store: &store::application_store::ApplicationStore,
    notation: &store::notations::Notation,
    template_code: &str,
) -> Vec<RunAttempt> {
    let mut codes = BTreeMap::new();
    let mut attempts = Vec::new();
    let siblings = store::notations::list_by_project(application_store, notation.project_id)
        .await
        .unwrap_or_default();
    for sibling in &siblings {
        if let std::collections::btree_map::Entry::Vacant(entry) = codes.entry(sibling.template_id)
        {
            let code = store::templates::find_by_id(application_store, sibling.template_id)
                .await
                .ok()
                .flatten()
                .map(|template| template.code);
            entry.insert(code);
        }
    }
    let same_template = |sibling: &store::notations::Notation| {
        codes[&sibling.template_id].as_deref() == Some(template_code)
    };
    for sibling in siblings.into_iter().filter(same_template) {
        let envelope = store::signatures::latest_for_notation(application_store, sibling.id)
            .await
            .ok()
            .flatten()
            .map(|signature| signature.state);
        attempts.push((
            sibling.inserted_at,
            RunAttempt {
                end_state: sibling.end_state(envelope).map(str::to_owned),
                notation_id: sibling.id.to_string(),
                state: sibling.state,
                opened_at: sibling.inserted_at.to_rfc3339(),
                superseded_at: sibling.superseded_at.map(|at| at.to_rfc3339()),
            },
        ));
    }
    attempts.sort_by_key(|attempt| std::cmp::Reverse(attempt.0));
    attempts.into_iter().map(|(_, attempt)| attempt).collect()
}

/// Resolve the run page for a lawyer session, or the response that replaces it.
pub(crate) async fn resolve(
    state: &AdminState,
    notation_id: Uuid,
    session: &SessionData,
) -> Result<NotationRunData, Response> {
    let notation = crate::retainer_walk::review_notation(state, notation_id, session).await?;
    let db = &state.application_store;
    let template = store::templates::find_by_id(db, notation.template_id)
        .await
        .ok()
        .flatten()
        .ok_or_else(|| (StatusCode::NOT_FOUND, "template not found").into_response())?;
    let unreadable = |error| {
        tracing::warn!(%error, %notation_id, "run: workflow spec unreadable");
        let message = "this Notation's workflow cannot be read";
        (StatusCode::CONFLICT, message).into_response()
    };
    let spec = crate::retainer_walk::review_workflow_spec(db, &state.storage, &notation)
        .await
        .map_err(unreadable)?;
    let workflow = spec
        .states
        .iter()
        .map(|(name, transitions)| WorkflowStateView {
            name: name.0.clone(),
            transitions: transitions
                .0
                .iter()
                .map(|(condition, to)| (condition.clone(), to.0.clone()))
                .collect(),
        })
        .collect();
    let render = crate::retainer_walk::render_provenance(state, &notation).await;
    let render_stale = render.as_ref().is_some_and(|render| render.stale.is_some());
    let mut envelope =
        crate::signature_status::status_for_notation(db, &state.storage, &notation).await;
    if template.kind.as_deref() == Some(rules::kind::Kind::Declaration.as_str()) {
        crate::signature_status::refresh_declaration_status(
            &mut envelope,
            db,
            notation.project_id,
            state.signature_provider.as_ref(),
        )
        .await;
    }
    let document = document_digest(state, notation_id).await;
    let actions = next_actions(&notation, render_stale, document.is_some(), &envelope);
    let runtime = state.workflow_runtime.as_ref();
    let order: Vec<&str> = spec
        .states
        .keys()
        .map(workflows::StateName::as_str)
        .collect();
    let mut steps: Vec<RunStep> = entered_states(db, runtime, &notation)
        .await
        .into_iter()
        .map(|(name, at)| RunStep {
            artifact: artifact_for(&name, document.as_deref(), &envelope),
            has_action: actions.iter().any(|(state, _)| *state == name),
            state: name,
            entered_at: at,
        })
        .collect();
    steps.sort_by_key(|step| {
        (
            step.entered_at.is_none(),
            step.entered_at.clone(),
            order.iter().position(|state| *state == step.state),
        )
    });
    Ok(NotationRunData {
        notation_id: notation_id.to_string(),
        header: matter_header(db, &notation).await,
        reviewer: reviewer(db, runtime, &notation).await,
        attempts: attempts(db, &notation, &template.code).await,
        template_code: template.code,
        workflow,
        progress: RunProgress {
            current: notation.state.clone(),
            steps,
        },
        actions,
        render,
        signature_request_id: envelope.signature_request_id.clone(),
        envelope_status: envelope.state.clone(),
        signature_seal: webapp::signature_seal_evidence::for_notation(
            db,
            state.storage.as_ref(),
            &notation,
            true,
        )
        .await,
    })
}

/// `POST /app/lawyer/notations/{id}/rerender`: supersede a stale render with
/// no envelope out and open the next attempt on the same Draft for the same
/// client, then land on the new attempt's run.
pub async fn rerender_post(
    State(state): State<AdminState>,
    AxumPath(notation_id): AxumPath<Uuid>,
    session: Option<Extension<SessionData>>,
) -> Response {
    let Some(Extension(session)) = session else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    match rerender(&state, notation_id, &session).await {
        Ok(next) => Redirect::to(&format!("/app/lawyer/notations/{next}/run")).into_response(),
        Err(response) => response,
    }
}

async fn rerender(
    state: &AdminState,
    notation_id: Uuid,
    session: &SessionData,
) -> Result<Uuid, Response> {
    let notation = crate::retainer_walk::review_notation(state, notation_id, session).await?;
    let db = &state.application_store;
    let conflict = |message: &str| (StatusCode::CONFLICT, message.to_string()).into_response();
    let internal = |error: String| {
        tracing::error!(%error, %notation_id, "rerender failed");
        StatusCode::INTERNAL_SERVER_ERROR.into_response()
    };
    if store::signatures::latest_for_notation(db, notation_id)
        .await
        .map_err(|error| internal(error.to_string()))?
        .is_some_and(|signature| {
            !matches!(
                signature.state,
                store::signatures::SignatureState::Voided
                    | store::signatures::SignatureState::Declined
                    | store::signatures::SignatureState::Expired
            )
        })
    {
        return Err(conflict(
            "An envelope is recorded on this Notation; void it before re-rendering",
        ));
    }
    let template = store::templates::find_by_id(db, notation.template_id)
        .await
        .map_err(|error| internal(error.to_string()))?
        .expect("invariant: notation.template_id references its Template");
    let client = store::persons::find_by_id(db, notation.person_id)
        .await
        .map_err(|error| internal(error.to_string()))?
        .expect("invariant: notation.person_id references its Person");
    store::notations::supersede(db, notation_id)
        .await
        .map_err(|error| internal(error.to_string()))?;
    let delivery = if notation.delivery == store::notations::SigningDelivery::Emailed.as_str() {
        store::notations::SigningDelivery::Emailed
    } else {
        store::notations::SigningDelivery::Embedded
    };
    let opened = crate::project_notation::create_project_notation(
        db,
        state.questionnaire_runtime.as_ref(),
        &state.storage,
        session.person_id,
        session.role,
        notation.project_id,
        &template.code,
        &client.email,
        delivery,
        None,
    )
    .await;
    // A deployment that cannot read the Project's repository opens the next
    // attempt from the store's current Draft version, the version its
    // staleness was judged against.
    let opened = match opened {
        Err(crate::project_notation::CreateProjectNotationError::RepoUnconfigured) => {
            workflows::notation_session::start_notation_with_delivery(
                db,
                state.questionnaire_runtime.as_ref(),
                Some(&state.storage),
                &template.code,
                notation.person_id,
                notation.project_id,
                notation.entity_id,
                delivery,
            )
            .await
            .map(|started| {
                crate::project_notation::ProjectNotationStart::Created(started.notation_id)
            })
            .map_err(crate::project_notation::CreateProjectNotationError::Session)
        }
        other => other,
    };
    let next = match opened {
        Ok(started) if started.notation_id() != notation_id => started.notation_id(),
        other => {
            // Nothing new opened: the attempt stays current.
            store::notations::reinstate(db, notation_id)
                .await
                .map_err(|error| internal(error.to_string()))?;
            tracing::warn!(refusal = ?other.err(), %notation_id, "rerender: next attempt refused");
            return Err(conflict(
                "The next attempt could not be opened; this attempt is still current",
            ));
        }
    };
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signature_status::EnvelopeStatusReport;

    fn notation(state: &str) -> store::notations::Notation {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::nil(),
            "template_id": Uuid::nil(),
            "package_id": null,
            "person_id": Uuid::nil(),
            "entity_id": null,
            "project_id": Uuid::nil(),
            "state": state,
            "delivery": "embedded",
            "git_commit_sha": null,
            "template_source_commit_sha": null,
            "template_body_sha256": null,
            "inserted_at": "2030-01-01T00:00:00Z",
            "updated_at": "2030-01-01T00:00:00Z",
        }))
        .unwrap()
    }

    fn envelope(id: Option<&str>, state: Option<&str>) -> EnvelopeStatusReport {
        EnvelopeStatusReport {
            signature_request_id: id.map(str::to_owned),
            state: state.map(str::to_owned),
            sender_view_href: id.map(|id| format!("/sender/{id}")),
            ..EnvelopeStatusReport::default()
        }
    }

    fn labels(actions: &[(String, RunAction)]) -> Vec<(&str, &str)> {
        actions
            .iter()
            .map(|(state, action)| {
                let label = match action {
                    RunAction::Post { label, .. } | RunAction::Link { label, .. } => label,
                };
                (state.as_str(), label.as_str())
            })
            .collect()
    }

    #[test]
    fn each_state_names_the_one_action_that_advances_it() {
        let none = envelope(None, None);
        let stale = next_actions(&notation("lawyer_review"), true, false, &none);
        assert_eq!(
            labels(&stale),
            [("lawyer_review", "Re-render from the published Draft")]
        );
        assert_eq!(
            stale[0].1,
            RunAction::Post {
                label: "Re-render from the published Draft".into(),
                action: format!("/app/lawyer/notations/{}/rerender", Uuid::nil()),
            }
        );
        assert_eq!(
            labels(&next_actions(
                &notation("lawyer_review"),
                false,
                false,
                &none
            )),
            [("lawyer_review", "Approve and render PDF")]
        );
        assert_eq!(
            labels(&next_actions(
                &notation("generate_pdf__done"),
                false,
                true,
                &none
            )),
            [(
                "generate_pdf__done",
                "Review the PDF, signers, and signing fields"
            )]
        );
        assert!(next_actions(&notation("generate_pdf__done"), false, false, &none).is_empty());
        assert!(next_actions(&notation("END"), true, true, &none).is_empty());

        let sent = envelope(Some("env-1"), Some("sent"));
        assert_eq!(
            labels(&next_actions(
                &notation("sent_for_signature__pending"),
                true,
                true,
                &sent
            )),
            [(
                "sent_for_signature__pending",
                "Open the DocuSign sender view"
            )]
        );
        let completed = envelope(Some("env-1"), Some("completed"));
        assert!(next_actions(&notation("END"), false, true, &completed).is_empty());
    }

    #[test]
    fn each_step_names_what_it_produced() {
        let sent = envelope(Some("env-1"), Some("sent"));
        assert_eq!(
            artifact_for("generate_pdf__done", Some("PDF sha256 abc"), &sent).as_deref(),
            Some("PDF sha256 abc")
        );
        assert_eq!(
            artifact_for("sent_for_signature__pending", None, &sent).as_deref(),
            Some("envelope env-1")
        );
        assert_eq!(artifact_for("END", None, &sent), None);
        let completed = envelope(Some("env-1"), Some("completed"));
        assert_eq!(
            artifact_for("END", None, &completed).as_deref(),
            Some("signed PDF and Certificate of Completion filed")
        );
        assert_eq!(artifact_for("lawyer_review", None, &completed), None);
    }

    async fn append(
        db: &store::application_store::ApplicationStore,
        notation: Uuid,
        to: &str,
        actor: Uuid,
    ) {
        store::notation_events::append_event(
            db,
            store::notation_events::TransitionRecord {
                notation_id: notation,
                acting_person_id: Some(actor),
                machine_kind: store::notation_events::MACHINE_WORKFLOW,
                from_state: "BEGIN",
                to_state: to,
                condition: "submitted",
                payload_json: None,
                recorded_at: "2030-01-02T00:00:00Z",
            },
        )
        .await
        .unwrap();
    }

    async fn catalog_notation(
        db: &store::application_store::ApplicationStore,
        code: &str,
        project: Uuid,
        person: Uuid,
    ) -> Uuid {
        let template = store::templates::save_version(
            db,
            None,
            code,
            store::templates::Version {
                title: "Synthetic engagement".into(),
                respondent_type: "person".into(),
                asset_id: None,
                form_code: None,
                kind: Some("onboarding".into()),
                source_commit_sha: None,
            },
        )
        .await
        .unwrap()
        .into_model();
        store::notations::create(
            db,
            &store::notations::NewNotation::new(template.id, person, project, "lawyer_review"),
        )
        .await
        .unwrap()
        .id
    }

    /// The run names the lawyer who last moved the Notation into review, when
    /// each state was entered, and the attempts on this Draft alone.
    #[tokio::test]
    async fn the_run_names_its_reviewer_entries_and_attempts_from_the_journal() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Reviewed matter",
                "run-lawyer@example.test",
            )
            .await;
            let lawyer = session.person_id.unwrap();
            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Sample Client", "run-client@example.test"),
            )
            .await
            .unwrap();
            let state = crate::expense_forms::tests::admin_state(db.clone()).await;
            let id = catalog_notation(&db, "onboarding__letter", project.id, client.id).await;
            store::test_support::seed_project_notation(&db, project.id, client.id, None).await;

            let other = catalog_notation(&db, "sample_other", project.id, client.id).await;
            let untouched = resolve(&state, id, &session).await.unwrap();
            assert!(untouched.reviewer.is_none());

            append(&db, id, "lawyer_review", lawyer).await;
            // A client who later touches the same state never becomes its reviewer.
            append(&db, id, "lawyer_review", client.id).await;
            let run = resolve(&state, id, &session).await.unwrap();
            assert_eq!(run.reviewer.unwrap().email, "run-lawyer@example.test");
            assert_eq!(run.progress.current, "lawyer_review");
            assert!(run
                .progress
                .steps
                .iter()
                .any(|step| step.state == "lawyer_review" && step.entered_at.is_some()));
            assert_eq!(run.attempts.len(), 1);
            assert_eq!(run.attempts[0].notation_id, id.to_string());
            assert_ne!(run.attempts[0].notation_id, other.to_string());

            // A reviewer or a Draft the store cannot read is not guessed at.
            let notation = store::notations::find_by_id(&db, id)
                .await
                .unwrap()
                .unwrap();
            let runtime = state.workflow_runtime.as_ref();
            store::test_support::hide_table(&pg, "person").await;
            let nobody = reviewer(&db, runtime, &notation).await;
            store::test_support::restore_table(&pg, "person").await;
            assert!(nobody.is_none());
            store::test_support::hide_table(&pg, "template").await;
            let gone = resolve(&state, id, &session).await.err().unwrap();
            store::test_support::restore_table(&pg, "template").await;
            assert_eq!(gone.status(), StatusCode::NOT_FOUND);

            // A runtime that keeps its own journal names the states it entered.
            let spec = workflows::WorkflowSpec::from_yaml(
                "BEGIN:\n  _: lawyer_review\nlawyer_review:\n  approved: END\nEND: {}\n",
            )
            .unwrap();
            let workflow = workflows::MachineKind::Workflow;
            runtime.start(workflow, other, &spec).await.unwrap();
            runtime.signal(workflow, other, "_", None).await.unwrap();
            let notation = store::notations::find_by_id(&db, other)
                .await
                .unwrap()
                .unwrap();
            let entered = entered_states(&db, runtime, &notation).await;
            assert_eq!(entered.get("lawyer_review"), Some(&None));
        })
        .await;
    }

    /// Re-rendering refuses a signed-out caller, an envelope still out for
    /// signature, and a Draft whose next attempt cannot open; a refusal leaves
    /// the current attempt current.
    #[tokio::test]
    async fn a_refused_rerender_keeps_the_current_attempt() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Rerender matter",
                "rerender-lawyer@example.test",
            )
            .await;
            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Sample Client", "rerender-client@example.test"),
            )
            .await
            .unwrap();
            let state = crate::expense_forms::tests::admin_state(db.clone()).await;
            let id =
                store::test_support::seed_project_notation(&db, project.id, client.id, None).await;
            let attempt = |session: Option<SessionData>| {
                rerender_post(State(state.clone()), AxumPath(id), session.map(Extension))
            };
            assert_eq!(attempt(None).await.status(), StatusCode::UNAUTHORIZED);

            // The Draft names no workflow the run can read.
            let unread = resolve(&state, id, &session).await.err().unwrap();
            assert_eq!(unread.status(), StatusCode::CONFLICT);

            let provider = store::signatures::SignatureProvider::DocuSign;
            let envelope = Uuid::now_v7().to_string();
            store::signatures::record_request(&db, id, provider, &envelope)
                .await
                .unwrap();
            assert_eq!(
                attempt(Some(session.clone())).await.status(),
                StatusCode::CONFLICT
            );
            store::signatures::stamp_declined(&db, provider, &envelope)
                .await
                .unwrap();
            let refused = attempt(Some(session.clone())).await;
            assert_eq!(refused.status(), StatusCode::CONFLICT);
            let body = axum::body::to_bytes(refused.into_body(), 4096)
                .await
                .unwrap();
            assert!(String::from_utf8_lossy(&body).contains("this attempt is still current"));
            let current = store::notations::find_by_id(&db, id)
                .await
                .unwrap()
                .unwrap();
            assert!(current.superseded_at.is_none());

            // A write that fails is an error, and nothing is superseded.
            store::test_support::refuse_writes(&pg, "notation").await;
            assert_eq!(
                attempt(Some(session.clone())).await.status(),
                StatusCode::INTERNAL_SERVER_ERROR
            );
            store::test_support::accept_writes(&pg, "notation").await;
            store::test_support::hide_table(&pg, "signature").await;
            assert_eq!(
                attempt(Some(session.clone())).await.status(),
                StatusCode::INTERNAL_SERVER_ERROR
            );
            store::test_support::restore_table(&pg, "signature").await;
            let current = store::notations::find_by_id(&db, id)
                .await
                .unwrap()
                .unwrap();
            assert!(current.superseded_at.is_none());

            // No failed statement opens a next attempt, and a signature that
            // cannot be read is an error, never taken as absent.
            let unreported = store::faulty_postgres::unreported_failures(&pg, &mut |db, _| {
                let mut state = state.clone();
                state.application_store = db;
                let session = session.clone();
                Box::pin(async move {
                    let answer =
                        rerender_post(State(state), AxumPath(id), Some(Extension(session))).await;
                    assert!(!answer.status().is_redirection());
                    answer.status().is_server_error()
                })
            })
            .await;
            assert!(!unreported.iter().any(|sql| sql.contains("FROM signature")));
            let current = store::notations::find_by_id(&db, id)
                .await
                .unwrap()
                .unwrap();
            assert!(current.superseded_at.is_none());
            let attempts = store::notations::list_by_project(&db, project.id)
                .await
                .unwrap();
            assert_eq!(attempts.len(), 1);
        })
        .await;
    }

    /// Re-rendering opens the next attempt on the same Draft, keeps how the
    /// client signs, and supersedes the attempt it replaces.
    #[tokio::test]
    async fn a_rerender_opens_the_next_attempt_and_supersedes_this_one() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) = crate::expense_forms::tests::lawyer_on_matter(
                &db,
                "Reopened matter",
                "reopen-lawyer@example.test",
            )
            .await;
            let client = store::persons::create(
                &db,
                &store::persons::NewPerson::new("Sample Client", "reopen-client@example.test"),
            )
            .await
            .unwrap();
            store::projects::add_participation(&db, project.id, client.id, "client")
                .await
                .unwrap();
            let state = crate::expense_forms::tests::admin_state(db.clone()).await;
            let template = store::template_source::persist_with_clauses(
                &db,
                &state.storage,
                store::templates::Scope::Project(project.id),
                "sample_onboarding",
                include_str!("../../templates/notations/neon_law/onboarding__letter.md").into(),
                "a".repeat(40),
                &[],
            )
            .await
            .unwrap()
            .template;
            let id = store::notations::create(
                &db,
                &store::notations::NewNotation::new(
                    template.id,
                    client.id,
                    project.id,
                    "lawyer_review",
                ),
            )
            .await
            .unwrap()
            .id;
            sqlx::query("UPDATE notation SET delivery = 'emailed' WHERE id = $1")
                .bind(id)
                .execute(pg.pool())
                .await
                .unwrap();
            let answer = rerender_post(State(state), AxumPath(id), Some(Extension(session))).await;
            let status = answer.status();
            let location = answer.headers().get("location").cloned();
            let body = axum::body::to_bytes(answer.into_body(), 4096)
                .await
                .unwrap();
            assert_eq!(status, StatusCode::SEE_OTHER, "{body:?}");
            let attempts = store::notations::list_by_project(&db, project.id)
                .await
                .unwrap();
            let (old, new): (Vec<_>, Vec<_>) = attempts.iter().partition(|one| one.id == id);
            assert!(old[0].superseded_at.is_some());
            assert_eq!(new[0].delivery, "emailed");
            assert_eq!(new[0].superseded_at, None);
            let next = format!("/app/lawyer/notations/{}/run", new[0].id);
            assert_eq!(location.unwrap(), next.as_str());
        })
        .await;
    }
}
