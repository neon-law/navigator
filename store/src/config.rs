//! Database connection configuration.
//!
//! The `store` crate owns this so non-`portal` consumers (`cli`, `mcp`)
//! can read the deployment profile without pulling in the rest of the
//! HTTP server. `AppConfig` lives in `portal`.
//!
//! [`crate::postgres`] owns the PostgreSQL connection settings.

use thiserror::Error;

/// The single deployment-profile selector understood by Navigator.
pub const NAVIGATOR_ENVIRONMENT: &str = "NAVIGATOR_ENVIRONMENT";

/// Infrastructure profile for a running Navigator binary.
///
/// This is deliberately narrower than an application runtime mode: it
/// selects development versus production deployment wiring. Local Kind
/// uses `Dev`. Hosted staging and production both use `Production`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DeploymentEnvironment {
    Dev,
    #[default]
    Production,
}

/// Whether this deployment carries simulated matters.
/// The runtime profile governs creation of sample Projects.
pub const NAVIGATOR_SIMULATED_MATTERS: &str = "NAVIGATOR_SIMULATED_MATTERS";

/// Staging identity for unregistered hosts or confirmation of a registered host's tier.
pub const NAVIGATOR_STAGING: &str = "NAVIGATOR_STAGING";

/// Why a `NAVIGATOR_SIMULATED_MATTERS` value could not be read.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SampleMattersError {
    #[error(
        "NAVIGATOR_SIMULATED_MATTERS must be unset, empty, or exactly `true` or `false`; got `{0}`"
    )]
    Invalid(String),
    #[error("NAVIGATOR_SIMULATED_MATTERS must match the registered Brand host's release tier")]
    HostTier,
}

/// Whether this deployment carries sample matters, from the environment.
///
/// # Errors
///
/// Returns [`SampleMattersError::Invalid`] for any value that is not
/// exactly `true` or `false`.
pub fn sample_matters(environment: DeploymentEnvironment) -> Result<bool, SampleMattersError> {
    sample_matters_from(environment, |key| std::env::var(key).ok())
}

/// [`sample_matters`] with the environment read through `get`, so the
/// decision is testable without mutating process state.
///
/// For a registered public host, staging is simulated and production is real.
/// Unregistered deployments can override the profile default explicitly.
pub fn sample_matters_from<F: Fn(&str) -> Option<String>>(
    environment: DeploymentEnvironment,
    get: F,
) -> Result<bool, SampleMattersError> {
    let configured = match get(NAVIGATOR_SIMULATED_MATTERS).as_deref() {
        None | Some("") => None,
        Some("true") => Some(true),
        Some("false") => Some(false),
        Some(other) => return Err(SampleMattersError::Invalid(other.to_owned())),
    };
    match hosted_brand_staging(&get).map_err(|_| SampleMattersError::HostTier)? {
        Some(staging) if configured.is_some_and(|value| value != staging) => {
            Err(SampleMattersError::HostTier)
        }
        Some(staging) => Ok(staging),
        None => Ok(configured.unwrap_or(environment == DeploymentEnvironment::Dev)),
    }
}

/// Why this deployment may not write to a social provider.
#[derive(Debug, Clone, Copy, Error, PartialEq, Eq)]
pub enum SocialEgressDenied {
    #[error("Social publishing is disabled because this deployment is staging")]
    Staging,
    #[error("Social publishing is disabled because this deployment is not production")]
    NotProduction,
    #[error("Social publishing is disabled because this deployment's matters are simulated")]
    SimulatedMatters,
    #[error("Social publishing is disabled because the deployment configuration is invalid")]
    InvalidConfiguration,
}

/// Whether this process may send a Social Publication or social reply.
///
/// Only an explicit `production` profile over real matters may write to a
/// provider. The registered staging host and an explicit staging flag on a
/// custom deployment independently deny sending. Invalid configuration denies.
///
/// # Errors
///
/// Returns the [`SocialEgressDenied`] reason that blocks provider writes.
pub fn social_egress_from<F: Fn(&str) -> Option<String>>(get: F) -> Result<(), SocialEgressDenied> {
    if staging_from(&get)? {
        return Err(SocialEgressDenied::Staging);
    }
    match get(NAVIGATOR_ENVIRONMENT).as_deref() {
        Some("production") => {}
        None | Some("" | "dev") => return Err(SocialEgressDenied::NotProduction),
        Some(_) => return Err(SocialEgressDenied::InvalidConfiguration),
    }
    match sample_matters_from(DeploymentEnvironment::Production, get) {
        Ok(false) => Ok(()),
        Ok(true) => Err(SocialEgressDenied::SimulatedMatters),
        Err(_) => Err(SocialEgressDenied::InvalidConfiguration),
    }
}

/// Resolve staging from the configured public or canonical Brand host.
/// Custom deployments use the explicit flag.
///
/// # Errors
/// [`SocialEgressDenied::InvalidConfiguration`] for a malformed flag or a
/// flag that conflicts with a registered host.
pub fn staging_from<F: Fn(&str) -> Option<String>>(get: F) -> Result<bool, SocialEgressDenied> {
    let configured = match get(NAVIGATOR_STAGING).as_deref() {
        None => None,
        Some("true") => Some(true),
        Some("false") => Some(false),
        Some(_) => return Err(SocialEgressDenied::InvalidConfiguration),
    };
    match hosted_brand_staging(&get)? {
        Some(staging) if configured.is_some_and(|value| value != staging) => {
            Err(SocialEgressDenied::InvalidConfiguration)
        }
        Some(staging) => Ok(staging),
        None => Ok(configured.unwrap_or(false)),
    }
}

fn hosted_brand_staging(
    get: impl Fn(&str) -> Option<String>,
) -> Result<Option<bool>, SocialEgressDenied> {
    let host_tier = |key| get(key).as_deref().and_then(model::brand_hosts::staging);
    let public = host_tier("NAVIGATOR_PUBLIC_HOST");
    let canonical = host_tier("CANONICAL_HOST");
    if public
        .zip(canonical)
        .is_some_and(|(public, canonical)| public != canonical)
    {
        return Err(SocialEgressDenied::InvalidConfiguration);
    }
    Ok(public.or(canonical))
}

/// Whether this deployment's matters are simulated, read the strict way: only an explicit `false` (or no value) means
/// real matters. A value the parser refuses counts as simulated, so a typo never treats demo data as real.
#[must_use]
pub fn simulated_matters_from<F: Fn(&str) -> Option<String>>(get: F) -> bool {
    sample_matters_from(DeploymentEnvironment::Production, get) != Ok(false)
}

/// [`simulated_matters_from`] against the process environment.
#[must_use]
pub fn simulated_matters() -> bool {
    simulated_matters_from(|key| std::env::var(key).ok())
}

type SocialEgressCheck = dyn Fn() -> Result<(), SocialEgressDenied> + Send + Sync;

/// The send-time [`social_egress_from`] decision.
///
/// Every outbound provider write calls [`SocialEgressGate::check`] immediately
/// before its request, so a durable workflow admitted under one configuration
/// is judged by the configuration of the process that resumes it.
#[derive(Clone)]
pub struct SocialEgressGate(std::sync::Arc<SocialEgressCheck>);

impl SocialEgressGate {
    /// Reads the process environment on every check.
    #[must_use]
    pub fn from_process_env() -> Self {
        Self::new(|| social_egress_from(|key| std::env::var(key).ok()))
    }

    /// A gate decided by `check`, for adapters and tests that supply their own
    /// configuration source.
    #[must_use]
    pub fn new(check: impl Fn() -> Result<(), SocialEgressDenied> + Send + Sync + 'static) -> Self {
        Self(std::sync::Arc::new(check))
    }

    /// # Errors
    ///
    /// Returns why this deployment may not write to a social provider.
    pub fn check(&self) -> Result<(), SocialEgressDenied> {
        (self.0)()
    }
}

impl std::fmt::Debug for SocialEgressGate {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("SocialEgressGate")
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum DeploymentEnvironmentError {
    #[error(
        "NAVIGATOR_ENVIRONMENT must be unset, empty, or exactly `dev` or `production`; got `{0}`"
    )]
    Invalid(String),
}

impl DeploymentEnvironment {
    pub fn from_env() -> Result<Self, DeploymentEnvironmentError> {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    pub fn from_lookup<F: Fn(&str) -> Option<String>>(
        get: F,
    ) -> Result<Self, DeploymentEnvironmentError> {
        match get(NAVIGATOR_ENVIRONMENT).as_deref() {
            None | Some("" | "production") => Ok(Self::Production),
            Some("dev") => Ok(Self::Dev),
            Some(other) => Err(DeploymentEnvironmentError::Invalid(other.to_owned())),
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Production => "production",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        sample_matters_from, DeploymentEnvironment, DeploymentEnvironmentError, SampleMattersError,
        NAVIGATOR_ENVIRONMENT, NAVIGATOR_SIMULATED_MATTERS,
    };

    /// A process configured with exactly `rows`.
    fn configured<'a>(
        rows: &'a [(&'a str, Option<&'a str>)],
    ) -> impl Fn(&str) -> Option<String> + Copy + 'a {
        move |key| {
            let row = rows.iter().find(|(name, _)| *name == key)?;
            row.1.map(str::to_owned)
        }
    }

    #[test]
    fn only_an_explicit_false_reads_as_real_matters() {
        use super::simulated_matters_from;
        let with = |value: Option<&'static str>| {
            move |key: &str| {
                (key == NAVIGATOR_SIMULATED_MATTERS)
                    .then_some(value)
                    .flatten()
                    .map(str::to_owned)
            }
        };
        assert!(!simulated_matters_from(with(None)));
        assert!(!simulated_matters_from(with(Some(""))));
        assert!(!simulated_matters_from(with(Some("false"))));
        assert!(simulated_matters_from(with(Some("true"))));
        assert!(simulated_matters_from(with(Some("yes"))));
    }

    #[test]
    fn explicit_staging_denies_social_writes_without_changing_sample_matters() {
        use super::{social_egress_from, staging_from, SocialEgressDenied, NAVIGATOR_STAGING};
        for (staging, expected) in [
            (None, Ok(())),
            (Some("false"), Ok(())),
            (Some("true"), Err(SocialEgressDenied::Staging)),
            (Some(""), Err(SocialEgressDenied::InvalidConfiguration)),
            (Some("TRUE"), Err(SocialEgressDenied::InvalidConfiguration)),
            (
                Some(" false "),
                Err(SocialEgressDenied::InvalidConfiguration),
            ),
        ] {
            let rows = [
                (NAVIGATOR_STAGING, staging),
                (NAVIGATOR_ENVIRONMENT, Some("production")),
                (NAVIGATOR_SIMULATED_MATTERS, Some("false")),
            ];
            let lookup = configured(&rows);
            assert_eq!(social_egress_from(lookup), expected, "{staging:?}");
            assert_eq!(
                sample_matters_from(DeploymentEnvironment::Production, lookup),
                Ok(false)
            );
            if staging == Some("true") {
                assert_eq!(staging_from(lookup), Ok(true));
            }
        }
        for environment in [None, Some("dev"), Some("production")] {
            assert!(social_egress_from(|key| match key {
                NAVIGATOR_STAGING => Some("false".into()),
                NAVIGATOR_ENVIRONMENT => environment.map(str::to_owned),
                NAVIGATOR_SIMULATED_MATTERS => Some("true".into()),
                _ => None,
            })
            .is_err());
        }
    }

    #[test]
    fn registered_brand_hosts_enforce_data_tier_and_provider_egress() {
        use super::{social_egress_from, staging_from, SocialEgressDenied, NAVIGATOR_STAGING};
        use model::brand_hosts::{GUIEB_SHOOK, NEON, VESTA};

        for (public, canonical, staging) in [
            (Some(NEON.0), Some(NEON.1), true),
            (None, Some(NEON.1), true),
            (Some(GUIEB_SHOOK.1), Some(VESTA.1), false),
            (Some(VESTA.1), None, false),
        ] {
            let rows = [
                ("NAVIGATOR_PUBLIC_HOST", public),
                ("CANONICAL_HOST", canonical),
                (NAVIGATOR_ENVIRONMENT, Some("production")),
            ];
            let get = configured(&rows);
            assert_eq!(staging_from(get), Ok(staging));
            assert_eq!(
                sample_matters_from(DeploymentEnvironment::Production, get),
                Ok(staging)
            );
            assert_eq!(
                social_egress_from(get),
                if staging {
                    Err(SocialEgressDenied::Staging)
                } else {
                    Ok(())
                }
            );
        }

        let rows = [
            ("NAVIGATOR_PUBLIC_HOST", Some(NEON.1)),
            ("CANONICAL_HOST", Some(GUIEB_SHOOK.1)),
        ];
        let conflicting_hosts = configured(&rows);
        let flagged = |flag, value| [("NAVIGATOR_PUBLIC_HOST", Some(NEON.0)), (flag, Some(value))];
        for (value, simulated) in [
            ("true", Ok(true)),
            ("false", Err(SampleMattersError::HostTier)),
            ("yes", Err(SampleMattersError::Invalid("yes".into()))),
        ] {
            let rows = flagged(NAVIGATOR_SIMULATED_MATTERS, value);
            let read = sample_matters_from(DeploymentEnvironment::Production, configured(&rows));
            assert_eq!(read, simulated, "{value}");
        }
        for (value, staging) in [
            ("true", Ok(true)),
            ("false", Err(SocialEgressDenied::InvalidConfiguration)),
            ("yes", Err(SocialEgressDenied::InvalidConfiguration)),
        ] {
            let rows = flagged(NAVIGATOR_STAGING, value);
            assert_eq!(staging_from(configured(&rows)), staging, "{value}");
        }
        assert_eq!(
            staging_from(conflicting_hosts),
            Err(SocialEgressDenied::InvalidConfiguration)
        );
        assert_eq!(
            sample_matters_from(DeploymentEnvironment::Production, conflicting_hosts),
            Err(SampleMattersError::HostTier),
        );
    }

    #[test]
    fn resumed_social_gate_rechecks_explicit_staging() {
        use super::{social_egress_from, SocialEgressDenied, SocialEgressGate, NAVIGATOR_STAGING};
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let staging = Arc::new(AtomicBool::new(false));
        let state = staging.clone();
        let gate = SocialEgressGate::new(move || {
            social_egress_from(|key| match key {
                NAVIGATOR_STAGING => Some(state.load(Ordering::SeqCst).to_string()),
                NAVIGATOR_ENVIRONMENT => Some("production".into()),
                NAVIGATOR_SIMULATED_MATTERS => Some("false".into()),
                _ => None,
            })
        });
        assert_eq!(gate.check(), Ok(()));
        staging.store(true, Ordering::SeqCst);
        assert_eq!(gate.check(), Err(SocialEgressDenied::Staging));
    }

    /// Unregistered hosts follow the profile default and allow an explicit override.
    #[test]
    fn sample_matters_defaults_to_the_profile_and_is_overridable() {
        use DeploymentEnvironment::{Dev, Production};

        let cases = [
            // Unconfigured: a dev boot has nothing but fixtures; production
            // has nothing but real files.
            ((Dev, None), Ok(true)),
            ((Dev, Some("")), Ok(true)),
            ((Production, None), Ok(false)),
            ((Production, Some("")), Ok(false)),
            // Explicit overrides on unregistered hosts.
            ((Production, Some("true")), Ok(true)),
            ((Dev, Some("false")), Ok(false)),
            ((Dev, Some("true")), Ok(true)),
            ((Production, Some("false")), Ok(false)),
        ];
        for ((environment, value), expected) in cases {
            assert_eq!(
                sample_matters_from(
                    environment,
                    configured(&[(NAVIGATOR_SIMULATED_MATTERS, value)])
                ),
                expected,
                "{environment:?} with {value:?}"
            );
        }
    }

    /// Every near-miss is refused rather than resolved to the permissive
    /// answer. A `TRUE` that quietly read as "no sample matters" would be
    /// a staging deployment serving an empty portfolio with no banner; a
    /// `yes` that quietly read as "sample" would be production seeding
    /// invented clients beside real ones.
    #[test]
    fn sample_matters_parser_is_exact() {
        for value in ["True", "TRUE", "1", "yes", "on", " true", "true ", "False"] {
            assert_eq!(
                sample_matters_from(
                    DeploymentEnvironment::Production,
                    configured(&[(NAVIGATOR_SIMULATED_MATTERS, Some(value))])
                ),
                Err(SampleMattersError::Invalid(value.to_owned())),
                "`{value}` must not parse"
            );
        }
    }

    #[test]
    fn deployment_environment_parser_is_exact_and_production_safe() {
        let invalid = |value: &str| Err(DeploymentEnvironmentError::Invalid(value.to_owned()));
        let cases = [
            // Unset, empty, and exact `production` all select the
            // production-safe default.
            (None, Ok(DeploymentEnvironment::Production)),
            (Some(""), Ok(DeploymentEnvironment::Production)),
            (Some("production"), Ok(DeploymentEnvironment::Production)),
            // Local Kind uses the exact `dev` profile.
            (Some("dev"), Ok(DeploymentEnvironment::Dev)),
            // `staging` is a deployment-lane name, never an application
            // environment value, so it is now rejected.
            (Some("staging"), invalid("staging")),
            // `test` is the `dev` profile plus the CI harness, not a
            // runtime deployment value.
            (Some("test"), invalid("test")),
            // Case and whitespace variants of every accepted value are
            // rejected — the parser is exact.
            (Some("Dev"), invalid("Dev")),
            (Some("DEV"), invalid("DEV")),
            (Some(" dev"), invalid(" dev")),
            (Some("dev "), invalid("dev ")),
            (Some("Production"), invalid("Production")),
            (Some(" production"), invalid(" production")),
            (Some("development"), invalid("development")),
        ];

        for (raw, expected) in cases {
            let actual = DeploymentEnvironment::from_lookup(|key| {
                assert_eq!(key, NAVIGATOR_ENVIRONMENT);
                raw.map(str::to_owned)
            });
            assert_eq!(actual, expected, "raw value: {raw:?}");
        }
    }

    /// Only explicit production over real matters may write to a provider;
    /// staging's production profile with simulated matters is denied.
    #[test]
    fn social_egress_requires_explicit_production_and_real_matters() {
        use super::{social_egress_from, SocialEgressDenied, SocialEgressGate};

        let cases = [
            ((Some("production"), Some("false")), Ok(())),
            ((Some("production"), None), Ok(())),
            ((Some("production"), Some("")), Ok(())),
            (
                (Some("production"), Some("true")),
                Err(SocialEgressDenied::SimulatedMatters),
            ),
            (
                (Some("dev"), Some("false")),
                Err(SocialEgressDenied::NotProduction),
            ),
            (
                (None, Some("false")),
                Err(SocialEgressDenied::NotProduction),
            ),
            ((Some(""), None), Err(SocialEgressDenied::NotProduction)),
            (
                (Some("staging"), Some("false")),
                Err(SocialEgressDenied::InvalidConfiguration),
            ),
            (
                (Some("production"), Some("TRUE")),
                Err(SocialEgressDenied::InvalidConfiguration),
            ),
        ];
        for ((environment, simulated), expected) in cases {
            let rows = [
                (NAVIGATOR_ENVIRONMENT, environment),
                (NAVIGATOR_SIMULATED_MATTERS, simulated),
            ];
            let lookup = configured(&rows);
            assert_eq!(
                social_egress_from(lookup),
                expected,
                "{environment:?} / {simulated:?}"
            );
        }
        let gate = SocialEgressGate::new(|| Err(SocialEgressDenied::SimulatedMatters));
        assert_eq!(gate.check(), Err(SocialEgressDenied::SimulatedMatters));
        assert_eq!(format!("{gate:?}"), "SocialEgressGate");
    }

    #[test]
    fn deployment_environment_as_str_and_default() {
        assert_eq!(DeploymentEnvironment::Dev.as_str(), "dev");
        assert_eq!(DeploymentEnvironment::Production.as_str(), "production");
        assert_eq!(
            DeploymentEnvironment::default(),
            DeploymentEnvironment::Production
        );
    }
}
