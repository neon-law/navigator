//! Resolving a Firm's provider client for one Project.
//!
//! The provider adapters in `cloud` take a token; the credential lives as an
//! encrypted row keyed by Firm. This module is the seam between them, and it
//! is a factory rather than a single injected client for one reason: the
//! token differs per Project, because it is resolved from that Project's
//! owning Firm. A process-wide `Arc<dyn NotionService>` would have to hold
//! one deployment-wide token, which is the arrangement the Firm-secret
//! boundary exists to replace.
//!
//! Errors here are mechanism-only. A caller learns that a credential is not
//! configured, that the Project has no owning Firm, or that the provider
//! refused — never the token, the ciphertext, or the provider's own body. An
//! unconfigured runtime names the deployment variable it lacks and the
//! operator step that supplies it: those are deployment coordinates, not
//! credentials, and naming them is what lets an operator act on the outcome.

use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

use async_trait::async_trait;
use uuid::Uuid;

use store::application_store::ApplicationStore;
use store::firm_secrets::{IntegrationProvider, IntegrationSecretKind};

/// Why a Project's provider client could not be built or used.
#[derive(Debug, thiserror::Error)]
pub enum IntegrationError {
    #[error("this deployment's integration runtime is not configured: {0}")]
    NotConfigured(String),
    #[error("the Firm has not selected a Workspace calendar owner")]
    CalendarOwnerMissing,
    #[error("the Firm has not configured this provider credential")]
    CredentialMissing,
    #[error("the project has no owning Firm")]
    NoFirm,
    #[error("no such project")]
    NoSuchProject,
    #[error("the stored credential could not be produced")]
    CredentialUnusable,
    #[error("the provider refused or was unreachable")]
    Provider,
    #[error("database: {0}")]
    Db(String),
}

impl IntegrationError {
    /// The stable slug a door reports. Distinct from the message so a caller
    /// can branch on the outcome without matching prose.
    #[must_use]
    pub const fn slug(&self) -> &'static str {
        match self {
            Self::NotConfigured(_) | Self::CalendarOwnerMissing => "runtime_not_configured",
            Self::CredentialMissing => "credential_missing",
            Self::CredentialUnusable => "credential_unusable",
            Self::NoFirm => "no_owning_firm",
            Self::NoSuchProject => "no_such_project",
            Self::Provider => "provider_unavailable",
            Self::Db(_) => "database_error",
        }
    }

    /// The operator-facing detail a door reports beside the slug: the missing
    /// deployment configuration and the step that supplies it. Only the
    /// unconfigured runtime carries one — every other outcome either names
    /// its own remedy (`credential_missing`) or would have to describe a
    /// credential to say more.
    #[must_use]
    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::NotConfigured(detail) => Some(detail),
            Self::CalendarOwnerMissing => {
                Some("Choose a Google Workspace calendar owner in Firm Settings")
            }
            _ => None,
        }
    }
}

/// Where the operator steps for every runtime gap below are written down.
const RUNTIME_DOC: &str = "docs/third-party-integrations.md#provisioning-the-integration-runtime";

/// Which prerequisite prevents the Firm integration from running.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FirmRuntimeGap {
    /// `NAVIGATOR_RUNTIME_KMS_KEY` is unset — every local checkout and KIND
    /// cluster.
    #[default]
    RuntimeKmsKey,
    /// The owning Firm has no valid Projects database selected on this host.
    NotionDatabase,
    /// The runtime key is set but no application-default credential
    /// resolved for the workload.
    WorkloadCredential,
}

impl FirmRuntimeGap {
    /// The missing configuration and the operator step that supplies it.
    #[must_use]
    pub fn detail(self) -> String {
        match self {
            Self::RuntimeKmsKey => format!(
                "NAVIGATOR_RUNTIME_KMS_KEY is unset; set it in the deployment's secrets.enc.yaml, then \
                 `navigator ops secrets apply --deployment <row>` and \
                 `navigator ops ship --deployment <row> --restart-only` (see {RUNTIME_DOC})"
            ),
            Self::NotionDatabase => format!(
                "The owning Firm needs a valid Notion Projects database ID reserved for that Firm. Set \
                 integrations.notion.projects_database_id \
                 with `navigator assumptions --firm <firm-id> --host <host> set` (see {RUNTIME_DOC})."
            ),
            Self::WorkloadCredential => format!(
                "no application-default credential resolved for NAVIGATOR_RUNTIME_KMS_KEY; \
                 bind the web pod's Kubernetes service account to the runtime GCP service \
                 account through Workload Identity and grant it \
                 roles/cloudkms.cryptoKeyEncrypterDecrypter on that key (see {RUNTIME_DOC})"
            ),
        }
    }
}

/// The detail for a calendar runtime missing `missing` of
/// [`cloud::calendar::CALENDAR_CONFIGURATION_KEYS`].
fn calendar_gap(missing: &str) -> String {
    format!(
        "{missing} unset; the Project calendar acts as a Workspace user through the \
         deployment's Drive service account, with no key: set \
         NAVIGATOR_CALENDAR_NEON_LAW_OWNER on the row (`hudson ops deployments set`), \
         authorize the Drive account's client id for https://www.googleapis.com/auth/calendar \
         under domain-wide delegation, then `navigator ops ship` renders both keys \
         (see {RUNTIME_DOC})"
    )
}

/// Map the deployment's calendar configuration to a provider or the outcome
/// that names what is missing. A half configuration is unconfigured, not an
/// unusable credential: the operator's remedy is the missing key.
fn calendar_from_resolution(
    resolution: Result<Option<cloud::GoogleCalendar>, cloud::CalendarError>,
) -> Result<Arc<dyn cloud::CalendarService>, IntegrationError> {
    match resolution {
        Ok(Some(calendar)) => Ok(Arc::new(calendar)),
        Ok(None) => Err(IntegrationError::NotConfigured(calendar_gap(
            &cloud::calendar::CALENDAR_CONFIGURATION_KEYS.join(" and "),
        ))),
        Err(cloud::CalendarError::MissingConfig(missing)) => {
            Err(IntegrationError::NotConfigured(calendar_gap(&missing)))
        }
        Err(_) => Err(IntegrationError::CredentialUnusable),
    }
}

fn secret_error(error: &store::firm_secrets::SecretStoreError) -> IntegrationError {
    use store::firm_secrets::SecretStoreError as Error;
    match error {
        Error::NotConfigured { .. } => IntegrationError::CredentialMissing,
        Error::ProjectHasNoFirm => IntegrationError::NoFirm,
        Error::NoSuchProject(_) => IntegrationError::NoSuchProject,
        Error::Postgres => IntegrationError::Db("PostgreSQL is unavailable".to_owned()),
        // A KMS fault, a context mismatch, or a payload that will not decode
        // are a credential that exists and cannot be produced — a different
        // operator action from one that was never written, so a different
        // outcome. None of them may carry their detail outward: the detail is
        // about ciphertext.
        _ => IntegrationError::CredentialUnusable,
    }
}

/// The uniquely registered Brand Voice number and its scoped credential.
pub struct VoiceNumber {
    pub number: store::brand_phone_numbers::BrandPhoneNumber,
    pub credential: store::firm_secrets::ResolvedCredential,
}

/// Build one Project's provider client from its Firm's stored credential.
#[async_trait]
pub trait IntegrationProviders: Send + Sync {
    async fn forgejo(
        &self,
        _db: &ApplicationStore,
        _project: Uuid,
    ) -> Result<cloud::ForgejoForge, IntegrationError> {
        Err(IntegrationError::CredentialUnusable)
    }

    async fn notion(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Arc<dyn cloud::NotionService>, IntegrationError> {
        Err(IntegrationError::CredentialUnusable)
    }

    async fn project_meetings(
        &self,
        db: &ApplicationStore,
        project: Uuid,
        database: Uuid,
        code: &str,
        project_page: Uuid,
    ) -> Result<Vec<cloud::notion::Meeting>, IntegrationError> {
        self.notion(db, project)
            .await?
            .project_meetings(database, code, project_page)
            .await
            .map_err(|_| IntegrationError::Provider)
    }

    async fn slack(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Arc<dyn cloud::SlackService>, IntegrationError> {
        Err(IntegrationError::CredentialUnusable)
    }

    /// A Brand's unique registered Voice number and its Firm-owned token.
    async fn twilio_voice(
        &self,
        _db: &ApplicationStore,
        _project: &store::projects::Project,
    ) -> Result<VoiceNumber, IntegrationError> {
        Err(IntegrationError::CredentialUnusable)
    }

    /// The Firm's Slack app signing secret, verifying an inbound
    /// interactivity callback came from that Slack app (LAW-714).
    async fn slack_signing_secret(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<String, IntegrationError> {
        Err(IntegrationError::CredentialUnusable)
    }

    /// Use the Calendar owner selected by the Project's Firm.
    async fn calendar(
        &self,
        application_store: &ApplicationStore,
        project_id: Uuid,
    ) -> Result<Arc<dyn cloud::CalendarService>, IntegrationError> {
        let firm_id = store::projects::find_by_id(application_store, project_id)
            .await
            .map_err(|_| IntegrationError::CredentialUnusable)?
            .and_then(|project| project.firm_id);
        let Some(firm_id) = firm_id else {
            return Err(IntegrationError::NotConfigured(
                "The Project has no owning Firm".into(),
            ));
        };
        let owner = store::firms::calendar_owner(firm_id)
            .await
            .map_err(|_| IntegrationError::CredentialUnusable)?;
        let Some(owner) = owner else {
            return Err(IntegrationError::CalendarOwnerMissing);
        };
        calendar_from_resolution(cloud::GoogleCalendar::for_owner(&owner).await.map(Some))
    }

    /// The firm members' own Google Contacts, opened through the same
    /// Workspace delegation as the calendar.
    async fn contacts(&self) -> Result<Arc<dyn cloud::ContactBooks>, IntegrationError> {
        let declared =
            cloud::delegation::WorkspaceDelegation::declared(|key| std::env::var(key).ok());
        match cloud::GoogleContactBooks::from_env() {
            Ok(books) => Ok(Arc::new(books)),
            Err(_) if !declared => Err(IntegrationError::NotConfigured(contacts_gap(
                &cloud::contacts::CONTACTS_CONFIGURATION_KEYS.join(" and "),
            ))),
            Err(cloud::ContactsError::MissingConfig(missing)) => {
                Err(IntegrationError::NotConfigured(contacts_gap(&missing)))
            }
            Err(_) => Err(IntegrationError::CredentialUnusable),
        }
    }

    /// Attorney free/busy and the signed-in attorney's events, through the
    /// same Workspace delegation as the Project Calendar. Free/busy and event
    /// details use different scopes.
    async fn attorney_calendars(
        &self,
    ) -> Result<Arc<dyn cloud::AttorneyCalendars>, IntegrationError> {
        match cloud::calendar::GoogleAttorneyCalendars::from_env() {
            Ok(calendars) => Ok(Arc::new(calendars)),
            Err(cloud::CalendarError::MissingConfig(missing)) => Err(IntegrationError::NotConfigured(format!(
                "{missing} unset; attorney calendars use the deployment Workspace delegation and need https://www.googleapis.com/auth/calendar.freebusy plus https://www.googleapis.com/auth/calendar.readonly"
            ))),
            Err(_) => Err(IntegrationError::CredentialUnusable),
        }
    }
}

/// The detail for a contacts runtime missing `missing`.
fn contacts_gap(missing: &str) -> String {
    format!(
        "{missing} unset; members' Google Contacts are written through the deployment's \
         Workspace delegation: set NAVIGATOR_DRIVE_NEON_LAW_DELEGATED_USER on the row and \
         authorize the Drive account's client id for https://www.googleapis.com/auth/contacts \
         (see {RUNTIME_DOC})"
    )
}

/// The resolver for a deployment missing part of the Firm integration
/// runtime. The default is the missing runtime KMS key — every local
/// checkout and every KIND cluster.
///
/// It refuses rather than falling back to an environment token. A fallback is
/// exactly the shape the Firm-secret boundary forbids: it would let a Project
/// reach a credential its Firm never wrote.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnconfiguredIntegrations {
    gap: FirmRuntimeGap,
}

impl UnconfiguredIntegrations {
    #[must_use]
    pub const fn missing(gap: FirmRuntimeGap) -> Self {
        Self { gap }
    }

    fn refusal(self) -> IntegrationError {
        IntegrationError::NotConfigured(self.gap.detail())
    }
}

#[async_trait]
impl IntegrationProviders for UnconfiguredIntegrations {
    async fn notion(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Arc<dyn cloud::NotionService>, IntegrationError> {
        Err(self.refusal())
    }

    async fn slack(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Arc<dyn cloud::SlackService>, IntegrationError> {
        Err(self.refusal())
    }
}

/// Resolves each provider from the Project's current Firm configuration.
pub struct FirmIntegrations {
    kms: Arc<dyn cloud::RuntimeKms>,
}

impl FirmIntegrations {
    #[must_use]
    pub fn new(kms: Arc<dyn cloud::RuntimeKms>) -> Self {
        Self { kms }
    }

    async fn credential(
        &self,
        application_store: &ApplicationStore,
        project_id: Uuid,
        provider: IntegrationProvider,
        kind: IntegrationSecretKind,
    ) -> Result<String, IntegrationError> {
        let credential = store::firm_secrets::resolve_project_credential(
            application_store,
            project_id,
            provider,
            kind,
            self.kms.as_ref(),
        )
        .await
        .map_err(|error| secret_error(&error))?;
        Ok(credential
            .expose_for_provider_call()
            .map_err(|error| secret_error(&error))?
            .to_string())
    }
}

#[async_trait]
impl IntegrationProviders for FirmIntegrations {
    async fn forgejo(
        &self,
        db: &ApplicationStore,
        project: Uuid,
    ) -> Result<cloud::ForgejoForge, IntegrationError> {
        store::project_surfaces::forgejo_for_project(db, project, self.kms.as_ref(), |key| {
            std::env::var(key).ok()
        })
        .await
        .map_err(|_| IntegrationError::CredentialUnusable)
    }

    async fn notion(
        &self,
        application_store: &ApplicationStore,
        project_id: Uuid,
    ) -> Result<Arc<dyn cloud::NotionService>, IntegrationError> {
        let pg = application_store
            .postgres()
            .await
            .map_err(|_| IntegrationError::Db("Firm configuration unavailable".into()))?;
        let firm_id = store::postgres::projects::find_by_id_on(&pg, project_id)
            .await
            .map_err(|_| IntegrationError::Db("Project ownership unavailable".into()))?
            .ok_or(IntegrationError::NoSuchProject)?
            .firm_id
            .ok_or(IntegrationError::NoFirm)?;
        let database_id = store::firm_assumptions::notion_projects_database(&pg, firm_id)
            .await
            .map_err(|_| IntegrationError::Db("Notion destination unavailable".into()))?
            .ok_or_else(|| {
                IntegrationError::NotConfigured(FirmRuntimeGap::NotionDatabase.detail())
            })?;
        let token = store::firm_secrets::resolve_firm_credential_on(
            &pg,
            firm_id,
            IntegrationProvider::Notion,
            IntegrationSecretKind::NotionToken,
            self.kms.as_ref(),
        )
        .await
        .map_err(|error| secret_error(&error))?;
        let notion = cloud::NotionClient::new(
            token
                .expose_for_provider_call()
                .map_err(|error| secret_error(&error))?,
            database_id.to_string(),
        );
        notion.verify_projects_database().await.map_err(|error| match error {
            cloud::NotionError::InvalidProjectsDatabase => IntegrationError::NotConfigured(
                "Verify that the Firm selected an accessible Notion Projects database with a title property named Project code.".into(),
            ),
            _ => IntegrationError::Provider,
        })?;
        Ok(Arc::new(notion))
    }

    async fn project_meetings(
        &self,
        db: &ApplicationStore,
        project: Uuid,
        database: Uuid,
        code: &str,
        project_page: Uuid,
    ) -> Result<Vec<cloud::notion::Meeting>, IntegrationError> {
        use cloud::NotionService;
        let token = self
            .credential(
                db,
                project,
                IntegrationProvider::Notion,
                IntegrationSecretKind::NotionToken,
            )
            .await?;
        cloud::NotionClient::new(token, database.to_string())
            .project_meetings(database, code, project_page)
            .await
            .map_err(|_| IntegrationError::Provider)
    }

    async fn slack(
        &self,
        application_store: &ApplicationStore,
        project_id: Uuid,
    ) -> Result<Arc<dyn cloud::SlackService>, IntegrationError> {
        let token = self
            .credential(
                application_store,
                project_id,
                IntegrationProvider::Slack,
                IntegrationSecretKind::SlackBotToken,
            )
            .await?;
        Ok(Arc::new(cloud::SlackClient::new(token)))
    }

    async fn twilio_voice(
        &self,
        db: &ApplicationStore,
        project: &store::projects::Project,
    ) -> Result<VoiceNumber, IntegrationError> {
        let firm = project.firm_id.ok_or(IntegrationError::NoFirm)?;
        let pg = db
            .postgres()
            .await
            .map_err(|error| IntegrationError::Db(error.to_string()))?;
        let number = store::brand_phone_numbers::unique_voice_number(&pg, &project.brand)
            .await
            .map_err(|error| IntegrationError::Db(error.to_string()))?
            .ok_or(IntegrationError::CredentialMissing)?;
        let (credential, owner) = store::firm_secrets::resolve_twilio_auth_token_by_ref(
            db,
            number.auth_token_secret_ref,
            self.kms.as_ref(),
        )
        .await
        .map_err(|_| IntegrationError::CredentialUnusable)?;
        if owner != firm {
            return Err(IntegrationError::CredentialUnusable);
        }
        Ok(VoiceNumber { number, credential })
    }

    async fn slack_signing_secret(
        &self,
        application_store: &ApplicationStore,
        project_id: Uuid,
    ) -> Result<String, IntegrationError> {
        self.credential(
            application_store,
            project_id,
            IntegrationProvider::Slack,
            IntegrationSecretKind::SlackSigningSecret,
        )
        .await
    }
}

/// Build the runtime KMS client from the environment, or the fail-closed
/// [`cloud::NoRuntimeKms`] arm when no dedicated key is configured or no
/// workload-identity credential resolves. Shared by [`from_env`] (the
/// resolver) and the Firm settings door (`portal::admin`'s
/// create/replace/revoke handlers), which needs the same KMS handle without
/// also requiring a Notion database id.
pub async fn runtime_kms_from_env() -> Arc<dyn cloud::RuntimeKms> {
    cloud::runtime_kms_from_env().await
}

/// Select the resolver from the environment.
///
/// The runtime KMS key and a workload credential are required: without them
/// no Firm credential can be decrypted, so both providers refuse naming the
/// gap. Notion reads its destination from the owning Firm on every call.
pub async fn from_env() -> Arc<dyn IntegrationProviders> {
    let Ok(config) = cloud::GoogleKmsConfig::from_env() else {
        tracing::info!("firm integrations: unconfigured (NAVIGATOR_RUNTIME_KMS_KEY unset)");
        return Arc::new(UnconfiguredIntegrations::missing(
            FirmRuntimeGap::RuntimeKmsKey,
        ));
    };
    let Ok(tokens) = cloud::AdcTokenSource::new().await else {
        tracing::warn!(
            "firm integrations: unconfigured (a runtime KMS key is set but no \
             application-default credential resolved)"
        );
        return Arc::new(UnconfiguredIntegrations::missing(
            FirmRuntimeGap::WorkloadCredential,
        ));
    };
    let kms = Arc::new(cloud::GoogleKms::new(config, Arc::new(tokens)));
    Arc::new(FirmIntegrations::new(kms))
}

/// In-process providers for dev and tests. One shared fake per provider, so a
/// test drives the door and then reads what the provider saw.
#[derive(Debug, Default, Clone)]
pub struct FakeIntegrations {
    pub forgejo: Option<cloud::ForgejoForge>,
    pub notion: cloud::FakeNotion,
    pub slack: cloud::FakeSlack,
    pub calendar: cloud::FakeCalendar,
    pub contacts: cloud::FakeContactBooks,
    pub attorney_calendars: cloud::FakeAttorneyCalendars,
    notion_calls: Arc<AtomicUsize>,
    slack_calls: Arc<AtomicUsize>,
    calendar_calls: Arc<AtomicUsize>,
}

impl FakeIntegrations {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn notion_calls(&self) -> usize {
        self.notion_calls.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn slack_calls(&self) -> usize {
        self.slack_calls.load(Ordering::Relaxed)
    }

    #[must_use]
    pub fn calendar_calls(&self) -> usize {
        self.calendar_calls.load(Ordering::Relaxed)
    }
}

#[async_trait]
impl IntegrationProviders for FakeIntegrations {
    async fn forgejo(
        &self,
        _db: &ApplicationStore,
        _project: Uuid,
    ) -> Result<cloud::ForgejoForge, IntegrationError> {
        self.forgejo
            .clone()
            .ok_or(IntegrationError::CredentialUnusable)
    }

    async fn notion(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Arc<dyn cloud::NotionService>, IntegrationError> {
        self.notion_calls.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(self.notion.clone()))
    }

    async fn slack(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Arc<dyn cloud::SlackService>, IntegrationError> {
        self.slack_calls.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(self.slack.clone()))
    }

    async fn calendar(
        &self,
        _application_store: &ApplicationStore,
        _project_id: Uuid,
    ) -> Result<Arc<dyn cloud::CalendarService>, IntegrationError> {
        self.calendar_calls.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::new(self.calendar.clone()))
    }

    async fn contacts(&self) -> Result<Arc<dyn cloud::ContactBooks>, IntegrationError> {
        Ok(Arc::new(self.contacts.clone()))
    }

    async fn attorney_calendars(
        &self,
    ) -> Result<Arc<dyn cloud::AttorneyCalendars>, IntegrationError> {
        Ok(Arc::new(self.attorney_calendars.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        calendar_from_resolution, ApplicationStore, FirmRuntimeGap, IntegrationError,
        IntegrationProviders, Uuid,
    };

    #[test]
    fn each_firm_runtime_gap_names_its_own_configuration() {
        assert!(FirmRuntimeGap::NotionDatabase
            .detail()
            .contains("integrations.notion.projects_database_id"));
        assert!(FirmRuntimeGap::WorkloadCredential
            .detail()
            .contains("Workload Identity"));
    }

    #[test]
    fn an_unconfigured_calendar_names_the_missing_workspace_keys() {
        let error = calendar_from_resolution(Ok(None)).err().unwrap();
        assert_eq!(error.slug(), "runtime_not_configured");
        let detail = error.detail().unwrap();
        assert!(detail.starts_with(
            "NAVIGATOR_CALENDAR_NEON_LAW_OWNER and \
             NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT unset"
        ));

        let half = calendar_from_resolution(Err(cloud::CalendarError::MissingConfig(
            "NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT".into(),
        )))
        .err()
        .unwrap();
        assert_eq!(half.slug(), "runtime_not_configured");
        assert!(half
            .detail()
            .unwrap()
            .starts_with("NAVIGATOR_DRIVE_NEON_LAW_SERVICE_ACCOUNT unset"));
    }

    #[test]
    fn every_error_carries_a_slug_and_no_credential_detail() {
        for error in [
            IntegrationError::NotConfigured(FirmRuntimeGap::RuntimeKmsKey.detail()),
            IntegrationError::NotConfigured(FirmRuntimeGap::NotionDatabase.detail()),
            IntegrationError::NotConfigured(FirmRuntimeGap::WorkloadCredential.detail()),
            IntegrationError::CredentialMissing,
            IntegrationError::NoFirm,
            IntegrationError::NoSuchProject,
            IntegrationError::CredentialUnusable,
            IntegrationError::Provider,
        ] {
            assert!(!error.slug().is_empty());
            let rendered = error.to_string();
            assert!(!rendered.contains("token"), "{rendered}");
            assert!(!rendered.contains("ciphertext"), "{rendered}");
        }
    }

    /// A provider that serves nothing refuses every integration.
    #[tokio::test]
    async fn an_integration_a_provider_does_not_serve_is_refused() {
        struct Nothing;
        impl IntegrationProviders for Nothing {}
        let db = ApplicationStore::uninitialized();
        let refused = [
            Nothing.forgejo(&db, Uuid::nil()).await.err(),
            Nothing.notion(&db, Uuid::nil()).await.err(),
            Nothing.slack(&db, Uuid::nil()).await.err(),
            Nothing.slack_signing_secret(&db, Uuid::nil()).await.err(),
        ];
        for error in refused {
            assert!(matches!(error, Some(IntegrationError::CredentialUnusable)));
        }
    }
}
