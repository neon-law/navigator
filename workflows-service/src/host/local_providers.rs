//! Capture transports for the explicitly simulated, embedded development harness.
use super::HostMode;
use std::sync::Arc;
use store::application_store::ApplicationStore;
use store::postgres::PostgresDb;
use store::DeploymentEnvironment;
#[cfg(test)]
use workflows::CapturingNotifier;
use workflows::{CapturingEmail, CapturingSlackBot};

const CHANNEL: &str = "local-capture";
const EXPLICIT_DELIVERY: &[&str] = &[
    "SLACK_FIRM_ID",
    "SLACK_OPS_CHANNEL_ID",
    "SLACK_API_BASE_URL",
    "SLACK_GENERAL_CHANNEL_ID",
    "SLACK_FINANCE_CHANNEL_ID",
    "SLACK_MESSAGES_CHANNEL_ID",
    "SLACK_STAGING_MESSAGES_CHANNEL_ID",
    "BILLING_CANARY_NOTIFY_EMAIL",
];

pub(super) struct LocalProviders {
    slack: Arc<CapturingSlackBot>,
    #[cfg(test)]
    notifier: Arc<CapturingNotifier>,
    email: Arc<CapturingEmail>,
    billing: Arc<billing::StubBillingProvider>,
}

impl LocalProviders {
    pub(super) fn from_lookup(
        mode: HostMode,
        environment: DeploymentEnvironment,
        simulated: bool,
        get: &impl Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Option<Self>> {
        if mode != HostMode::Embedded
            || !simulated
            || !store::deployment::harness_relaxations_apply(environment, get)
        {
            return Ok(None);
        }
        anyhow::ensure!(
            !store::config::staging_from(get)
                .map_err(|_| anyhow::anyhow!("invalid local staging identity"))?,
            "local capture providers are unavailable for staging"
        );
        anyhow::ensure!(
            !EXPLICIT_DELIVERY
                .iter()
                .any(|key| get(key).is_some_and(|value| !value.is_empty())),
            "local capture providers conflict with explicit delivery configuration"
        );
        Ok(Some(Self {
            slack: Arc::new(CapturingSlackBot::new()),
            #[cfg(test)]
            notifier: Arc::new(CapturingNotifier::new()),
            email: Arc::new(CapturingEmail::new()),
            billing: Arc::new(billing::StubBillingProvider::for_simulated_matters()),
        }))
    }

    #[cfg(test)]
    pub(super) fn general_nag(
        &self,
        application_store: ApplicationStore,
        pg: PostgresDb,
    ) -> workflows::dbos_engine::general_nag::Context {
        workflows::dbos_engine::general_nag::Context::with_store(
            application_store,
            pg,
            self.slack.clone(),
            CHANNEL.into(),
            true,
        )
    }

    #[cfg(test)]
    pub(super) fn dri_digest(
        &self,
        application_store: ApplicationStore,
        pg: PostgresDb,
    ) -> workflows::dbos_engine::dri_digest::Context {
        workflows::dbos_engine::dri_digest::Context::with_store(
            application_store,
            pg,
            self.notifier.clone(),
            true,
        )
    }

    pub(super) fn notation_reset(
        &self,
        application_store: ApplicationStore,
        environment: &'static str,
    ) -> workflows::dbos_engine::notation_reset::Context {
        workflows::dbos_engine::notation_reset::Context {
            application_store,
            slack: self.slack.clone(),
            channel_id: CHANNEL.into(),
            environment,
            notification_firm: None,
        }
    }

    /// The billing canary, started by hand. Retired billing timers stay off.
    pub(super) fn canary(&self) -> workflows::dbos_engine::billing_canary::Context {
        let mut context = workflows::dbos_engine::billing_canary::Context::new(
            Arc::new(workflows::billing_canary::BillingProviderAdapter(
                self.billing.clone(),
            )),
            self.email.clone(),
        )
        .with_schedule_enabled(false);
        context.recipient = "billing-canary@example.test".into();
        context
    }

    /// Invoice reconciliation, started by hand. Its timer is retired too.
    pub(super) fn reconcile(
        &self,
        application_store: ApplicationStore,
        pg: PostgresDb,
    ) -> crate::dbos_reconcile::Context {
        crate::dbos_reconcile::Context::with_provider(
            application_store,
            pg,
            self.billing.clone(),
            self.slack.clone(),
            CHANNEL.into(),
            true,
        )
        .with_schedule_enabled(false)
    }
}

#[cfg(test)]
mod tests;
