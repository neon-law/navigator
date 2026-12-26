//! DBOS durable execution: the executor lifecycle, the configuration every
//! DBOS executor shares, and the effect-key rule that makes a step's side
//! effect safe to repeat.
//!
//! The `web` process hosts the executor when [`ENABLED_ENV`] is `true`
//! (`portal::hosting::run`); `workflows-service` runs the same
//! [`serve`] when its own engine switch selects DBOS. Both go through
//! [`Executor`], so there is one lifecycle wherever the executor runs.
//!
//! A DBOS step commits its checkpoint *after* its body returns, in a separate
//! transaction, so a crash between the two re-runs the body on recovery.
//! [`effect_key`] names the step's effect deterministically so a PostgreSQL
//! write or a provider call can deduplicate that re-run. The design and
//! the port order are in `docs/dbos-durability.md`.

use std::future::Future;
use std::sync::Arc;

/// Bound DBOS system-schema lock waits so graceful shutdown can settle tracked starts.
/// This applies only to DBOS's own PostgreSQL connections.
const SYSTEM_DB_LOCK_TIMEOUT: &str = "5s";

use crate::Notifier;

pub mod assistant_chat_purge;
pub mod billing_canary;
pub mod billing_digest;
pub mod ceo_digest;
pub mod daily;
mod daily_time_review;
/// The nightly Deadline-mirror reconcile schedule.
pub mod deadline_mirror;
pub mod dri_digest;
pub mod forgejo_backup;
pub mod forgejo_membership;
pub mod gcp_cost_daily;
pub mod general_nag;
pub mod heartbeat;
pub mod iceberg_archive;
pub mod invoice_debit;
pub mod invoice_reconciliation;
pub mod linear_backlog;
pub mod member_contacts;
pub mod notation_reset;
pub mod plan_retainers;
pub mod postgres_backup;
pub mod profit_digest;
pub mod project_calendar;
pub mod project_recovery;
pub mod purchase_activation;
pub mod relationship_graph;
pub mod release_maintenance;
pub mod retention_purge;
pub mod source_imports;
pub mod workspace_credit_reconciliation;

/// The variable carrying the deployed release, used as the DBOS application
/// version.
pub const RELEASE_ENV: &str = "NAVIGATOR_RELEASE_TAG";

/// The application name stamped on every DBOS row an executor writes.
pub const APP_NAME: &str = "navigator-workflows";

/// The PostgreSQL schema holding the DBOS system tables. The SDK owns it;
/// application tables never live here.
pub const SYSTEM_SCHEMA: &str = "dbos";

/// A DBOS switch or connection the environment does not complete.
///
/// Defined in [`crate::flags`] so callers without the `dbos` feature parse
/// the same switches; re-exported here for the established path.
pub use crate::flags::SettingsError;

pub use crate::flags::flag_enabled;

/// The DBOS login's connection variables. DBOS signs in with its own login,
/// never the application's, and reads only the `dbos` schema.
pub const HOST_ENV: &str = "NAVIGATOR_DBOS_HOST";
pub const PORT_ENV: &str = "NAVIGATOR_DBOS_PORT";
pub const USER_ENV: &str = "NAVIGATOR_DBOS_USER";
pub const PASSWORD_ENV: &str = "NAVIGATOR_DBOS_PASSWORD";
pub const DATABASE_ENV: &str = "NAVIGATOR_DBOS_DATABASE";
/// `verify-full` (the default), or `disable` for a loopback test server only.
pub const SSLMODE_ENV: &str = "NAVIGATOR_DBOS_SSLMODE";
/// Optional CA bundle for `verify-full`.
pub const ROOT_CERT_ENV: &str = "NAVIGATOR_DBOS_ROOT_CERT";
/// Stable for the lifetime of a pod and unique across concurrently running pods.
pub const EXECUTOR_ID_ENV: &str = "NAVIGATOR_DBOS_EXECUTOR_ID";

/// What a DBOS executor reads from its environment. No `Debug`: the connection
/// carries the login's password.
pub struct Settings {
    connection: String,
    app_version: String,
    executor_id: String,
}

impl Settings {
    /// Read the DBOS login's connection and the application version.
    ///
    /// # Errors
    ///
    /// Fails closed when a required variable is unset or empty, the port is
    /// not a port, TLS is disabled for a non-loopback host, or the release is
    /// `unknown`: a version-less executor could never recover its own runs.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, SettingsError> {
        let optional = |key: &str| {
            lookup(key)
                .map(|value| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        };
        let required = |key: &'static str| optional(key).ok_or(SettingsError::Missing(key));
        let host = required(HOST_ENV)?;
        let port: u16 = required(PORT_ENV)?
            .parse()
            .map_err(|_| SettingsError::Invalid(PORT_ENV))?;
        let sslmode = optional(SSLMODE_ENV).unwrap_or_else(|| "verify-full".to_owned());
        let loopback = matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1");
        if !(sslmode == "verify-full" || (sslmode == "disable" && loopback)) {
            return Err(SettingsError::Invalid(SSLMODE_ENV));
        }
        let mut url = url::Url::parse("postgres://localhost/")
            .map_err(|_| SettingsError::Invalid(HOST_ENV))?;
        url.set_host(Some(&host))
            .map_err(|_| SettingsError::Invalid(HOST_ENV))?;
        url.set_port(Some(port))
            .map_err(|()| SettingsError::Invalid(PORT_ENV))?;
        url.set_username(&required(USER_ENV)?)
            .map_err(|()| SettingsError::Invalid(USER_ENV))?;
        url.set_password(Some(&required(PASSWORD_ENV)?))
            .map_err(|()| SettingsError::Invalid(PASSWORD_ENV))?;
        url.set_path(&required(DATABASE_ENV)?);
        url.query_pairs_mut().append_pair("sslmode", &sslmode);
        if let Some(root_cert) = optional(ROOT_CERT_ENV) {
            url.query_pairs_mut().append_pair("sslrootcert", &root_cert);
        }
        let app_version = required(RELEASE_ENV)?;
        if app_version == "unknown" {
            return Err(SettingsError::Missing(RELEASE_ENV));
        }
        let executor_id = required(EXECUTOR_ID_ENV)?;
        if !valid_executor_id(&executor_id) {
            return Err(SettingsError::Invalid(EXECUTOR_ID_ENV));
        }
        Ok(Self {
            connection: url.into(),
            app_version,
            executor_id,
        })
    }

    /// The DBOS configuration these settings describe.
    #[must_use]
    pub fn config(&self) -> dbos::Config {
        config_with_executor_id(&self.connection, &self.app_version, &self.executor_id)
    }
}

/// The DBOS configuration for an executor: the shared application name, the
/// `dbos` system schema, and an explicit application version (DBOS computes
/// none, and recovers a workflow only on the version that started it). The
/// default `local` identity is for tests and local single-process use; hosted
/// entrypoints use [`Settings::config`] to supply their pod identity.
#[must_use]
pub fn config(database_url: &str, app_version: &str) -> dbos::Config {
    config_with_executor_id(database_url, app_version, "local")
}

/// The DBOS configuration for one executor identity.
///
/// DBOS system-database connections use a five-second PostgreSQL lock timeout;
/// application database connections keep their own settings.
#[must_use]
pub fn config_with_executor_id(
    database_url: &str,
    app_version: &str,
    executor_id: &str,
) -> dbos::Config {
    dbos::Config {
        schema: SYSTEM_SCHEMA.to_owned(),
        app_version: Some(app_version.to_owned()),
        executor_id: Some(executor_id.to_owned()),
        ..dbos::Config::new(APP_NAME, system_database_url(database_url))
    }
}

fn system_database_url(database_url: &str) -> String {
    let Ok(mut url) = url::Url::parse(database_url) else {
        return database_url.to_owned();
    };
    url.query_pairs_mut()
        .append_pair("options[lock_timeout]", SYSTEM_DB_LOCK_TIMEOUT);
    url.to_string()
}

fn valid_executor_id(value: &str) -> bool {
    (1..=256).contains(&value.len())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_' | b'.')
        })
}

/// The optional schedules a host enables beside the always-on Heartbeat.
#[derive(Default)]
pub struct Schedules {
    pub daily_time_review: Option<store::postgres::PostgresDb>,
    pub daily_cost_export: Option<billing::gcp_cost_daily::ExportTable>,
    pub linear_backlog: Option<linear_backlog::Context>,
    pub general_nag: Option<general_nag::Context>,
    pub dri_digest: Option<dri_digest::Context>,
    pub project_recovery: Option<project_recovery::Context>,
    pub source_imports: Option<source_imports::Context>,
    pub retention_purge: Option<retention_purge::Context>,
    pub assistant_chat_purge: Option<store::postgres::PostgresDb>,
    pub deadline_mirror: Option<deadline_mirror::Context>,
    pub plan_retainers: Option<Arc<dyn plan_retainers::Source>>,
    pub forgejo_membership: Option<Arc<dyn forgejo_membership::Source>>,
    pub project_calendar: Option<Arc<dyn project_calendar::Source>>,
    pub member_contacts: Option<member_contacts::Context>,
    pub purchase_activation: Option<purchase_activation::Context>,
    pub relationship_graph: Option<relationship_graph::Context>,
    pub stripe_invoice_reconciliation: Option<Arc<dyn invoice_reconciliation::Source>>,
    pub invoice_debit: Option<Arc<dyn invoice_debit::Source>>,
    pub billing_canary: Option<billing_canary::Context>,
    pub billing_digest: Option<billing_digest::Context>,
    pub notation_reset: Option<notation_reset::Context>,
    pub profit_digest: Option<profit_digest::Context>,
    pub ceo_digest: Option<ceo_digest::Context>,
    pub workspace_credit_reconciliation: Option<workspace_credit_reconciliation::Context>,
}

impl Schedules {
    /// Combine the worker's provider contexts with the application's own schedules.
    /// Explicit fields make a new schedule require an ownership decision.
    #[must_use]
    pub fn with_application_schedules(self, application: Self) -> Self {
        Self {
            daily_cost_export: application.daily_cost_export,
            daily_time_review: self.daily_time_review,
            general_nag: self.general_nag,
            dri_digest: self.dri_digest,
            billing_canary: self.billing_canary,
            billing_digest: self.billing_digest,
            notation_reset: self.notation_reset,
            profit_digest: self.profit_digest,
            linear_backlog: application.linear_backlog,
            project_recovery: application.project_recovery,
            source_imports: application.source_imports,
            retention_purge: application.retention_purge,
            assistant_chat_purge: application.assistant_chat_purge,
            deadline_mirror: application.deadline_mirror,
            plan_retainers: application.plan_retainers,
            forgejo_membership: application.forgejo_membership,
            project_calendar: application.project_calendar,
            member_contacts: application.member_contacts,
            purchase_activation: application.purchase_activation,
            relationship_graph: application.relationship_graph,
            stripe_invoice_reconciliation: application.stripe_invoice_reconciliation,
            invoice_debit: application.invoice_debit,
            ceo_digest: application.ceo_digest,
            workspace_credit_reconciliation: application.workspace_credit_reconciliation,
        }
    }
}

/// Workflows a dependent crate registers before launch.
type RegisterExternal<'a> =
    Box<dyn FnOnce(&dbos::DBOS) -> dbos::Result<Vec<ScheduleStarter>> + Send + 'a>;

/// Register an optional schedule's workflows when its context is present.
fn register_optional<C, W>(
    dbos: &dbos::DBOS,
    context: Option<C>,
    register: fn(&dbos::DBOS, C) -> dbos::Result<W>,
) -> dbos::Result<Option<W>> {
    context.map(|context| register(dbos, context)).transpose()
}

/// Schedules that name a workflow no executor registers. The system database
/// keeps a schedule until it is deleted, and `apply_schedules` only upserts, so
/// startup deletes these before any executor fires them.
const UNREGISTERED_SCHEDULES: [&str; 1] = ["daily-project-forge-parity"];

/// Launch DBOS, complete the Chat purge, then install the native schedules.
/// The host publishes readiness only after this startup work succeeds.
async fn launch_with_native_schedules(
    dbos: &dbos::DBOS,
    assistant_chat_purge: Option<&assistant_chat_purge::Workflow>,
    time_review_postgres: Option<store::postgres::PostgresDb>,
) -> dbos::Result<()> {
    let specs: Vec<_> = assistant_chat_purge
        .map(assistant_chat_purge::schedule)
        .transpose()?
        .into_iter()
        .chain(register_optional(
            dbos,
            time_review_postgres,
            daily_time_review::register,
        )?)
        .collect();
    dbos.launch().await?;
    let startup = async {
        if let Some(workflow) = assistant_chat_purge {
            // A restored journal may already have a successful purge with an older cutoff.
            workflow
                .run(assistant_chat_purge::manual_input())
                .await
                .map_err(|error| {
                    dbos::Error::Config(format!("Assistant Chat startup purge failed: {error}"))
                })?;
        }
        for name in UNREGISTERED_SCHEDULES {
            dbos.delete_schedule(name).await?;
        }
        if !specs.is_empty() {
            dbos.apply_schedules(&specs).await?;
        }
        Ok(())
    }
    .await;
    if startup.is_err() {
        dbos.shutdown().await;
    }
    startup
}

/// A schedule loop registered by a crate outside `workflows`.
///
/// Service crates that depend on `workflows` can register their DBOS
/// workflows through the shared executor without introducing a dependency
/// cycle back into this crate. Each returned starter is invoked only after
/// DBOS has launched successfully.
pub type ScheduleStarter =
    Box<dyn FnOnce(dbos::CancellationToken) -> tokio::task::JoinHandle<()> + Send>;

/// Register the billing canary and Notation reset before launch and start
/// their schedule loops after launch.
struct TimedJobs {
    billing_canary: Option<billing_canary::BillingCanaryWorkflow>,
    schedule_billing_canary: bool,
    notation_reset: Option<notation_reset::NotationResetWorkflow>,
}

impl TimedJobs {
    fn register(
        dbos: &dbos::DBOS,
        billing_canary: Option<billing_canary::Context>,
        notation_reset: Option<notation_reset::Context>,
    ) -> dbos::Result<Self> {
        let schedule_billing_canary = billing_canary
            .as_ref()
            .is_some_and(|context| context.schedule_enabled);
        Ok(Self {
            schedule_billing_canary,
            billing_canary: billing_canary
                .map(|context| billing_canary::register(dbos, context))
                .transpose()?,
            notation_reset: notation_reset
                .map(|context| notation_reset::register(dbos, context))
                .transpose()?,
        })
    }

    fn manual_starts(
        &self,
        billing_digest: Option<billing_digest::BillingDigestWorkflow>,
    ) -> ManualSchedules {
        ManualSchedules {
            billing_canary: self.billing_canary.clone(),
            billing_digest,
            notation_reset: self.notation_reset.clone(),
            assistant_chat_purge: None,
        }
    }

    fn spawn(self, stop: &dbos::CancellationToken, loops: &mut Vec<tokio::task::JoinHandle<()>>) {
        if let Some(workflow) = self.billing_canary.filter(|_| self.schedule_billing_canary) {
            loops.push(tokio::spawn(billing_canary::schedule(
                workflow,
                billing_canary::system_clock(),
                stop.clone(),
            )));
        }
        if let Some(workflow) = self.notation_reset {
            loops.push(tokio::spawn(notation_reset::schedule(
                workflow,
                notation_reset::system_clock(),
                stop.clone(),
            )));
        }
    }
}

/// A launched DBOS executor and its schedule loops.
///
/// Every ported workflow is registered before launch, launch migrates the
/// `dbos` schema and re-enqueues this version's pending runs, and each
/// schedule loop starts after launch. [`Executor::shutdown`] cancels scheduling,
/// shuts DBOS down, then joins the loops; work cut off there stays pending for the next launch
/// of the same version.
pub struct Executor {
    dbos: dbos::DBOS,
    stop: dbos::CancellationToken,
    schedules: Vec<tokio::task::JoinHandle<()>>,
    manual: ManualSchedules,
}
/// Typed handles for manual starts of the same workflows the schedules run.
#[derive(Clone, Default)]
pub struct ManualSchedules {
    billing_canary: Option<billing_canary::BillingCanaryWorkflow>,
    billing_digest: Option<billing_digest::BillingDigestWorkflow>,
    notation_reset: Option<notation_reset::NotationResetWorkflow>,
    assistant_chat_purge: Option<assistant_chat_purge::Workflow>,
}

/// The selected workflow could not admit a manual start.
#[derive(Debug, thiserror::Error)]
#[error("the scheduled workflow could not be started")]
pub struct ManualStartError;

impl ManualSchedules {
    /// Start a registered schedule with an explicit identity. Unknown or disabled
    /// workflows return false; the caller never falls back to another engine.
    pub async fn start(&self, service: &str, workflow_id: &str) -> Result<bool, ManualStartError> {
        let options = dbos::StartOptions {
            workflow_id: Some(workflow_id),
            ..Default::default()
        };
        match service {
            "BillingCanary" => {
                if let Some(workflow) = &self.billing_canary {
                    workflow
                        .start_with((), options)
                        .await
                        .map_err(|_| ManualStartError)?;
                } else {
                    return Ok(false);
                }
            }
            "BillingDigest" => {
                if let Some(workflow) = &self.billing_digest {
                    workflow
                        .start_with((), options)
                        .await
                        .map_err(|_| ManualStartError)?;
                } else {
                    return Ok(false);
                }
            }
            "NotationReset" => {
                if let Some(workflow) = &self.notation_reset {
                    workflow
                        .start_with((), options)
                        .await
                        .map_err(|_| ManualStartError)?;
                } else {
                    return Ok(false);
                }
            }
            assistant_chat_purge::WORKFLOW => {
                let Some(workflow) = &self.assistant_chat_purge else {
                    return Ok(false);
                };
                workflow
                    .start_with(assistant_chat_purge::manual_input(), options)
                    .await
                    .map_err(|_| ManualStartError)?;
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

/// A read-only health handle for the launched executor and its existing database pool.
#[derive(Clone)]
pub struct ExecutorProbe {
    stop: dbos::CancellationToken,
    dbos: dbos::DBOS,
}

impl ExecutorProbe {
    /// True while the executor is launched and no shutdown has been requested.
    #[must_use]
    pub fn is_running(&self) -> bool {
        !self.stop.is_cancelled() && self.dbos.is_launched()
    }

    /// Check the system database through the executor's own pool. Looking up an
    /// unused workflow ID performs one indexed read without starting a workflow.
    ///
    /// # Errors
    /// Returns an error if the executor is unavailable or the database read fails.
    pub async fn ping_system_database(&self) -> dbos::Result<()> {
        let handle = self
            .dbos
            .retrieve_workflow::<(), dbos::EngineOnly>("navigator-readiness-probe")?;
        match handle.status().await {
            Ok(_) | Err(dbos::Error::WorkflowNotFound { .. }) => Ok(()),
            Err(error) => Err(error),
        }
    }
}

impl Executor {
    /// Snapshot a readiness-probe handle for this executor.
    #[must_use]
    pub fn probe(&self) -> ExecutorProbe {
        ExecutorProbe {
            stop: self.stop.clone(),
            dbos: self.dbos.clone(),
        }
    }
}

impl Executor {
    /// Register every ported workflow, launch DBOS, and start each schedule.
    ///
    /// # Errors
    ///
    /// Fails when registration or launch fails.
    pub async fn launch(settings: &Settings, notifier: Arc<dyn Notifier>) -> dbos::Result<Self> {
        Self::launch_with_schedules(settings, notifier, None, None).await
    }

    /// Launch the shared executor with the optional daily operations schedules.
    pub async fn launch_with_schedules(
        settings: &Settings,
        notifier: Arc<dyn Notifier>,
        general_nag: Option<general_nag::Context>,
        dri_digest: Option<dri_digest::Context>,
    ) -> dbos::Result<Self> {
        Self::launch_hosting(
            settings,
            notifier,
            Schedules {
                general_nag,
                dri_digest,
                ..Schedules::default()
            },
        )
        .await
    }

    /// Launch the shared executor with every optional schedule the host
    /// enabled.
    pub async fn launch_hosting(
        settings: &Settings,
        notifier: Arc<dyn Notifier>,
        schedules: Schedules,
    ) -> dbos::Result<Self> {
        Self::launch_hosting_with(settings, notifier, schedules, |_| Ok(Vec::new())).await
    }

    /// Launch this crate's workflows plus workflows registered by a dependent
    /// service crate. The callback runs before `DBOS::launch`; its schedule
    /// starters run after launch, alongside the built-in schedule loops.
    pub async fn launch_hosting_with<F>(
        settings: &Settings,
        notifier: Arc<dyn Notifier>,
        schedules: Schedules,
        register_external: F,
    ) -> dbos::Result<Self>
    where
        F: FnOnce(&dbos::DBOS) -> dbos::Result<Vec<ScheduleStarter>> + Send,
    {
        let dbos = dbos::DBOS::new(settings.config());
        Self::launch_on(dbos, notifier, schedules, Box::new(register_external)).await
    }

    #[allow(clippy::too_many_lines)] // Register all app-owned schedules before launching the executor.
    async fn launch_on(
        dbos: dbos::DBOS,
        notifier: Arc<dyn Notifier>,
        schedules: Schedules,
        register_external: RegisterExternal<'_>,
    ) -> dbos::Result<Self> {
        let clock = heartbeat::system_clock();
        let beat = heartbeat::register(&dbos, notifier, Arc::clone(&clock))?;
        let nag = register_optional(&dbos, schedules.general_nag, general_nag::register)?;
        let digest = register_optional(&dbos, schedules.dri_digest, dri_digest::register)?;
        let recovery = register_optional(
            &dbos,
            schedules.project_recovery,
            project_recovery::register,
        )?;
        let imports = register_optional(&dbos, schedules.source_imports, source_imports::register)?;
        let purge = register_optional(&dbos, schedules.retention_purge, retention_purge::register)?;
        let mirror =
            register_optional(&dbos, schedules.deadline_mirror, deadline_mirror::register)?;
        let retainers =
            register_optional(&dbos, schedules.plan_retainers, plan_retainers::register)?;
        let owners = register_optional(
            &dbos,
            schedules.forgejo_membership,
            forgejo_membership::register,
        )?;
        let calendar = register_optional(
            &dbos,
            schedules.project_calendar,
            project_calendar::register_schedule,
        )?;
        let contacts =
            register_optional(&dbos, schedules.member_contacts, member_contacts::register)?;
        let activation = register_optional(
            &dbos,
            schedules.purchase_activation,
            purchase_activation::register,
        )?;
        let relationship_graph = register_optional(
            &dbos,
            schedules.relationship_graph,
            relationship_graph::register,
        )?;
        let workspace_credit = register_optional(
            &dbos,
            schedules.workspace_credit_reconciliation,
            workspace_credit_reconciliation::register,
        )?;
        let stripe_invoices = register_optional(
            &dbos,
            schedules.stripe_invoice_reconciliation,
            invoice_reconciliation::register,
        )?;
        let invoice_debits =
            register_optional(&dbos, schedules.invoice_debit, invoice_debit::register)?;
        let timed_jobs =
            TimedJobs::register(&dbos, schedules.billing_canary, schedules.notation_reset)?;
        let billing_digest =
            register_optional(&dbos, schedules.billing_digest, billing_digest::register)?;
        let assistant_chat_purge = register_optional(
            &dbos,
            schedules.assistant_chat_purge,
            assistant_chat_purge::register,
        )?;
        let mut manual = timed_jobs.manual_starts(billing_digest.clone());
        manual.assistant_chat_purge = assistant_chat_purge.clone();
        let profit_digest =
            register_optional(&dbos, schedules.profit_digest, profit_digest::register)?;
        let ceo_digest = register_optional(&dbos, schedules.ceo_digest, ceo_digest::register)?;
        let linear_backlog =
            register_optional(&dbos, schedules.linear_backlog, linear_backlog::register)?;
        let starters =
            register_optional(&dbos, schedules.daily_cost_export, gcp_cost_daily::register)?
                .into_iter()
                .chain(retainers)
                .chain(owners)
                .chain(calendar)
                .chain(contacts)
                .chain(register_external(&dbos)?);
        launch_with_native_schedules(
            &dbos,
            assistant_chat_purge.as_ref(),
            schedules.daily_time_review,
        )
        .await?;
        tracing::info!(app_name = APP_NAME, "DBOS launched");
        let stop = dbos::CancellationToken::new();
        let mut loops = vec![tokio::spawn(heartbeat::schedule(beat, clock, stop.clone()))];
        if let Some(invoice_debits) = invoice_debits {
            loops.push(tokio::spawn(invoice_debit::schedule(
                invoice_debits,
                stop.clone(),
            )));
        }
        if let Some(stripe_invoices) = stripe_invoices {
            loops.push(tokio::spawn(invoice_reconciliation::schedule(
                stripe_invoices,
                stop.clone(),
            )));
        }
        if let Some(workspace_credit) = workspace_credit {
            loops.push(tokio::spawn(workspace_credit_reconciliation::schedule(
                workspace_credit,
                stop.clone(),
            )));
        }
        if let Some(linear_backlog) = linear_backlog {
            loops.push(tokio::spawn(linear_backlog::schedule(
                linear_backlog,
                stop.clone(),
            )));
        }
        if let Some(billing_digest) = billing_digest {
            loops.push(tokio::spawn(billing_digest::schedule(
                billing_digest,
                billing_digest::system_clock(),
                stop.clone(),
            )));
        }
        if let Some(profit_digest) = profit_digest {
            loops.push(tokio::spawn(profit_digest::schedule(
                profit_digest,
                profit_digest::system_clock(),
                stop.clone(),
            )));
        }
        if let Some(ceo_digest) = ceo_digest {
            loops.push(tokio::spawn(ceo_digest::schedule_weekly(
                ceo_digest.weekly,
                ceo_digest::system_clock(),
                stop.clone(),
            )));
            loops.push(tokio::spawn(ceo_digest::schedule_alert(
                ceo_digest.alert,
                ceo_digest::system_clock(),
                stop.clone(),
            )));
        }
        loops.extend(spawn_family_loops(
            &stop,
            FamilyStarters {
                nag,
                digest,
                recovery,
                purge,
                mirror,
                activation,
                imports,
                relationship_graph,
            },
        ));
        timed_jobs.spawn(&stop, &mut loops);
        loops.extend(starters.map(|start| start(stop.clone())));
        Ok(Self {
            dbos,
            stop,
            schedules: loops,
            manual,
        })
    }

    /// Clone manual-start handles without transferring executor shutdown ownership.
    #[must_use]
    pub fn manual_schedules(&self) -> ManualSchedules {
        self.manual.clone()
    }

    /// Stop scheduling, shut down the DBOS SDK, then join schedule loops.
    pub async fn shutdown(self) {
        self.stop.cancel();
        self.dbos.shutdown().await;
        for schedule in self.schedules {
            if let Err(error) = schedule.await {
                tracing::error!(%error, "DBOS schedule stopped abnormally");
            }
        }
        tracing::info!(app_name = APP_NAME, "DBOS shut down");
    }
}

/// The registered-but-unlaunched starters for the eight built-in family
/// schedules, in the engine's fixed family order.
struct FamilyStarters {
    nag: Option<general_nag::GeneralNagWorkflow>,
    digest: Option<dri_digest::DriDigestWorkflow>,
    recovery: Option<project_recovery::ProjectRecoveryWorkflow>,
    purge: Option<retention_purge::RetentionPurgeWorkflow>,
    mirror: Option<deadline_mirror::DeadlineMirrorWorkflow>,
    activation: Option<purchase_activation::PurchaseActivationWorkflow>,
    imports: Option<source_imports::SourceImportWorkflow>,
    relationship_graph: Option<relationship_graph::RelationshipGraph>,
}

/// Spawn each registered family's schedule loop onto the runtime,
/// preserving the engine's fixed family order.
fn spawn_family_loops(
    stop: &dbos::CancellationToken,
    starters: FamilyStarters,
) -> Vec<tokio::task::JoinHandle<()>> {
    let FamilyStarters {
        nag,
        digest,
        recovery,
        purge,
        mirror,
        activation,
        imports,
        relationship_graph,
    } = starters;
    let mut loops = Vec::new();
    if let Some(nag) = nag {
        loops.push(tokio::spawn(general_nag::schedule(
            nag,
            general_nag::system_clock(),
            stop.clone(),
        )));
    }
    if let Some(digest) = digest {
        loops.push(tokio::spawn(dri_digest::schedule(
            digest,
            dri_digest::system_clock(),
            stop.clone(),
        )));
    }
    if let Some(recovery) = recovery {
        loops.push(tokio::spawn(project_recovery::schedule(
            recovery,
            project_recovery::system_clock(),
            stop.clone(),
        )));
    }
    if let Some(purge) = purge {
        loops.push(tokio::spawn(retention_purge::schedule(
            purge,
            retention_purge::system_clock(),
            stop.clone(),
        )));
    }
    if let Some(mirror) = mirror {
        loops.push(tokio::spawn(deadline_mirror::schedule(
            mirror,
            deadline_mirror::system_clock(),
            stop.clone(),
        )));
    }
    if let Some(activation) = activation {
        loops.push(tokio::spawn(purchase_activation::schedule(
            activation,
            purchase_activation::system_clock(),
            stop.clone(),
        )));
    }
    if let Some(imports) = imports {
        loops.push(tokio::spawn(source_imports::schedule(
            imports,
            source_imports::system_clock(),
            stop.clone(),
        )));
    }
    if let Some(graph) = relationship_graph {
        loops.push(tokio::spawn(relationship_graph::schedule(
            graph,
            relationship_graph::system_clock(),
            stop.clone(),
        )));
    }
    loops
}

/// Run an [`Executor`] until `shutdown` resolves.
///
/// # Errors
///
/// Fails when registration or launch fails.
pub async fn serve(
    settings: &Settings,
    notifier: Arc<dyn Notifier>,
    shutdown: impl Future<Output = ()>,
) -> dbos::Result<()> {
    let executor = Executor::launch(settings, notifier).await?;
    shutdown.await;
    executor.shutdown().await;
    Ok(())
}

/// The deterministic key of the step this code is running inside:
/// `{workflow_id}/{step_id}`. `None` outside a DBOS step.
///
/// A recovery re-runs a step whose checkpoint never committed under the same
/// workflow id and step id, so the key is identical on every attempt. Store it
/// in a unique column in the same transaction as the write it guards, or pass
/// it as a provider's idempotency key.
#[must_use]
pub fn effect_key() -> Option<String> {
    let workflow_id = dbos::workflow_id()?;
    let step_id = dbos::step_id()?;
    Some(format!("{workflow_id}/{step_id}"))
}

/// The messages channel a deployment's own notices post to:
/// `SLACK_STAGING_MESSAGES_CHANNEL_ID` on a simulated-matters deployment,
/// `SLACK_MESSAGES_CHANNEL_ID` on any other.
///
/// # Errors
/// The selected channel is unset or blank.
pub fn messages_channel(
    lookup: impl Fn(&str) -> Option<String>,
    simulated: bool,
) -> Result<String, SettingsError> {
    required_channel(
        lookup,
        if simulated {
            "SLACK_STAGING_MESSAGES_CHANNEL_ID"
        } else {
            "SLACK_MESSAGES_CHANNEL_ID"
        },
    )
}

/// A required, non-blank Slack channel coordinate.
pub(crate) fn required_channel(
    lookup: impl Fn(&str) -> Option<String>,
    key: &'static str,
) -> Result<String, SettingsError> {
    lookup(key)
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .ok_or(SettingsError::Missing(key))
}

/// Post `text` to `channel` at most once per [`effect_key`]: reuse a receipt
/// already in the channel's history since `oldest`, or post with the key as
/// Slack's correlation. `false` when the step has no key, Slack refuses, or
/// the receipt does not name this channel, key, and a timestamp.
pub(crate) async fn post_once(
    slack: &dyn crate::SlackBot,
    channel: &str,
    text: &str,
    oldest: chrono::DateTime<chrono::Utc>,
) -> bool {
    let Some(key) = effect_key() else {
        return false;
    };
    post_once_keyed(slack, channel, text, &key, oldest).await
}

/// [`post_once`] under a caller-chosen correlation `key`, so repeated runs
/// that would say the same thing share one message.
pub(crate) async fn post_once_keyed(
    slack: &dyn crate::SlackBot,
    channel: &str,
    text: &str,
    key: &str,
    oldest: chrono::DateTime<chrono::Utc>,
) -> bool {
    let found = slack
        .message_receipt_by_correlation_since(channel, key, oldest)
        .await;
    let receipt = match found {
        Ok(None) => {
            slack
                .post_message_with_receipt(channel, text, Some(key))
                .await
        }
        Ok(Some(receipt)) => Ok(receipt),
        Err(error) => Err(error),
    };
    let receipt = match receipt {
        Ok(receipt) => receipt,
        Err(error) => {
            crate::notify::log_undelivered(channel, &error);
            return false;
        }
    };
    receipt.channel_id == channel
        && receipt.correlation_id.as_deref() == Some(key)
        && !receipt.timestamp.is_empty()
}

#[cfg(test)]
mod tests {
    use super::{
        config, effect_key, schedule_loop_tests::stub, Settings, SettingsError, APP_NAME,
        DATABASE_ENV, EXECUTOR_ID_ENV, HOST_ENV, PASSWORD_ENV, PORT_ENV, RELEASE_ENV,
        ROOT_CERT_ENV, SSLMODE_ENV, SYSTEM_SCHEMA, USER_ENV,
    };
    use crate::test_lookup::lookup;

    /// Point this process at the forge at `origin`, with a projected identity
    /// for `firm` that lasts as long as the returned directory.
    pub(super) fn project_forge_identity(firm: uuid::Uuid, origin: &str) -> tempfile::TempDir {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let now = chrono::Utc::now().timestamp();
        let claims = serde_json::json!({
            "iat": now, "exp": now + 600,
            "iss": "fixture", "sub": "synthetic", "aud": "test-forge",
        });
        let claims = URL_SAFE_NO_PAD.encode(claims.to_string());
        let binding = serde_json::json!({
            "origin": origin, "issuer": "fixture",
            "subject": "synthetic", "audience": "test-forge",
        });
        let identities = tempfile::tempdir().unwrap();
        let identity = identities.path().join(firm.to_string());
        std::fs::create_dir(&identity).unwrap();
        std::fs::write(identity.join("token"), format!("fixture.{claims}.fixture")).unwrap();
        std::fs::write(identity.join("binding.json"), binding.to_string()).unwrap();
        std::env::set_var(cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV, origin);
        std::env::set_var(
            cloud::forgejo_organization::FORGEJO_IDENTITY_DIR,
            identities.path(),
        );
        identities
    }

    /// Name a Google identity no token source accepts, so a reader fails
    /// without reaching the network or this machine's own credentials.
    pub(super) fn refuse_google_credentials() {
        std::env::set_var(
            "GOOGLE_APPLICATION_CREDENTIALS_JSON",
            r#"{"type":"synthetic"}"#,
        );
    }

    /// A bot whose Slack origin refuses every connection.
    pub(super) fn unreachable_slack() -> crate::SlackBotClient {
        crate::SlackBotClient::with_base_url("synthetic-token", "http://127.0.0.1:1")
    }

    #[tokio::test]
    async fn billing_canary_keeps_manual_registration_when_its_timer_is_disabled() {
        let provider: std::sync::Arc<dyn crate::billing_canary::BillingCanaryProvider> =
            std::sync::Arc::new(crate::billing_canary::BillingProviderAdapter(
                std::sync::Arc::new(billing::StubBillingProvider::for_simulated_matters()),
            ));
        let email = std::sync::Arc::new(crate::CapturingEmail::new());
        for scheduled in [None, Some(false), Some(true)] {
            let dbos = dbos::DBOS::new(config("postgres://example.invalid/navigator", "test"));
            let context = super::billing_canary::Context::new(provider.clone(), email.clone());
            let context = if let Some(enabled) = scheduled {
                context.with_schedule_enabled(enabled)
            } else {
                context
            };
            let ports = super::TimedJobs::register(&dbos, Some(context), None).unwrap();
            assert!(
                ports.manual_starts(None).billing_canary.is_some(),
                "registration is independent of automatic starts"
            );
            let stop = dbos::CancellationToken::new();
            stop.cancel();
            let mut loops = Vec::new();
            ports.spawn(&stop, &mut loops);
            assert_eq!(loops.len(), usize::from(scheduled.unwrap_or(true)));
            for task in loops {
                tokio::time::timeout(std::time::Duration::from_secs(2), task)
                    .await
                    .unwrap()
                    .unwrap();
            }
        }
    }

    #[test]
    fn config_pins_the_system_schema_and_version() {
        let config = config("postgres://example.invalid/navigator", "26.10.13");
        assert_eq!(config.app_name, APP_NAME);
        assert_eq!(config.schema, SYSTEM_SCHEMA);
        let url = url::Url::parse(&config.database_url).expect("valid database URL");
        assert_eq!(
            url.query_pairs()
                .find(|(name, _)| name == "options[lock_timeout]")
                .map(|(_, value)| value.into_owned())
                .as_deref(),
            Some("5s")
        );
        let config = super::config_with_executor_id(
            "postgres://example.invalid/navigator?sslmode=verify-full&sslrootcert=%2Ftmp%2Fca.crt&options%5Bapplication_name%5D=existing",
            "26.10.13",
            "navigator-web-abc123",
        );
        let url = url::Url::parse(&config.database_url).expect("valid database URL");
        let options: Vec<(String, String)> = url
            .query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        assert!(options.contains(&("sslmode".to_owned(), "verify-full".to_owned())));
        assert!(options.contains(&("sslrootcert".to_owned(), "/tmp/ca.crt".to_owned())));
        assert!(options.contains(&(
            "options[application_name]".to_owned(),
            "existing".to_owned()
        )));
        assert!(options.contains(&(
            "options[lock_timeout]".to_owned(),
            super::SYSTEM_DB_LOCK_TIMEOUT.to_owned()
        )));
        assert_eq!(config.app_version.as_deref(), Some("26.10.13"));
    }

    #[test]
    fn effect_key_is_absent_outside_a_step() {
        assert_eq!(effect_key(), None);
    }

    #[test]
    fn workflow_settings_accept_only_strict_booleans() {
        const FLAG: &str = "NAVIGATOR_DBOS_FINANCE_AGGREGATE_ENABLED";
        assert_eq!(super::flag_enabled(FLAG, None), Ok(false));
        assert_eq!(super::flag_enabled(FLAG, Some("")), Ok(false));
        assert_eq!(super::flag_enabled(FLAG, Some("false")), Ok(false));
        assert_eq!(super::flag_enabled(FLAG, Some("true")), Ok(true));
        assert_eq!(
            super::flag_enabled(FLAG, Some("TRUE")),
            Err(SettingsError::Invalid(FLAG))
        );
        assert_eq!(
            super::flag_enabled(FLAG, Some("unset")),
            Err(SettingsError::Invalid(FLAG))
        );
    }

    const LOGIN: &[(&str, &str)] = &[
        (HOST_ENV, "navigator-postgres.example.invalid"),
        (PORT_ENV, "5432"),
        (USER_ENV, "synthetic_dbos"),
        (PASSWORD_ENV, "not/a secret"),
        (DATABASE_ENV, "navigator"),
        (RELEASE_ENV, "26.10.13"),
        (EXECUTOR_ID_ENV, "navigator-web-abc123"),
    ];

    fn without(key: &str) -> Vec<(&'static str, &'static str)> {
        LOGIN
            .iter()
            .copied()
            .filter(|(name, _)| *name != key)
            .collect()
    }

    fn with(key: &'static str, value: &'static str) -> Vec<(&'static str, &'static str)> {
        let mut pairs = without(key);
        pairs.push((key, value));
        pairs
    }

    fn query_pairs(url: &url::Url) -> Vec<(String, String)> {
        url.query_pairs()
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect()
    }

    #[test]
    fn dbos_settings_build_a_verified_tls_connection() {
        let settings = Settings::from_lookup(lookup(LOGIN)).expect("complete settings");
        let config = settings.config();
        assert_eq!(config.app_version.as_deref(), Some("26.10.13"));
        assert_eq!(config.executor_id.as_deref(), Some("navigator-web-abc123"));
        assert_eq!(config.schema, SYSTEM_SCHEMA);
        let url = url::Url::parse(&config.database_url).expect("a connection URL");
        assert_eq!(url.host_str(), Some("navigator-postgres.example.invalid"));
        assert_eq!(url.port(), Some(5432));
        assert_eq!(url.username(), "synthetic_dbos");
        assert_eq!(url.password(), Some("not%2Fa%20secret"));
        assert_eq!(url.path(), "/navigator");
        assert_eq!(
            query_pairs(&url),
            [
                ("sslmode", "verify-full"),
                ("options[lock_timeout]", super::SYSTEM_DB_LOCK_TIMEOUT),
            ]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
        );

        let with_ca = Settings::from_lookup(lookup(&with(ROOT_CERT_ENV, "/etc/ca.crt")))
            .expect("settings with a CA bundle");
        let url = url::Url::parse(&with_ca.config().database_url).expect("a connection URL");
        assert!(query_pairs(&url).contains(&("sslrootcert".to_owned(), "/etc/ca.crt".to_owned())));
    }

    #[test]
    fn dbos_settings_fail_closed() {
        for key in [
            HOST_ENV,
            PORT_ENV,
            USER_ENV,
            PASSWORD_ENV,
            DATABASE_ENV,
            RELEASE_ENV,
            EXECUTOR_ID_ENV,
        ] {
            assert_eq!(
                Settings::from_lookup(lookup(&without(key))).err(),
                Some(SettingsError::Missing(key)),
                "{key}"
            );
        }
        assert_eq!(
            Settings::from_lookup(lookup(&with(RELEASE_ENV, "unknown"))).err(),
            Some(SettingsError::Missing(RELEASE_ENV))
        );
        assert_eq!(
            Settings::from_lookup(lookup(&with(PORT_ENV, "postgres"))).err(),
            Some(SettingsError::Invalid(PORT_ENV))
        );
        for empty in ["", "   "] {
            assert_eq!(
                Settings::from_lookup(lookup(&with(EXECUTOR_ID_ENV, empty))).err(),
                Some(SettingsError::Missing(EXECUTOR_ID_ENV))
            );
        }
        for valid in ["a", "ab", "pod.name"] {
            assert!(
                Settings::from_lookup(lookup(&with(EXECUTOR_ID_ENV, valid))).is_ok(),
                "{valid}"
            );
        }
        for invalid in ["Pod-A", "pod/name"] {
            assert_eq!(
                Settings::from_lookup(lookup(&with(EXECUTOR_ID_ENV, invalid))).err(),
                Some(SettingsError::Invalid(EXECUTOR_ID_ENV)),
                "{invalid}"
            );
        }
        let too_long = "x".repeat(257);
        let login = lookup(LOGIN);
        assert_eq!(
            Settings::from_lookup(|key| {
                if key == EXECUTOR_ID_ENV {
                    Some(too_long.clone())
                } else {
                    login(key)
                }
            })
            .err(),
            Some(SettingsError::Invalid(EXECUTOR_ID_ENV))
        );
        assert_eq!(
            Settings::from_lookup(lookup(&with(SSLMODE_ENV, "disable"))).err(),
            Some(SettingsError::Invalid(SSLMODE_ENV)),
            "plaintext only on loopback"
        );
        let mut loopback = with(SSLMODE_ENV, "disable");
        loopback.retain(|(name, _)| *name != HOST_ENV);
        loopback.push((HOST_ENV, "127.0.0.1"));
        assert!(Settings::from_lookup(lookup(&loopback)).is_ok());
    }

    #[test]
    fn an_unparseable_database_url_is_left_unchanged() {
        let config = super::config_with_executor_id("not a url", "26.10.13", "local");
        assert_eq!(config.database_url, "not a url");
        assert_eq!(config.executor_id.as_deref(), Some("local"));
    }

    #[test]
    fn executor_ids_accept_the_three_separators_and_loopback_plaintext() {
        assert!(Settings::from_lookup(lookup(&with(EXECUTOR_ID_ENV, "a-b_c.d"))).is_ok());
        let mut pairs = with(SSLMODE_ENV, "disable");
        pairs.retain(|(name, _)| *name != HOST_ENV);
        pairs.push((HOST_ENV, "localhost"));
        assert!(Settings::from_lookup(lookup(&pairs)).is_ok());
        pairs.retain(|(name, _)| *name != HOST_ENV);
        pairs.push((HOST_ENV, "::1"));
        assert_eq!(
            Settings::from_lookup(lookup(&pairs)).err(),
            Some(SettingsError::Invalid(HOST_ENV))
        );
    }

    #[test]
    fn messages_channel_selects_the_deployment_channel() {
        let staging = super::messages_channel(
            |key| (key == "SLACK_STAGING_MESSAGES_CHANNEL_ID").then(|| "CSTAGE".into()),
            true,
        )
        .expect("staging channel");
        assert_eq!(staging, "CSTAGE");
        let live = super::messages_channel(
            |key| (key == "SLACK_MESSAGES_CHANNEL_ID").then(|| "  CLIVE  ".into()),
            false,
        )
        .expect("live channel");
        assert_eq!(live, "CLIVE");
        assert_eq!(
            super::messages_channel(|_| Some("  ".into()), false).err(),
            Some(SettingsError::Missing("SLACK_MESSAGES_CHANNEL_ID"))
        );
        assert_eq!(
            super::messages_channel(|_| None, true).err(),
            Some(SettingsError::Missing("SLACK_STAGING_MESSAGES_CHANNEL_ID"))
        );
    }

    #[tokio::test]
    async fn post_once_does_nothing_outside_a_step() {
        let slack = crate::CapturingSlackBot::new();
        let posted = super::post_once(&slack, "C1", "hello", chrono::Utc::now()).await;
        assert!(!posted);
        assert!(slack.posted_messages().is_empty());
    }

    #[tokio::test]
    async fn a_manual_start_of_an_unregistered_schedule_admits_nothing() {
        let manual = super::ManualSchedules::default();
        for service in [
            "BillingCanary",
            "BillingDigest",
            "NotationReset",
            super::assistant_chat_purge::WORKFLOW,
            "UnknownSchedule",
        ] {
            assert!(
                !manual.start(service, "manual-1").await.unwrap(),
                "{service}"
            );
        }
    }

    #[tokio::test]
    async fn a_manual_start_on_an_unlaunched_executor_is_refused_for_every_registered_schedule() {
        let dbos = dbos::DBOS::new(config("postgres://example.invalid/navigator", "test"));
        let manual = super::ManualSchedules {
            billing_canary: Some(stub(&dbos, "BillingCanary")),
            billing_digest: Some(stub(&dbos, "BillingDigest")),
            notation_reset: Some(stub(&dbos, "NotationReset")),
            assistant_chat_purge: Some(stub(&dbos, super::assistant_chat_purge::WORKFLOW)),
        };
        for service in [
            "BillingCanary",
            "BillingDigest",
            "NotationReset",
            super::assistant_chat_purge::WORKFLOW,
        ] {
            assert!(
                manual.start(service, "manual-1").await.is_err(),
                "{service}"
            );
        }
        assert!(!manual.start("UnknownSchedule", "manual-1").await.unwrap());
    }

    #[tokio::test]
    async fn every_registered_family_spawns_one_loop_that_ends_with_the_stop_token() {
        let dbos = dbos::DBOS::new(config("postgres://example.invalid/navigator", "test"));
        let starters = super::FamilyStarters {
            nag: Some(stub(&dbos, "GeneralNag")),
            digest: Some(stub(&dbos, "DriDigest")),
            recovery: Some(stub(&dbos, "ProjectRecovery")),
            purge: Some(stub(&dbos, "RetentionPurge")),
            mirror: Some(stub(&dbos, "DeadlineMirror")),
            activation: Some(stub(&dbos, "PurchaseActivation")),
            imports: Some(stub(&dbos, "SourceImports")),
            relationship_graph: None,
        };
        let timed = super::TimedJobs {
            billing_canary: Some(stub(&dbos, "BillingCanary")),
            schedule_billing_canary: true,
            notation_reset: Some(stub(&dbos, "NotationReset")),
        };
        let stop = dbos::CancellationToken::new();
        stop.cancel();
        let mut loops = super::spawn_family_loops(&stop, starters);
        assert_eq!(loops.len(), 7);
        timed.spawn(&stop, &mut loops);
        assert_eq!(loops.len(), 9);
        for task in loops {
            tokio::time::timeout(std::time::Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap();
        }
    }
}

#[cfg(test)]
mod start_tests;

#[cfg(test)]
mod schedule_ownership_tests {
    use super::*;
    use crate::test_lookup::lookup;

    #[tokio::test]
    async fn a_manual_start_of_an_unregistered_or_unknown_workflow_starts_nothing() {
        let manual = ManualSchedules::default();
        for service in [
            "BillingCanary",
            "BillingDigest",
            "NotationReset",
            assistant_chat_purge::WORKFLOW,
            "ExampleUnknown",
        ] {
            assert!(
                !manual.start(service, "example-manual-run").await.unwrap(),
                "{service}"
            );
        }
    }

    #[test]
    fn combined_schedules_keep_worker_provider_and_timer_policy_and_application_only_contexts() {
        let provider: Arc<dyn crate::billing_canary::BillingCanaryProvider> =
            Arc::new(crate::billing_canary::BillingProviderAdapter(Arc::new(
                billing::StubBillingProvider::for_simulated_matters(),
            )));
        let mut worker =
            billing_canary::Context::new(provider.clone(), Arc::new(crate::CapturingEmail::new()))
                .with_schedule_enabled(false);
        worker.recipient = "worker@example.test".into();
        let mut application_canary = worker.clone().with_schedule_enabled(true);
        application_canary.recipient = "application@example.test".into();
        let linear = linear_backlog::Context::from_lookup(
            Arc::new(crate::CapturingSlackBot::new()),
            lookup(&[
                ("SLACK_LINEAR_BACKLOG_CHANNEL_ID", "C123"),
                ("LINEAR_BACKLOG_READ_KEY", "synthetic"),
            ]),
        )
        .unwrap()
        .unwrap();
        let combined = Schedules {
            billing_canary: Some(worker),
            ..Default::default()
        }
        .with_application_schedules(Schedules {
            billing_canary: Some(application_canary.clone()),
            linear_backlog: Some(linear.clone()),
            ..Default::default()
        });
        let canary = combined.billing_canary.unwrap();
        assert!(Arc::ptr_eq(&canary.provider, &provider));
        assert_eq!(canary.recipient, "worker@example.test");
        assert!(!canary.schedule_enabled);
        assert!(combined.linear_backlog.is_some());
        let unregistered = Schedules::default().with_application_schedules(Schedules {
            billing_canary: Some(application_canary),
            linear_backlog: Some(linear),
            ..Default::default()
        });
        assert!(
            unregistered.billing_canary.is_none(),
            "the application cannot replace worker admission"
        );
        assert!(unregistered.linear_backlog.is_some());
    }
}

#[cfg(test)]
mod schedule_loop_tests {
    use super::*;
    use chrono::{DateTime, TimeZone, Utc};
    use dbos::{CancellationToken, WorkflowRef, DBOS};
    use sqlx::ConnectOptions;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::task::JoinHandle;
    use uuid::Uuid;

    /// Friday 13:05 UTC: past every slot below, and inside the billing digest's window.
    fn at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 18, 13, 5, 0).unwrap()
    }

    /// A registration with the family's typed handle whose run ends at once.
    pub(super) fn stub<P, R, E>(dbos: &DBOS, name: &'static str) -> WorkflowRef<P, R, E>
    where
        P: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
        R: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
        E: dbos::DurableError,
    {
        dbos.register_workflow(name, |_: P| async {
            Err::<R, dbos::Error<E>>(dbos::Error::Config("synthetic".into()))
        })
        .unwrap()
    }

    /// Every loop that takes its clock from the caller.
    struct Clocked {
        beat: heartbeat::HeartbeatWorkflow,
        nag: general_nag::GeneralNagWorkflow,
        digest: dri_digest::DriDigestWorkflow,
        recovery: project_recovery::ProjectRecoveryWorkflow,
        purge: retention_purge::RetentionPurgeWorkflow,
        mirror: deadline_mirror::DeadlineMirrorWorkflow,
        activation: purchase_activation::PurchaseActivationWorkflow,
        imports: source_imports::SourceImportWorkflow,
        canary: billing_canary::BillingCanaryWorkflow,
        costs: billing_digest::BillingDigestWorkflow,
        weekly: ceo_digest::WeeklyWorkflow,
    }

    impl Clocked {
        fn register(dbos: &DBOS) -> Self {
            Self {
                beat: stub(dbos, "Heartbeat"),
                nag: stub(dbos, "GeneralNag"),
                digest: stub(dbos, "DriDigest"),
                recovery: stub(dbos, "ProjectRecovery"),
                purge: stub(dbos, "RetentionPurge"),
                mirror: stub(dbos, "DeadlineMirror"),
                activation: stub(dbos, "PurchaseActivation"),
                imports: stub(dbos, "SourceImport"),
                canary: stub(dbos, "BillingCanary"),
                costs: stub(dbos, "BillingDigest"),
                weekly: stub(dbos, "CeoDigest"),
            }
        }

        fn spawn(
            self,
            now: DateTime<Utc>,
            turns: &Arc<AtomicUsize>,
            stop: &CancellationToken,
        ) -> Vec<JoinHandle<()>> {
            let turns = Arc::clone(turns);
            let clock: heartbeat::Clock = Arc::new(move || {
                turns.fetch_add(1, Ordering::SeqCst);
                now
            });
            vec![
                tokio::spawn(heartbeat::schedule(self.beat, clock.clone(), stop.clone())),
                tokio::spawn(general_nag::schedule(self.nag, clock.clone(), stop.clone())),
                tokio::spawn(dri_digest::schedule(
                    self.digest,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(project_recovery::schedule(
                    self.recovery,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(retention_purge::schedule(
                    self.purge,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(deadline_mirror::schedule(
                    self.mirror,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(purchase_activation::schedule(
                    self.activation,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(source_imports::schedule(
                    self.imports,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(billing_canary::schedule(
                    self.canary,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(billing_digest::schedule(
                    self.costs,
                    clock.clone(),
                    stop.clone(),
                )),
                tokio::spawn(ceo_digest::schedule_weekly(
                    self.weekly,
                    clock.clone(),
                    stop.clone(),
                )),
            ]
        }
    }

    /// The workflow id each [`Clocked`] loop must start at [`at`].
    fn slot_ids() -> Vec<String> {
        vec![
            heartbeat::workflow_id(heartbeat::slot(at())),
            general_nag::workflow_id(general_nag::slot(at())),
            dri_digest::workflow_id(dri_digest::slot(at())),
            project_recovery::workflow_id(project_recovery::slot(at())),
            retention_purge::workflow_id(retention_purge::slot(at())),
            deadline_mirror::workflow_id(deadline_mirror::slot(at())),
            purchase_activation::workflow_id(purchase_activation::slot(at())),
            source_imports::workflow_id(source_imports::slot(at())),
            billing_canary::workflow_id(billing_canary::slot(at())),
            billing_digest::workflow_id(billing_digest::slot(at())),
            ceo_digest::workflow_id(ceo_digest::slot(at())),
        ]
    }

    async fn yields() {
        for _ in 0..500 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn a_refused_start_keeps_every_loop_waiting_for_its_retry() {
        let dbos = DBOS::new(config("postgres://example.invalid/navigator", "refused"));
        let (turns, stop) = (Arc::new(AtomicUsize::new(0)), CancellationToken::new());
        let logs = crate::test_logs::capture();
        let clocked = slot_ids().len();
        let mut loops = Clocked::register(&dbos).spawn(at(), &turns, &stop);
        loops.push(tokio::spawn(linear_backlog::schedule_by(
            stub(&dbos, "LinearBacklog"),
            &|| at() + chrono::Duration::hours(1),
            stop.clone(),
        )));
        loops.push(tokio::spawn(workspace_credit_reconciliation::schedule(
            stub(&dbos, "WorkspaceCreditReconciliation"),
            stop.clone(),
        )));
        loops.push(tokio::spawn(invoice_reconciliation::schedule(
            stub(&dbos, "StripeInvoiceReconciliation"),
            stop.clone(),
        )));
        loops.push(tokio::spawn(invoice_debit::schedule(
            stub(&dbos, "InvoiceDebit"),
            stop.clone(),
        )));
        let export = billing::gcp_cost_daily::ExportTable::parse(
            "example-project.billing.export",
            concat!("reader@", "example", ".iam.gserviceaccount.com"),
        )
        .unwrap();
        loops.push(gcp_cost_daily::register(&dbos, export).unwrap()(
            stop.clone(),
        ));
        yields().await;
        assert_eq!(turns.load(Ordering::SeqCst), clocked);
        yields().await;
        assert_eq!(turns.load(Ordering::SeqCst), clocked, "no loop spins");
        assert!(loops.iter().all(|task| !task.is_finished()));
        stop.cancel();
        for task in loops {
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .unwrap()
                .unwrap();
        }
        let logs = logs.text();
        for refused in [
            heartbeat::workflow_id(heartbeat::slot(at())),
            "Linear backlog start failed".into(),
        ] {
            assert!(logs.contains(&refused), "{refused}: {logs}");
        }
    }

    #[tokio::test]
    async fn a_daily_loop_waits_for_a_slot_that_is_still_ahead() {
        let dbos = DBOS::new(config("postgres://example.invalid/navigator", "early"));
        let (turns, stop) = (Arc::new(AtomicUsize::new(0)), CancellationToken::new());
        let logs = crate::test_logs::capture();
        // Sunday, minutes after midnight UTC: every daily and weekly slot is ahead.
        let early = Utc.with_ymd_and_hms(2026, 12, 20, 0, 5, 0).unwrap();
        let loops = Clocked::register(&dbos).spawn(early, &turns, &stop);
        yields().await;
        assert_eq!(turns.load(Ordering::SeqCst), slot_ids().len());
        assert!(loops.iter().all(|task| !task.is_finished()));
        stop.cancel();
        for task in loops {
            task.await.unwrap();
        }
        let logs = logs.text();
        assert!(logs.contains("heartbeat start failed"), "{logs}");
        for waiting in [
            "DRI digest",
            "general nag",
            "retention purge",
            "billing canary",
        ] {
            assert!(!logs.contains(&format!("{waiting} start failed")), "{logs}");
        }
    }

    pub(super) async fn started(dbos: &DBOS, id: &str) {
        let probe = dbos.retrieve_workflow::<(), dbos::EngineOnly>(id).unwrap();
        while probe.status().await.is_err() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    #[tokio::test]
    async fn every_loop_starts_its_slot_once_and_waits_for_the_next() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = DBOS::new(config(url.as_str(), "loop-test"));
            let (turns, stop) = (Arc::new(AtomicUsize::new(0)), CancellationToken::new());
            let clocked = Clocked::register(&dbos);
            let backlog = stub(&dbos, "LinearBacklog");
            dbos.launch().await.unwrap();
            let mut loops = clocked.spawn(at(), &turns, &stop);
            loops.push(tokio::spawn(linear_backlog::schedule(
                backlog,
                stop.clone(),
            )));
            let ids = slot_ids();
            for id in &ids {
                tokio::time::timeout(Duration::from_secs(20), started(&dbos, id))
                    .await
                    .unwrap();
            }
            assert!(loops.iter().all(|task| !task.is_finished()));
            stop.cancel();
            for task in loops {
                task.await.unwrap();
            }
            assert_eq!(turns.load(Ordering::SeqCst), ids.len());
            dbos.shutdown().await;
        })
        .await;
    }

    /// A provider, mailbox, and channel that refuse everything.
    struct Down;

    #[async_trait::async_trait]
    impl crate::Notifier for Down {
        async fn notify(&self, _: String) -> Result<(), crate::notify::NotifyError> {
            Err(crate::notify::NotifyError::Transport("synthetic".into()))
        }
    }

    #[async_trait::async_trait]
    impl crate::email::EmailService for Down {
        async fn send(
            &self,
            _: crate::email::OutboundEmail,
        ) -> Result<crate::email::SendReceipt, crate::email::EmailError> {
            Err(crate::email::EmailError::Transport("synthetic".into()))
        }
    }

    #[async_trait::async_trait]
    impl crate::billing_canary::BillingCanaryProvider for Down {
        async fn ensure_contact(
            &self,
            _: &billing::ContactRequest,
        ) -> Result<billing::ContactId, crate::billing_canary::CanaryProviderError> {
            Err(crate::billing_canary::CanaryProviderError)
        }
    }

    /// Records that answer, for contexts whose delivery is [`Down`].
    struct Readable;

    #[async_trait::async_trait]
    impl dri_digest::DriDigestSource for Readable {
        async fn projects(
            &self,
        ) -> Result<Vec<store::projects::ProjectDriSummary>, dri_digest::DriDigestError> {
            Ok(Vec::new())
        }
        async fn open_pitch_counts(
            &self,
        ) -> Result<Vec<store::projects::BrandOpenPitch>, dri_digest::DriDigestError> {
            Ok(Vec::new())
        }
    }

    #[async_trait::async_trait]
    impl billing_digest::BillingDigestSource for Readable {
        async fn query(
            &self,
            _: &crate::billing_digest::QueryConfig,
            window_days: u32,
        ) -> Result<crate::billing_digest::BillingDigestReport, billing_digest::BillingDigestError>
        {
            Ok(crate::billing_digest::BillingDigestReport {
                window_days,
                as_of: at(),
                accounts: Vec::new(),
            })
        }
    }

    #[async_trait::async_trait]
    impl workspace_credit_reconciliation::Source for Readable {
        async fn alerts(
            &self,
            _: chrono::NaiveDate,
        ) -> Result<Vec<String>, workspace_credit_reconciliation::ReconcileError> {
            Ok(vec!["synthetic variance".into()])
        }
    }

    /// The error a run ends with, as its journal records it.
    async fn failure<P, R, E>(workflow: &WorkflowRef<P, R, E>, input: P) -> String
    where
        P: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
        R: serde::Serialize + serde::de::DeserializeOwned + Send + 'static,
        E: dbos::DurableError,
    {
        let ended = workflow.run(input).await;
        ended.err().expect("the run fails").to_string()
    }

    #[tokio::test]
    async fn an_undelivered_notice_or_unreadable_source_fails_its_run() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = DBOS::new(config(url.as_str(), "undelivered"));
            let beat = heartbeat::register(&dbos, Arc::new(Down), Arc::new(at)).unwrap();
            let digest = dri_digest::register(
                &dbos,
                dri_digest::Context::with_source(Arc::new(Readable), Arc::new(Down), false),
            )
            .unwrap();
            let canary = billing_canary::register(
                &dbos,
                billing_canary::Context::new(Arc::new(Down), Arc::new(Down)),
            )
            .unwrap();
            let costs = crate::billing_digest::DigestConfig::from_env(|key| match key {
                "BILLING_EXPORT_TABLE" => Some("example.billing.export".into()),
                "BIGQUERY_PROJECT" => Some("example-project".into()),
                _ => None,
            });
            let costs = billing_digest::register(
                &dbos,
                billing_digest::Context::with_adapters(Arc::new(Readable), Arc::new(Down), costs),
            )
            .unwrap();
            let credit = workspace_credit_reconciliation::register(
                &dbos,
                workspace_credit_reconciliation::Context::new(Arc::new(Readable), Arc::new(Down)),
            )
            .unwrap();
            let nag = general_nag::register(
                &dbos,
                general_nag::Context::with_store(
                    store::test_support::uninitialized_store(),
                    pg.clone(),
                    Arc::new(crate::CapturingSlackBot::new()),
                    String::new(),
                    true,
                ),
            )
            .unwrap();
            let purge = assistant_chat_purge::register(&dbos, pg.clone()).unwrap();
            dbos.launch().await.unwrap();

            failure(&beat, ()).await;
            failure(&digest, ()).await;
            let provider = failure(&canary, ()).await;
            assert!(provider.contains("billing provider contact lookup failed"));
            let mail = failure(&costs, ()).await;
            assert!(mail.contains("operations notice delivery failed"));
            failure(&credit, at().date_naive()).await;
            failure(&nag, ()).await;
            store::test_support::hide_table(&pg, "matter_workspace_turn").await;
            let purged = failure(&purge, assistant_chat_purge::manual_input()).await;
            assert!(purged.contains("could not be purged"));
            store::test_support::restore_table(&pg, "matter_workspace_turn").await;
            dbos.shutdown().await;
        })
        .await;
    }

    pub(super) struct Quiet;

    #[async_trait::async_trait]
    impl ceo_digest::DigestSource for Quiet {
        async fn firms(&self) -> Result<Vec<ceo_digest::FirmRef>, ceo_digest::DigestError> {
            Ok(vec![ceo_digest::FirmRef {
                firm_id: Uuid::nil(),
                name: "Example Firm".into(),
            }])
        }
        async fn firm_brief(
            &self,
            _: Uuid,
        ) -> Result<ceo_digest::DigestBrief, ceo_digest::DigestError> {
            Ok(ceo_digest::DigestBrief::default())
        }
        async fn needs_you(
            &self,
            _: Uuid,
        ) -> Result<Vec<store::firm_digest::NeedsYouItem>, ceo_digest::DigestError> {
            Ok(Vec::new())
        }
        async fn owners(
            &self,
            _: Uuid,
        ) -> Result<Vec<ceo_digest::OwnerContact>, ceo_digest::DigestError> {
            Ok(Vec::new())
        }
    }

    #[async_trait::async_trait]
    impl ceo_digest::ProseProvider for Quiet {
        async fn write_brief(
            &self,
            _: &ceo_digest::DigestBrief,
        ) -> Result<String, ceo_digest::DigestError> {
            Ok("Nothing moved this week.".into())
        }
    }

    #[async_trait::async_trait]
    impl workspace_credit_reconciliation::Source for Quiet {
        async fn alerts(
            &self,
            _: chrono::NaiveDate,
        ) -> Result<Vec<String>, workspace_credit_reconciliation::ReconcileError> {
            Ok(Vec::new())
        }
    }

    #[tokio::test]
    async fn a_host_runs_each_enabled_report_and_starts_the_manual_ones_until_shutdown() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let settings = Settings {
                connection: pg.pool().connect_options().to_url_lossy().into(),
                app_version: "host-test".into(),
                executor_id: "local".into(),
            };
            let slack = Arc::new(crate::CapturingSlackBot::new());
            let email = Arc::new(crate::CapturingEmail::new());
            let notifier = Arc::new(crate::CapturingNotifier::new());
            let executor = Executor::launch_hosting(
                &settings,
                notifier.clone(),
                Schedules {
                    billing_digest: Some(billing_digest::Context::with_adapters(
                        Arc::new(Readable),
                        email.clone(),
                        crate::billing_digest::DigestConfig::from_env(|_| None),
                    )),
                    profit_digest: Some(profit_digest::Context {
                        source: Arc::new(profit_digest::tests::NoFirms),
                        slack: slack.clone(),
                        channel_id: "C000FIXTURE".into(),
                        base_url: "https://navigator.example.invalid".into(),
                        notification_scope: None,
                    }),
                    ceo_digest: Some(ceo_digest::Context {
                        source: Arc::new(Quiet),
                        prose: Arc::new(Quiet),
                        email: email.clone(),
                        slack: slack.clone(),
                        channel_id: "C000FIXTURE".into(),
                    }),
                    workspace_credit_reconciliation: Some(
                        workspace_credit_reconciliation::Context::new(
                            Arc::new(Quiet),
                            notifier.clone(),
                        ),
                    ),
                    stripe_invoice_reconciliation: Some(Arc::new(
                        invoice_reconciliation::tests::Listed::default(),
                    )),
                    invoice_debit: Some(Arc::new(invoice_debit::tests::Script::default())),
                    relationship_graph: Some(relationship_graph::Context::new(Arc::new(
                        relationship_graph::tests::Script::default(),
                    ))),
                    assistant_chat_purge: Some(pg.clone()),
                    daily_time_review: Some(pg.clone()),
                    ..Schedules::default()
                },
            )
            .await
            .unwrap();
            assert!(executor.probe().is_running());
            executor.probe().ping_system_database().await.unwrap();
            let manual = executor.manual_schedules();
            assert!(manual.start("BillingDigest", "manual-1").await.unwrap());
            assert!(!manual.start("BillingCanary", "manual-1").await.unwrap());
            let weekly = ceo_digest::workflow_id(ceo_digest::slot(Utc::now()));
            for id in ["manual-1", weekly.as_str()] {
                tokio::time::timeout(Duration::from_secs(20), started(&executor.dbos, id))
                    .await
                    .unwrap();
            }
            tokio::time::timeout(Duration::from_secs(60), executor.shutdown())
                .await
                .unwrap();
            assert!(email.captured().is_empty(), "nothing to bill sends no mail");
        })
        .await;
    }

    /// A Firm with nothing to report and no Owner still gets its version line,
    /// and a quiet weekday posts no alert.
    #[tokio::test]
    async fn a_quiet_firm_sends_no_brief_and_no_alert() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = DBOS::new(config(url.as_str(), "quiet-firm"));
            let slack = Arc::new(crate::CapturingSlackBot::new());
            let email = Arc::new(crate::CapturingEmail::new());
            let digest = ceo_digest::register(
                &dbos,
                ceo_digest::Context {
                    source: Arc::new(Quiet),
                    prose: Arc::new(Quiet),
                    email: email.clone(),
                    slack: slack.clone(),
                    channel_id: "C000FIXTURE".into(),
                },
            )
            .unwrap();
            dbos.launch().await.unwrap();
            let monday = Utc.with_ymd_and_hms(2026, 12, 21, 12, 0, 0).unwrap();
            let run = |id| dbos::RunOptions {
                workflow_id: Some(id),
                ..dbos::RunOptions::default()
            };
            let weekly = digest.weekly.run_with((), run("CeoDigest-2026-12-21"));
            assert_eq!(weekly.await.unwrap().firms[0].emailed, 0);
            let alert = ceo_digest::alert_workflow_id(monday);
            let alert = digest.alert.run_with((), run(&alert)).await.unwrap();
            assert!(!alert.firms[0].posted);
            dbos.shutdown().await;
            assert!(email.captured().is_empty());
            let posted = slack.posted_messages();
            assert_eq!(posted.len(), 1, "{posted:?}");
            assert!(posted[0].1.contains("no assumptions recorded"));
        })
        .await;
    }

    /// The first notice posts; Slack refuses the counts that follow it.
    #[tokio::test]
    async fn counts_that_slack_refuses_fail_the_digest_after_its_first_notice() {
        struct OnePost(AtomicUsize);
        #[async_trait::async_trait]
        impl crate::Notifier for OnePost {
            async fn notify(&self, text: String) -> Result<(), crate::notify::NotifyError> {
                if self.0.fetch_add(1, Ordering::SeqCst) == 0 {
                    return Ok(());
                }
                Err(crate::notify::NotifyError::Transport(text))
            }
        }
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let url = pg.pool().connect_options().to_url_lossy();
            let dbos = DBOS::new(config(url.as_str(), "one-post"));
            let notifier = Arc::new(OnePost(AtomicUsize::new(0)));
            let digest = dri_digest::register(
                &dbos,
                dri_digest::Context::with_source(Arc::new(Readable), notifier.clone(), false),
            )
            .unwrap();
            let canary = billing_canary::register(
                &dbos,
                billing_canary::Context::new(
                    Arc::new(crate::billing_canary::BillingProviderAdapter(Arc::new(
                        billing::StubBillingProvider::for_simulated_matters(),
                    ))),
                    Arc::new(Down),
                ),
            )
            .unwrap();
            dbos.launch().await.unwrap();
            let counts = failure(&digest, ()).await;
            assert!(counts.contains("notify_counts"), "{counts}");
            assert!(notifier.0.load(Ordering::SeqCst) > 1);
            let unsent = failure(&canary, ()).await;
            assert_eq!(
                unsent,
                billing_canary::BillingCanaryError::Notify.to_string()
            );

            // A database that no longer answers fails the readiness probe.
            let probe = super::ExecutorProbe {
                dbos: dbos.clone(),
                stop: CancellationToken::new(),
            };
            probe.ping_system_database().await.unwrap();
            sqlx::query("ALTER TABLE dbos.workflow_status RENAME TO hidden_status")
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(probe.ping_system_database().await.is_err());
            sqlx::query("ALTER TABLE dbos.hidden_status RENAME TO workflow_status")
                .execute(pg.pool())
                .await
                .unwrap();
            dbos.shutdown().await;
        })
        .await;
    }
}
