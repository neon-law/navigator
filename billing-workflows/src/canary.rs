//! Simulated contact resolution and its operations confirmation.

use billing::BillingProvider;

use serde::{Deserialize, Serialize};
#[cfg(test)]
use workflows::billing_canary::notify_recipient;

use workflows::billing_canary::CanaryProviderError;
pub use workflows::billing_canary::CanaryReport;

use workflows::OutboundEmail;

/// Request body for `BillingCanary::run`. Empty — the trigger only starts
/// the workflow — but kept as a struct so fields can be threaded later
/// without changing the handler signature.
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct RunRequest {}

/// Resolve the stable canary contact twice and confirm the same id comes
/// back. Provider-agnostic so it unit-tests against the stub.
pub async fn run_canary(
    provider: &dyn BillingProvider,
) -> Result<CanaryReport, billing::BillingError> {
    struct Borrowed<'a>(&'a dyn BillingProvider);
    #[async_trait::async_trait]
    impl workflows::billing_canary::BillingCanaryProvider for Borrowed<'_> {
        async fn ensure_contact(
            &self,
            request: &billing::ContactRequest,
        ) -> Result<billing::ContactId, CanaryProviderError> {
            self.0
                .ensure_contact(request)
                .await
                .map_err(|_| CanaryProviderError)
        }
    }
    workflows::billing_canary::run_canary(&Borrowed(provider))
        .await
        .map_err(|_| billing::BillingError::Provider("canary contact resolve failed".into()))
}

/// Build the plain-text confirmation email for a completed canary run.
/// Pure — exposed for unit-testing the rendered subject/body.
#[must_use]
pub fn build_confirmation(report: &CanaryReport, recipient: &str) -> OutboundEmail {
    workflows::billing_canary::build_confirmation(report, recipient)
}

#[cfg(test)]
mod tests {
    use super::{build_confirmation, notify_recipient, run_canary, CanaryReport};
    use billing::StubBillingProvider;

    #[tokio::test]
    async fn canary_resolves_idempotently_against_the_stub() {
        let stub = StubBillingProvider::new();
        let report = run_canary(&stub).await.expect("stub never errors");
        assert!(report.idempotent, "two resolves return the same id");
        assert!(
            report.contact_id.starts_with("stub-contact-"),
            "real provider id shape: {}",
            report.contact_id
        );
        // The canary resolved the contact exactly twice.
        assert_eq!(stub.contact_calls().len(), 2);
        let refused = run_canary(&billing::DisabledBillingProvider)
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("canary contact resolve"),
            "{refused}"
        );
    }

    #[test]
    fn confirmation_email_carries_status_and_contact_id() {
        let report = CanaryReport {
            contact_id: "c-123".into(),
            idempotent: true,
        };
        let email = build_confirmation(&report, "ops@example.com");
        assert_eq!(email.to, "ops@example.com");
        assert!(email.subject.contains("OK"), "subject: {}", email.subject);
        assert!(email.subject.contains("c-123"));
        assert!(email.body.contains("Idempotent"));
    }

    #[test]
    fn notify_recipient_defaults_then_honors_env() {
        assert_eq!(notify_recipient(|_| None), "nick@neonlaw.com");
        assert_eq!(
            notify_recipient(|_| Some(String::new())),
            "nick@neonlaw.com"
        );
        assert_eq!(
            notify_recipient(
                |k| (k == "BILLING_CANARY_NOTIFY_EMAIL").then(|| "ops@example.com".to_string())
            ),
            "ops@example.com"
        );
    }
}
