//! Durable workflow adapters and the shared application/worker host.
//!
//! DBOS workflows run on PostgreSQL through one executor in the application
//! process or the standalone worker.
//! Notation transitions preserve per-object serialization and store projections.

pub mod asset_config;
mod client_open_slack;
pub mod cron_triggers;
pub mod dbos_deadline_proposal;
pub mod dbos_email_summary;
pub mod dbos_finance_aggregate;
pub mod dbos_inbound_message_alert;
pub mod dbos_ingress;
pub mod dbos_nightly_project_update;
pub mod dbos_notation;
pub mod dbos_project_slack;
pub mod dbos_reconcile;
pub mod dbos_sandbox_reset;
pub mod dbos_social_publisher;
pub mod deadline_slack;
pub(crate) mod deadline_slack_action;
pub mod document_index;
pub mod email_config;
pub mod email_summary;
pub mod filing_receipt;
pub mod finance_aggregate;
pub mod firm_slack;
pub mod general_nag;
pub mod health;
pub mod host;
pub mod inbound_message_alert;
pub mod inbound_triage;
pub mod inbox_attachment_filing;
pub mod journal;
pub mod nightly_project_update;
pub(crate) mod notation_logic;
pub mod notation_reset;
mod project_change_slack;
mod sweep_schedule;
#[cfg(test)]
mod test_logs;

pub mod notation_transport;
pub mod project_slack;
pub mod social_publisher;
mod tiktok_business;
pub mod workflow_step_error;
pub mod youtube_comments;

pub use email_config::EmailConfigError;

pub use notation_transport::{
    CurrentStateResponse, QuestionnaireSignalBody, SignalResponse, StartBody, WorkflowSignalBody,
};

/// Test support: record the fields a span is created with, so a test can assert
/// a root span carries `navigator.keep` without a collector or an exporter.
#[cfg(test)]
pub(crate) mod span_capture {
    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};
    use tracing::field::{Field, Visit};
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::Layer;

    /// Field name to a debug rendering of its value (a bool renders as `true`).
    pub(crate) type Fields = BTreeMap<String, String>;

    #[derive(Default)]
    struct Recorder(Fields);

    impl Visit for Recorder {
        fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
            self.0.insert(field.name().to_owned(), format!("{value:?}"));
        }
    }

    struct Capture(Arc<Mutex<Vec<(String, Fields)>>>);

    impl<S: tracing::Subscriber> Layer<S> for Capture {
        fn on_new_span(
            &self,
            attrs: &tracing::span::Attributes<'_>,
            _id: &tracing::Id,
            _ctx: Context<'_, S>,
        ) {
            let mut recorder = Recorder::default();
            attrs.record(&mut recorder);
            self.0
                .lock()
                .expect("capture lock")
                .push((attrs.metadata().name().to_owned(), recorder.0));
        }
    }

    /// Run `build`, returning the fields of the span it created.
    pub(crate) fn fields_of(build: impl FnOnce() -> tracing::Span) -> Fields {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::registry().with(Capture(Arc::clone(&seen)));
        tracing::subscriber::with_default(subscriber, || drop(build()));
        let mut spans = seen.lock().expect("capture lock");
        assert_eq!(
            spans.len(),
            1,
            "the constructor must create exactly one span"
        );
        spans.remove(0).1
    }
}

/// Test support: a launched DBOS executor on the test's own fixture database.
/// Executor tasks do not inherit the test's task-local database, so the
/// connection settings name the same database for them.
#[cfg(test)]
pub(crate) mod launched_dbos {
    use sqlx::ConnectOptions as _;
    use store::postgres::PostgresDb;

    pub(crate) fn launch(pg: &PostgresDb, version: &str) -> dbos::DBOS {
        name_database(pg);
        let url = pg.pool().connect_options().to_url_lossy();
        dbos::DBOS::new(workflows::dbos_engine::config(url.as_str(), version))
    }

    /// Leave executor tasks without a database, until [`name_database`].
    pub(crate) fn lose_database() {
        std::env::remove_var("NAVIGATOR_POSTGRES_DATABASE");
    }

    pub(crate) fn name_database(pg: &PostgresDb) {
        let options = pg.pool().connect_options();
        for (key, value) in [
            ("NAVIGATOR_POSTGRES_HOST", "127.0.0.1".to_owned()),
            ("NAVIGATOR_POSTGRES_SSLMODE", "disable".to_owned()),
            ("NAVIGATOR_POSTGRES_USER", "postgres".to_owned()),
            ("NAVIGATOR_POSTGRES_PASSWORD", "synthetic".to_owned()),
            ("NAVIGATOR_POSTGRES_PORT", options.get_port().to_string()),
            (
                "NAVIGATOR_POSTGRES_DATABASE",
                options.get_database().unwrap_or_default().to_owned(),
            ),
        ] {
            std::env::set_var(key, value);
        }
    }

    /// Shut the executor down and close the settings-bound pool so the
    /// fixture can drop its database. The pool is read from a fresh task,
    /// outside the test's task-local fixture, as the executor saw it.
    pub(crate) async fn release(dbos: dbos::DBOS) {
        dbos.shutdown().await;
        let named = tokio::spawn(PostgresDb::from_env()).await.unwrap();
        named.unwrap().pool().close().await;
    }
}

#[cfg(test)]
mod machine_kind_token_tests {
    // The `notation_events.machine_kind` field stores string tokens
    // produced by two declarations: `workflows::MachineKind::as_str`
    // (the runtime enum) and `store::notation_events::MACHINE_*` (the
    // constants the store query's filter uses). If they ever drift,
    // the projection silently misses rows because the filter no longer
    // matches what the worker wrote. This crate is the single place
    // that depends on both sides, so the equality check belongs here.
    use store::notation_events::{MACHINE_QUESTIONNAIRE, MACHINE_WORKFLOW};
    use workflows::MachineKind;

    #[test]
    fn workflows_enum_tokens_equal_store_constants() {
        assert_eq!(MachineKind::Questionnaire.as_str(), MACHINE_QUESTIONNAIRE);
        assert_eq!(MachineKind::Workflow.as_str(), MACHINE_WORKFLOW);
    }
}
