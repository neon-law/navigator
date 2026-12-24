//! Runtime interface for Notation state machines.
//!
//! A Notation runs *two* state machines back-to-back: a
//! questionnaire walker that asks one question per signal, then
//! the post-intake workflow that drives lawyer review, signing,
//! mailroom, and so on. Both share the same wire shape (a
//! [`crate::WorkflowSpec`] graph of named states and condition-keyed
//! transitions); the [`MachineKind`] arg partitions the two timelines
//! at the trait level so the application can't accidentally cross
//! the streams. The runtime key is therefore
//! `(MachineKind, notation_id)`.
//!
//! The application submits transitions through this trait. The in-memory implementation records
//! events and applies signals synchronously for tests.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

use crate::spec::{MachineKind, StateName, WorkflowSpec};
use crate::step::step_kind_for;

/// One immutable record of "this notation moved from <previous>
/// to <current> via <condition>". The durable runtime persists
/// these so a crash + replay reaches the same terminal state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowEvent {
    pub notation_id: Uuid,
    pub from: StateName,
    pub to: StateName,
    pub condition: String,
    /// The Person a [`SignalContext`] attributed this transition to,
    /// when the caller supplied one. `None` for a context-less
    /// `signal`. The durable journal (`notation_events`)
    /// resolves the concrete `acting_person_id` at append time; this
    /// field lets the in-memory runtime carry the same attribution so
    /// the dev/test path can assert it survived the call.
    #[serde(default)]
    pub acting_person_id: Option<Uuid>,
}

/// Attribution metadata carried with a state-machine signal when a
/// caller knows which Person caused the transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalContext {
    pub acting_person_id: Uuid,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum WorkflowRuntimeError {
    #[error("unknown state `{0:?}`")]
    UnknownState(StateName),
    #[error("no transition from `{from:?}` on condition `{condition}`")]
    NoTransition { from: StateName, condition: String },
    #[error("state `{0:?}` is terminal and accepts no further signals")]
    AlreadyTerminal(StateName),
    #[error("notation `{0}` not found")]
    UnknownNotation(Uuid),
    #[error("back navigation is only supported for questionnaires")]
    BackNotSupported,
    #[error("transport: {0}")]
    Transport(String),
}

/// Progress of a durable Lawyer Review approval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalProgress {
    Pending,
    Ready,
    Failed,
}

/// Generalized durable runtime keyed by `(MachineKind,
/// notation_id)`. One service can host both the questionnaire
/// walker and the workflow runner per Notation; the [`MachineKind`]
/// arg picks which timeline a call targets.
#[async_trait]
pub trait StateMachineRuntime: Send + Sync {
    /// Start a new state-machine instance keyed by `(kind,
    /// notation_id)`. Idempotent: starting the same key twice is a
    /// no-op.
    async fn start(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        spec: &WorkflowSpec,
    ) -> Result<(), WorkflowRuntimeError>;

    /// Send an external signal (`condition`) for `(kind,
    /// notation_id)`. Advances the state machine if the current
    /// state has a transition keyed by that condition. `payload`,
    /// when present, is carried as the journaled event's
    /// `answer_value` — questionnaire signals stamp the
    /// respondent's answer here; workflow signals never have one
    /// and pass `None`.
    async fn signal(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        condition: &str,
        payload: Option<&str>,
    ) -> Result<StateName, WorkflowRuntimeError>;

    /// Send a signal that carries a [`SignalContext`] attributing the
    /// transition to a specific Person. Unlike [`Self::signal`], every
    /// implementor must handle the context explicitly — there is no
    /// blanket default that silently drops it, because a durable runtime
    /// that discarded the actor would attribute a lawyer-driven workflow
    /// event to the wrong Person. The durable adapter threads it onto the
    /// wire; the in-memory runtime records it on the event.
    async fn signal_with_context(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        condition: &str,
        payload: Option<&str>,
        context: SignalContext,
    ) -> Result<StateName, WorkflowRuntimeError>;

    /// Submit the approval for this review revision. A durable worker may
    /// acknowledge the submission before rendering completes.
    async fn approve(
        &self,
        notation_id: Uuid,
        _review_revision: i64,
        payload: &str,
        actor: Option<SignalContext>,
    ) -> Result<Option<StateName>, WorkflowRuntimeError> {
        let kind = MachineKind::Workflow;
        let state = match actor {
            Some(actor) => {
                self.signal_with_context(kind, notation_id, "approved", Some(payload), actor)
                    .await?
            }
            None => {
                self.signal(kind, notation_id, "approved", Some(payload))
                    .await?
            }
        };
        Ok(Some(state))
    }

    /// Report the submitted approval for this review revision, if any.
    async fn approval_progress(
        &self,
        _notation_id: Uuid,
        _review_revision: i64,
    ) -> Result<Option<ApprovalProgress>, WorkflowRuntimeError> {
        Ok(None)
    }

    /// Move one question back while retaining the append-only transition log.
    /// Returns the current state unchanged when the questionnaire is already
    /// at its first question.
    async fn back(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        context: SignalContext,
    ) -> Result<StateName, WorkflowRuntimeError>;

    /// Current state for `(kind, notation_id)`, or `None` if it
    /// was never started.
    async fn current_state(&self, kind: MachineKind, notation_id: Uuid) -> Option<StateName>;

    /// Replay-friendly event log. Production adapters return the
    /// list from the underlying durable store.
    async fn events(&self, kind: MachineKind, notation_id: Uuid) -> Vec<WorkflowEvent>;

    /// Ephemeral variant of [`Self::start`] — used by workflows that
    /// don't have a `notations` row (the `onboarding__welcome`
    /// trigger is the canonical example). Durable adapters set a
    /// wire-level `ephemeral: true` flag so the worker skips the
    /// `notation_events` journal append (the FK to `notations`
    /// would otherwise fire). The default impl simply forwards to
    /// `start`, since in-memory runtimes don't journal anyway.
    async fn start_ephemeral(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        spec: &WorkflowSpec,
    ) -> Result<(), WorkflowRuntimeError> {
        self.start(kind, notation_id, spec).await
    }

    /// Ephemeral variant of [`Self::signal`]. See
    /// [`Self::start_ephemeral`] for the rationale.
    async fn signal_ephemeral(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        condition: &str,
        payload: Option<&str>,
    ) -> Result<StateName, WorkflowRuntimeError> {
        self.signal(kind, notation_id, condition, payload).await
    }
}

/// In-memory runtime used by tests and local dev. Persists nothing;
/// reset on each process start.
#[derive(Default, Clone)]
pub struct InMemoryRuntime {
    inner: Arc<Mutex<Inner>>,
}

#[derive(Default)]
struct Inner {
    /// `(kind, notation_id) -> (spec, current_state, history)`.
    instances: std::collections::HashMap<
        (MachineKind, Uuid),
        (WorkflowSpec, StateName, Vec<WorkflowEvent>),
    >,
}

impl InMemoryRuntime {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquire the inner mutex, treating poisoning as recoverable.
    /// A poisoned lock means *some other* thread panicked while
    /// holding it — that thread's contribution to the state may be
    /// inconsistent, but the runtime as a whole is a per-process
    /// dev/test scratchpad and refusing to lock would cascade the
    /// panic to every concurrent caller.
    fn lock_inner(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Shared body for [`Self::signal`] and [`Self::signal_with_context`]:
    /// advance the machine and record the transition, stamping
    /// `acting_person_id` onto the event when a context supplied one.
    fn advance(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        condition: &str,
        acting_person_id: Option<Uuid>,
    ) -> Result<StateName, WorkflowRuntimeError> {
        let mut inner = self.lock_inner();
        let (spec, state, history) = inner
            .instances
            .get_mut(&(kind, notation_id))
            .ok_or(WorkflowRuntimeError::UnknownNotation(notation_id))?;

        if spec.is_terminal(state) {
            return Err(WorkflowRuntimeError::AlreadyTerminal(state.clone()));
        }
        let transitions = spec
            .transitions_from(state)
            .ok_or_else(|| WorkflowRuntimeError::UnknownState(state.clone()))?;
        let next = transitions
            .lookup(condition)
            .ok_or_else(|| WorkflowRuntimeError::NoTransition {
                from: state.clone(),
                condition: condition.to_string(),
            })?
            .clone();
        let _kind = step_kind_for(&next); // for tracing in a real adapter
        history.push(WorkflowEvent {
            notation_id,
            from: state.clone(),
            to: next.clone(),
            condition: condition.to_string(),
            acting_person_id,
        });
        *state = next.clone();
        Ok(next)
    }

    fn back_questionnaire(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        context: SignalContext,
    ) -> Result<StateName, WorkflowRuntimeError> {
        if kind != MachineKind::Questionnaire {
            return Err(WorkflowRuntimeError::BackNotSupported);
        }
        let mut inner = self.lock_inner();
        let (spec, state, history) = inner
            .instances
            .get_mut(&(kind, notation_id))
            .ok_or(WorkflowRuntimeError::UnknownNotation(notation_id))?;
        if state == &StateName::begin()
            || spec.is_terminal(state)
            || spec
                .transitions_from(state)
                .and_then(|transitions| transitions.lookup("_"))
                == Some(&StateName::end())
        {
            return Ok(state.clone());
        }

        let mut path = vec![StateName::begin()];
        for event in history.iter() {
            if event.condition == "back" {
                if path.len() > 1 {
                    path.pop();
                }
            } else {
                path.push(event.to.clone());
            }
        }
        let previous = match path.as_slice() {
            [.., previous, last] if last == state => previous.clone(),
            _ => return Ok(state.clone()),
        };
        history.push(WorkflowEvent {
            notation_id,
            from: state.clone(),
            to: previous.clone(),
            condition: "back".to_string(),
            acting_person_id: Some(context.acting_person_id),
        });
        *state = previous.clone();
        Ok(previous)
    }
}

#[async_trait]
impl StateMachineRuntime for InMemoryRuntime {
    async fn start(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        spec: &WorkflowSpec,
    ) -> Result<(), WorkflowRuntimeError> {
        let mut inner = self.lock_inner();
        inner
            .instances
            .entry((kind, notation_id))
            .or_insert_with(|| (spec.clone(), StateName::begin(), Vec::new()));
        Ok(())
    }

    async fn signal(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        condition: &str,
        // Ignored: `WorkflowEvent` has no payload column. The durable
        // projection lives in the DBOS runtime; this runtime exists
        // for transition-order tests.
        _payload: Option<&str>,
    ) -> Result<StateName, WorkflowRuntimeError> {
        self.advance(kind, notation_id, condition, None)
    }

    async fn signal_with_context(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        condition: &str,
        _payload: Option<&str>,
        context: SignalContext,
    ) -> Result<StateName, WorkflowRuntimeError> {
        self.advance(kind, notation_id, condition, Some(context.acting_person_id))
    }

    async fn back(
        &self,
        kind: MachineKind,
        notation_id: Uuid,
        context: SignalContext,
    ) -> Result<StateName, WorkflowRuntimeError> {
        self.back_questionnaire(kind, notation_id, context)
    }

    async fn current_state(&self, kind: MachineKind, notation_id: Uuid) -> Option<StateName> {
        self.lock_inner()
            .instances
            .get(&(kind, notation_id))
            .map(|(_, s, _)| s.clone())
    }

    async fn events(&self, kind: MachineKind, notation_id: Uuid) -> Vec<WorkflowEvent> {
        self.lock_inner()
            .instances
            .get(&(kind, notation_id))
            .map(|(_, _, h)| h.clone())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::{InMemoryRuntime, SignalContext, StateMachineRuntime, WorkflowRuntimeError};
    use crate::spec::{MachineKind, QuestionnaireSpec, StateName, WorkflowSpec};
    use uuid::Uuid;

    /// Stable test UUIDs so signal/event assertions stay readable
    /// without splattering `Uuid::from_u128(_)` over every line.
    const N1: Uuid = Uuid::from_u128(1);
    const N7: Uuid = Uuid::from_u128(7);
    const N42: Uuid = Uuid::from_u128(42);
    const N999: Uuid = Uuid::from_u128(999);

    const SPEC: &str = r"
BEGIN:
  created: lawyer_review__for_grantor
lawyer_review__for_grantor:
  approve: notarization__for_grantor
  reject: END
notarization__for_grantor:
  signed: END
  refused: END
END: {}
";

    const QUESTIONNAIRE: &str = r"
BEGIN:
  _: client_name
client_name:
  _: client_email
client_email:
  _: client_phone
client_phone:
  _: END
END: {}
";

    fn spec() -> WorkflowSpec {
        WorkflowSpec::from_yaml(SPEC).unwrap()
    }

    fn questionnaire() -> QuestionnaireSpec {
        QuestionnaireSpec::from_yaml(QUESTIONNAIRE).unwrap()
    }

    #[tokio::test]
    async fn start_initializes_at_begin() {
        let rt = InMemoryRuntime::new();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &spec())
            .await
            .unwrap();
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Workflow, N1).await,
            Some(StateName::begin())
        );
    }

    #[tokio::test]
    async fn signal_advances_through_the_state_machine_to_end() {
        let rt = InMemoryRuntime::new();
        let s = spec();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &s)
            .await
            .unwrap();
        let next = StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "created", None)
            .await
            .unwrap();
        assert_eq!(next.as_str(), "lawyer_review__for_grantor");
        let next = StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "approve", None)
            .await
            .unwrap();
        assert_eq!(next.as_str(), "notarization__for_grantor");
        let next = StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "signed", None)
            .await
            .unwrap();
        assert_eq!(next, StateName::end());
    }

    #[tokio::test]
    async fn signal_records_every_transition_in_the_event_log() {
        let rt = InMemoryRuntime::new();
        let s = spec();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &s)
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "created", None)
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "approve", None)
            .await
            .unwrap();
        let events = StateMachineRuntime::events(&rt, MachineKind::Workflow, N1).await;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].from, StateName::begin());
        assert_eq!(events[0].to.as_str(), "lawyer_review__for_grantor");
        assert_eq!(events[0].condition, "created");
        assert_eq!(events[1].to.as_str(), "notarization__for_grantor");
    }

    #[tokio::test]
    async fn questionnaire_back_walks_history_without_removing_events() {
        let rt = InMemoryRuntime::new();
        let s = questionnaire();
        StateMachineRuntime::start(&rt, MachineKind::Questionnaire, N42, s.inner())
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N42, "_", Some("old name"))
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N42, "_", Some("email"))
            .await
            .unwrap();

        let back = StateMachineRuntime::back(
            &rt,
            MachineKind::Questionnaire,
            N42,
            SignalContext {
                acting_person_id: N7,
            },
        )
        .await
        .unwrap();
        assert_eq!(back.as_str(), "client_name");
        assert_eq!(
            StateMachineRuntime::events(&rt, MachineKind::Questionnaire, N42)
                .await
                .len(),
            3,
            "back is an appended event, never a deletion"
        );

        StateMachineRuntime::signal(
            &rt,
            MachineKind::Questionnaire,
            N42,
            "_",
            Some("replacement name"),
        )
        .await
        .unwrap();
        let events = StateMachineRuntime::events(&rt, MachineKind::Questionnaire, N42).await;
        assert_eq!(events.len(), 4);
        assert_eq!(events[2].condition, "back");
        assert_eq!(events[2].from.as_str(), "client_email");
        assert_eq!(events[2].to.as_str(), "client_name");
        assert_eq!(events[2].acting_person_id, Some(N7));
        assert_eq!(events[3].from.as_str(), "client_name");
        assert_eq!(events[3].to.as_str(), "client_email");

        let back_again = StateMachineRuntime::back(
            &rt,
            MachineKind::Questionnaire,
            N42,
            SignalContext {
                acting_person_id: N7,
            },
        )
        .await
        .unwrap();
        assert_eq!(back_again.as_str(), "client_name");
        let no_further_back = StateMachineRuntime::back(
            &rt,
            MachineKind::Questionnaire,
            N42,
            SignalContext {
                acting_person_id: N7,
            },
        )
        .await
        .unwrap();
        assert_eq!(no_further_back, StateName::begin());

        StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N42, "_", Some("email"))
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N42, "_", None)
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N42, "_", None)
            .await
            .unwrap();
        let complete = StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N42, "_", None)
            .await
            .unwrap();
        assert_eq!(complete, StateName::end());
        let frozen = StateMachineRuntime::back(
            &rt,
            MachineKind::Questionnaire,
            N42,
            SignalContext {
                acting_person_id: N7,
            },
        )
        .await
        .unwrap();
        assert_eq!(frozen, StateName::end());
    }

    #[tokio::test]
    async fn questionnaire_back_does_not_apply_to_the_post_intake_workflow() {
        let rt = InMemoryRuntime::new();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N999, &spec())
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Workflow, N999, "created", None)
            .await
            .unwrap();

        assert_eq!(
            StateMachineRuntime::back(
                &rt,
                MachineKind::Workflow,
                N999,
                SignalContext {
                    acting_person_id: N7
                },
            )
            .await,
            Err(WorkflowRuntimeError::BackNotSupported)
        );
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Workflow, N999)
                .await
                .as_ref()
                .map(StateName::as_str),
            Some("lawyer_review__for_grantor")
        );
    }

    #[tokio::test]
    async fn signal_with_context_records_the_acting_person_on_the_event() {
        // Regression for #252's runtime/context path: `signal_with_context`
        // must carry the actor through to the recorded event — the trait no
        // longer has a default that silently drops it. A plain `signal`
        // records no actor, proving the two paths stay distinct.
        use crate::runtime::SignalContext;
        let rt = InMemoryRuntime::new();
        let actor = Uuid::from_u128(555);
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &spec())
            .await
            .unwrap();
        StateMachineRuntime::signal_with_context(
            &rt,
            MachineKind::Workflow,
            N1,
            "created",
            None,
            SignalContext {
                acting_person_id: actor,
            },
        )
        .await
        .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "approve", None)
            .await
            .unwrap();

        let events = StateMachineRuntime::events(&rt, MachineKind::Workflow, N1).await;
        assert_eq!(
            events[0].acting_person_id,
            Some(actor),
            "signal_with_context must preserve the actor, not silently drop it"
        );
        assert_eq!(
            events[1].acting_person_id, None,
            "a context-less signal records no actor"
        );
    }

    #[tokio::test]
    async fn signal_with_unknown_condition_returns_no_transition() {
        let rt = InMemoryRuntime::new();
        let s = spec();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &s)
            .await
            .unwrap();
        let err = StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "bogus", None)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkflowRuntimeError::NoTransition { .. }));
    }

    #[tokio::test]
    async fn signal_after_reaching_terminal_state_errors() {
        let rt = InMemoryRuntime::new();
        let s = spec();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &s)
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "created", None)
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "reject", None)
            .await
            .unwrap();
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Workflow, N1).await,
            Some(StateName::end())
        );
        let err = StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "anything", None)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkflowRuntimeError::AlreadyTerminal(_)));
    }

    #[tokio::test]
    async fn signal_for_unknown_notation_errors() {
        let rt = InMemoryRuntime::new();
        let err = StateMachineRuntime::signal(&rt, MachineKind::Workflow, N999, "anything", None)
            .await
            .unwrap_err();
        assert!(matches!(err, WorkflowRuntimeError::UnknownNotation(id) if id == N999));
    }

    #[tokio::test]
    async fn start_is_idempotent_for_same_id() {
        let rt = InMemoryRuntime::new();
        let s = spec();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &s)
            .await
            .unwrap();
        StateMachineRuntime::signal(&rt, MachineKind::Workflow, N1, "created", None)
            .await
            .unwrap();
        // Starting again must not reset the state.
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N1, &s)
            .await
            .unwrap();
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Workflow, N1)
                .await
                .unwrap()
                .as_str(),
            "lawyer_review__for_grantor"
        );
    }

    #[tokio::test]
    async fn questionnaire_and_workflow_for_same_notation_id_are_isolated_timelines() {
        // The Council of Twelve consensus: one workflow per
        // notation, two MachineKinds keyed independently. Verify
        // in-memory: signaling the workflow machine does not advance
        // the questionnaire, and vice versa.
        let rt = InMemoryRuntime::new();
        let q = questionnaire();
        let w = spec();
        StateMachineRuntime::start(&rt, MachineKind::Questionnaire, N42, q.inner())
            .await
            .unwrap();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N42, &w)
            .await
            .unwrap();

        // Advance the questionnaire one step.
        let q_next =
            StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N42, "_", Some("Libra"))
                .await
                .unwrap();
        assert_eq!(q_next.as_str(), "client_name");

        // The workflow machine is still at BEGIN.
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Workflow, N42).await,
            Some(StateName::begin())
        );
        // And the questionnaire is at client_name.
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Questionnaire, N42).await,
            Some(StateName::from("client_name"))
        );
    }

    #[tokio::test]
    async fn questionnaire_walks_from_begin_to_end_via_underscore() {
        let rt = InMemoryRuntime::new();
        let q = questionnaire();
        StateMachineRuntime::start(&rt, MachineKind::Questionnaire, N1, q.inner())
            .await
            .unwrap();
        let s =
            StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N1, "_", Some("Libra"))
                .await
                .unwrap();
        assert_eq!(s.as_str(), "client_name");
        let s = StateMachineRuntime::signal(
            &rt,
            MachineKind::Questionnaire,
            N1,
            "_",
            Some("libra@example.com"),
        )
        .await
        .unwrap();
        assert_eq!(s.as_str(), "client_email");
        let s = StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N1, "_", None)
            .await
            .unwrap();
        assert_eq!(s.as_str(), "client_phone");
        let s = StateMachineRuntime::signal(&rt, MachineKind::Questionnaire, N1, "_", None)
            .await
            .unwrap();
        assert_eq!(s, StateName::end());
        // Events recorded under the questionnaire key only.
        let events = StateMachineRuntime::events(&rt, MachineKind::Questionnaire, N1).await;
        assert_eq!(events.len(), 4);
        // Workflow timeline saw nothing.
        assert!(StateMachineRuntime::events(&rt, MachineKind::Workflow, N1)
            .await
            .is_empty());
    }

    #[tokio::test]
    async fn state_machine_runtime_keys_isolate_kinds_at_the_trait_level() {
        // Same id, different MachineKind — two separate instances.
        let rt = InMemoryRuntime::new();
        let s = spec();
        StateMachineRuntime::start(&rt, MachineKind::Workflow, N7, &s)
            .await
            .unwrap();
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Workflow, N7).await,
            Some(StateName::begin())
        );
        assert_eq!(
            StateMachineRuntime::current_state(&rt, MachineKind::Questionnaire, N7).await,
            None
        );
    }

    /// Going back from the first question has nowhere to go: the answer
    /// position and the history both stay as they are.
    #[tokio::test]
    async fn back_at_the_start_of_a_questionnaire_changes_nothing() {
        let rt = InMemoryRuntime::new();
        StateMachineRuntime::start(
            &rt,
            MachineKind::Questionnaire,
            N42,
            questionnaire().inner(),
        )
        .await
        .unwrap();
        let at = StateMachineRuntime::current_state(&rt, MachineKind::Questionnaire, N42).await;
        let context = SignalContext {
            acting_person_id: N7,
        };
        let back = StateMachineRuntime::back(&rt, MachineKind::Questionnaire, N42, context)
            .await
            .unwrap();
        assert_eq!(Some(back), at);
        assert!(
            StateMachineRuntime::events(&rt, MachineKind::Questionnaire, N42)
                .await
                .is_empty()
        );
    }

    /// An instance whose state its spec does not define refuses a signal, and
    /// a Questionnaire whose history does not reach its state stays put.
    #[tokio::test]
    async fn an_instance_out_of_step_with_its_spec_or_history_does_not_move() {
        let runtime = InMemoryRuntime::new();
        let id = Uuid::now_v7();
        let orphan = StateName::from("orphan");
        let spec = |states: &str| crate::spec::WorkflowSpec::from_yaml(states).unwrap();
        runtime.lock_inner().instances.insert(
            (MachineKind::Workflow, id),
            (
                spec("BEGIN:\n  _: END\nEND: {}\n"),
                orphan.clone(),
                Vec::new(),
            ),
        );
        assert!(matches!(
            runtime.advance(MachineKind::Workflow, id, "_", None),
            Err(WorkflowRuntimeError::UnknownState(state)) if state == orphan
        ));

        let asked = StateName::from("full_name");
        runtime.lock_inner().instances.insert(
            (MachineKind::Questionnaire, id),
            (
                spec("BEGIN:\n  _: full_name\nfull_name:\n  _: email\nemail:\n  _: END\nEND: {}\n"),
                asked.clone(),
                Vec::new(),
            ),
        );
        let context = SignalContext {
            acting_person_id: Uuid::now_v7(),
        };
        assert_eq!(
            runtime
                .back_questionnaire(MachineKind::Questionnaire, id, context)
                .unwrap(),
            asked
        );
    }
}
