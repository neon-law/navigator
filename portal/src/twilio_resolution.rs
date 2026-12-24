//! The Twilio webhook resolution spine.
//!
//! Every Twilio event — an inbound text, its delivery callback, and a voice
//! call's status — takes the same spine: look the key number up in
//! the Firm's PostgreSQL registry, verify `X-Twilio-Signature` with that
//! number's own KMS-backed credential over the canonical URL rebuilt from
//! the deployment host, then resolve the registered Brand to its Firm.
//! Everything left of a verified signature fails closed: an unknown number
//! is refused before any Brand is considered, an unresolvable credential
//! never falls back to a shared token, and the signed URL never comes from
//! the request line.
//!
//! Per-number credentials are Firm integration secrets: the registry row's
//! `auth_token_secret_ref` names one sealed `twilio_auth_token` version,
//! and the spine refuses a registration whose secret belongs to a different
//! Firm than the Brand's — torn configuration, not a fallback opportunity.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use thiserror::Error;

/// Which webhook lane a request arrived on. The lane chooses the path
/// Twilio signs and the registry lanes the number must be registered for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// `POST /webhook/twilio/sms` — an inbound text.
    SmsIngest,
    /// `POST /webhook/twilio/status` — an outbound text's delivery event.
    SmsStatus,
    /// `POST /webhook/twilio/voice/status` — a call's status event.
    VoiceStatus,
}

impl Lane {
    /// The path Twilio was told to call, which is the path it signs.
    #[must_use]
    pub const fn signed_path(self) -> &'static str {
        match self {
            Self::SmsIngest => crate::twilio_sms::SMS_WEBHOOK_PATH,
            Self::SmsStatus => crate::twilio_sms::SMS_STATUS_PATH,
            Self::VoiceStatus => crate::twilio_voice::VOICE_STATUS_PATH,
        }
    }

    /// The registry lane the registered number must carry.
    #[must_use]
    pub const fn kinds(self) -> store::brand_phone_numbers::ChannelKinds {
        match self {
            Self::SmsIngest | Self::SmsStatus => store::brand_phone_numbers::ChannelKinds::Sms,
            Self::VoiceStatus => store::brand_phone_numbers::ChannelKinds::Voice,
        }
    }
}

/// Why the spine refused a request. Anything before a verified signature is
/// fail-closed; [`ResolutionError::status`] maps each to the answer Twilio sees.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ResolutionError {
    /// The registry is configured but the lookup failed — a store outage,
    /// not an unknown number.
    #[error("the receiving-number registry lookup failed")]
    RegistryLookup,
    /// No PostgreSQL registry is configured, so the deployment has no
    /// Twilio receiving numbers at all.
    #[error("no receiving-number registry is configured")]
    RegistryUnavailable,
    #[error("{0} is not a registered receiving number")]
    UnknownNumber(String),
    #[error("the registered number does not carry this lane")]
    LaneNotServed,
    /// The referenced secret is missing, revoked, or not a Twilio auth
    /// token. Redeliveries give the operator time to repair the
    /// registration; nothing is ingested unauthenticated in the meantime.
    #[error("the registered number's credential is missing, revoked, or the wrong kind")]
    CredentialUnavailable,
    #[error("the registered number's credential belongs to another Firm")]
    TornRegistration,
    #[error("the registered Brand has no owning Firm")]
    NoOwningFirm,
    #[error("the deployment names no public host to rebuild the signed URL from")]
    MissingPublicHost,
    #[error("the signature is missing or does not verify")]
    BadSignature,
}

impl ResolutionError {
    /// The answer Twilio sees. Configuration faults are 503 so Twilio
    /// redelivers while the registration is repaired; an unknown number or
    /// a lane the number does not carry is 404, the same answer an
    /// unconfigured deployment gives; a bad signature stays 401.
    #[must_use]
    pub const fn status(&self) -> StatusCode {
        match self {
            Self::UnknownNumber(_) | Self::LaneNotServed => StatusCode::NOT_FOUND,
            Self::BadSignature => StatusCode::UNAUTHORIZED,
            Self::RegistryLookup
            | Self::RegistryUnavailable
            | Self::CredentialUnavailable
            | Self::TornRegistration
            | Self::NoOwningFirm
            | Self::MissingPublicHost => StatusCode::SERVICE_UNAVAILABLE,
        }
    }
}

impl IntoResponse for ResolutionError {
    fn into_response(self) -> Response {
        self.status().into_response()
    }
}

/// A verified Twilio event: the registration it arrived for and the Firm
/// that Brand belongs to. Downstream steps ingest from here — never from
/// the request's host or a deployment-wide credential.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTwilioWebhook {
    pub registration: store::brand_phone_numbers::BrandPhoneNumber,
    pub firm_id: uuid::Uuid,
}

/// The stores and KMS one spine resolves against. Handlers hold these in
/// [`crate::AppState`]; tests hand out the same seams.
pub struct Spine<'a> {
    pub registry: &'a store::postgres::PostgresDb,
    pub application_store: &'a store::application_store::ApplicationStore,
    pub kms: &'a dyn cloud::RuntimeKms,
}

impl Spine<'_> {
    /// Run the spine for one request.
    ///
    /// `key_number` is the number the lane keys on — the callee `To` for an
    /// inbound text, the Firm's own sending number for its status callbacks.
    /// `params` is the parsed form body in arrival order (the check sorts
    /// its own copy). `host_lookup` is the deployment-host seam —
    /// `std::env::var` in production — so tests rebuild canonical URLs
    /// without touching the process environment.
    pub async fn resolve(
        &self,
        lane: Lane,
        host_lookup: impl Fn(&str) -> Option<String>,
        key_number: &str,
        params: &[(String, String)],
        provided_signature: Option<&str>,
    ) -> Result<ResolvedTwilioWebhook, ResolutionError> {
        self.resolve_at(
            lane,
            host_lookup,
            key_number,
            params,
            provided_signature,
            lane.signed_path(),
        )
        .await
    }

    pub(crate) async fn resolve_at(
        &self,
        lane: Lane,
        host_lookup: impl Fn(&str) -> Option<String>,
        key_number: &str,
        params: &[(String, String)],
        provided_signature: Option<&str>,
        signed_path: &str,
    ) -> Result<ResolvedTwilioWebhook, ResolutionError> {
        // 1. Registry lookup. Fail closed on anything unregistered: brand
        //    inference from the request host is exactly what the spine
        //    exists to make impossible.
        let registration = store::brand_phone_numbers::find_by_number(self.registry, key_number)
            .await
            .map_err(|_| ResolutionError::RegistryLookup)?
            .ok_or_else(|| ResolutionError::UnknownNumber(key_number.to_string()))?;
        if !registration.channel_kinds.serves(lane.kinds()) {
            return Err(ResolutionError::LaneNotServed);
        }
        // 2. The number's own credential. A missing, revoked, or wrong-kind
        //    secret stops here — never a shared token.
        let (auth_token, secret_firm) = store::firm_secrets::resolve_twilio_auth_token_by_ref(
            self.application_store,
            registration.auth_token_secret_ref,
            self.kms,
        )
        .await
        .map_err(|_| ResolutionError::CredentialUnavailable)?;
        // 3. The canonical URL Twilio signed, rebuilt from the deployment host.
        let host = canonical_host(&host_lookup).ok_or(ResolutionError::MissingPublicHost)?;
        let webhook_url = format!("https://{host}{signed_path}");
        // 4. Constant-time verification with that number's token.
        let provided = provided_signature.ok_or(ResolutionError::BadSignature)?;
        if !crate::twilio_sms::verify_signature(
            auth_token
                .validated_twilio_token()
                .map_err(|_| ResolutionError::CredentialUnavailable)?,
            &webhook_url,
            params,
            provided,
        ) {
            return Err(ResolutionError::BadSignature);
        }
        // 5. Brand → Firm; a registration straddling Firms is torn config.
        let firm_id =
            store::firms::firm_id_for_brand_key(self.application_store, &registration.brand_key)
                .await
                .map_err(|_| ResolutionError::NoOwningFirm)?
                .ok_or(ResolutionError::NoOwningFirm)?;
        if firm_id != secret_firm {
            return Err(ResolutionError::TornRegistration);
        }
        Ok(ResolvedTwilioWebhook {
            registration,
            firm_id,
        })
    }
}

/// The deployment's public host: `NAVIGATOR_PUBLIC_HOST`, or the
/// `CANONICAL_HOST` a GKE pod receives instead — `ops ship` rewrites every
/// literal `NAVIGATOR_PUBLIC_HOST` in the manifest, env names included, so
/// no pod env can carry the first name.
pub(crate) fn canonical_host(host_lookup: &impl Fn(&str) -> Option<String>) -> Option<String> {
    let host = host_lookup("NAVIGATOR_PUBLIC_HOST")
        .or_else(|| host_lookup("CANONICAL_HOST"))?
        .trim()
        .to_string();
    if host.is_empty() {
        return None;
    }
    let host = host
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/');
    if host.is_empty() {
        None
    } else {
        Some(host.to_string())
    }
}

#[cfg(test)]
pub(crate) async fn registry_state(
    db: &store::application_store::ApplicationStore,
    pg: &store::postgres::PostgresDb,
    brand: &str,
    number: &str,
    token: &str,
    host: &str,
) -> (crate::AppState, uuid::Uuid) {
    let (firm, _) = store::test_support::seed_firm_with_new_brand(db, brand).await;
    store::test_support::twilio::register_number(db, pg, firm, brand, number, token).await;
    let mut state = crate::test_support::app_state(db.clone()).await;
    state.canonical_host = crate::CanonicalHost::new(Some(host.to_string()));
    state.twilio_registry = Some(std::sync::Arc::new(pg.clone()));
    state.runtime_kms = std::sync::Arc::new(cloud::FakeKms::new("spine-test"));
    (state, firm)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cloud::FakeKms;

    fn host_lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        move |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    #[test]
    fn the_canonical_host_comes_from_the_deployment_not_the_request() {
        assert_eq!(
            canonical_host(&host_lookup(&[(
                "NAVIGATOR_PUBLIC_HOST",
                "www.example.com"
            )])),
            Some("www.example.com".into())
        );
        // A GKE pod receives the row's public host as CANONICAL_HOST only.
        assert_eq!(
            canonical_host(&host_lookup(&[(
                "CANONICAL_HOST",
                "https://staging.example.com/"
            )])),
            Some("staging.example.com".into())
        );
        assert_eq!(canonical_host(&host_lookup(&[])), None);
        assert_eq!(
            canonical_host(&host_lookup(&[("NAVIGATOR_PUBLIC_HOST", "  ")])),
            None
        );
    }

    #[test]
    fn each_lane_signs_its_own_path_and_demands_its_own_lane() {
        assert_eq!(Lane::SmsIngest.signed_path(), "/webhook/twilio/sms");
        assert_eq!(Lane::SmsStatus.signed_path(), "/webhook/twilio/status");
        assert_eq!(
            Lane::VoiceStatus.signed_path(),
            "/webhook/twilio/voice/status"
        );
        assert_eq!(
            Lane::SmsIngest.kinds(),
            store::brand_phone_numbers::ChannelKinds::Sms
        );
        assert_eq!(
            Lane::VoiceStatus.kinds(),
            store::brand_phone_numbers::ChannelKinds::Voice
        );
    }

    #[test]
    fn refusals_map_to_the_answers_twilio_sees() {
        assert_eq!(
            ResolutionError::UnknownNumber("+15550009999".into()).status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ResolutionError::LaneNotServed.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            ResolutionError::BadSignature.status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            ResolutionError::CredentialUnavailable.status(),
            StatusCode::SERVICE_UNAVAILABLE,
            "a config fault must be retried, not answered as a bad request"
        );
    }

    #[tokio::test]
    async fn two_numbers_in_one_firm_keep_independent_credentials() {
        store::test_support::with_required_postgres(async {
            let first_token = store::test_support::twilio::auth_token();
            let second_token = store::test_support::twilio::auth_token();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let db = store::application_store::ApplicationStore::uninitialized();
            let firm = store::test_support::seed_firm_with_new_brand(&db, "neon")
                .await
                .0;
            let first = store::test_support::twilio::register_number(
                &db,
                &pg,
                firm,
                "neon",
                "+15551230011",
                &first_token,
            )
            .await;
            let second = store::test_support::twilio::register_number(
                &db,
                &pg,
                firm,
                "neon",
                "+15551230012",
                &second_token,
            )
            .await;
            assert_ne!(first, second);
            let kms = FakeKms::new("spine-test");
            let spine = Spine {
                registry: &pg,
                application_store: &db,
                kms: &kms,
            };
            for (number, token) in [
                ("+15551230011", &first_token),
                ("+15551230012", &second_token),
            ] {
                let fields = vec![
                    ("From".into(), "+15555550100".into()),
                    ("MessageSid".into(), "synthetic-independent-number".into()),
                    ("To".into(), number.into()),
                ];
                let signature = crate::twilio_sms::twilio_signature(
                    token,
                    "https://www.example.com/webhook/twilio/sms",
                    &fields,
                );
                let resolved = spine
                    .resolve(
                        Lane::SmsIngest,
                        host_lookup(&[("NAVIGATOR_PUBLIC_HOST", "www.example.com")]),
                        number,
                        &fields,
                        Some(&signature),
                    )
                    .await
                    .expect("adding another number must preserve this number's token");
                assert_eq!(resolved.firm_id, firm);
                assert_eq!(resolved.registration.number_e164, number);
            }
            // A number registered for texts alone answers no voice callback.
            sqlx::query("UPDATE brand_phone_number SET channel_kinds='sms' WHERE number_e164=$1")
                .bind("+15551230011")
                .execute(pg.pool())
                .await
                .unwrap();
            let refused = spine
                .resolve(
                    Lane::VoiceStatus,
                    host_lookup(&[("NAVIGATOR_PUBLIC_HOST", "www.example.com")]),
                    "+15551230011",
                    &[],
                    None,
                )
                .await;
            assert!(matches!(refused, Err(ResolutionError::LaneNotServed)));
        })
        .await;
    }

    /// Two Brands share one deployment, each number with its own token: a
    /// request signed with the other number's credential verifies against
    /// nothing. The tokens are real Firm secrets through the FakeKms, and
    /// the registry is the PostgreSQL table the spine reads.
    #[tokio::test]
    async fn a_cross_signed_request_is_rejected_and_the_own_token_verifies() {
        store::test_support::with_required_postgres(async {
            let neon_token = store::test_support::twilio::auth_token();
            let vesta_token = store::test_support::twilio::auth_token();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let db = store::application_store::ApplicationStore::uninitialized();
            // The same key version the harness sealed the tokens under.
            let kms = FakeKms::new("spine-test");
            let neon_firm = store::test_support::seed_firm_with_new_brand(&db, "neon")
                .await
                .0;
            let vesta_firm = store::test_support::seed_firm_with_new_brand(&db, "vesta")
                .await
                .0;
            let neon_number = "+15551230001";
            let vesta_number = "+15551230002";

            let neon_ref = store::test_support::twilio::register_number(
                &db,
                &pg,
                neon_firm,
                "neon",
                neon_number,
                &neon_token,
            )
            .await;
            let vesta_ref = store::test_support::twilio::register_number(
                &db,
                &pg,
                vesta_firm,
                "vesta",
                vesta_number,
                &vesta_token,
            )
            .await;
            assert_ne!(neon_ref, vesta_ref, "each number resolves its own secret");

            let spine = Spine {
                registry: &pg,
                application_store: &db,
                kms: &kms,
            };
            let signed = |token: &str, number: &str| {
                let fields = vec![
                    ("From".to_string(), "+15555550100".to_string()),
                    ("MessageSid".to_string(), "SM1".to_string()),
                    ("To".to_string(), number.to_string()),
                ];
                crate::twilio_sms::twilio_signature(
                    token,
                    &format!("https://www.example.com{}", Lane::SmsIngest.signed_path()),
                    &fields,
                )
            };
            let fields: Vec<(String, String)> = vec![
                ("From".into(), "+15555550100".into()),
                ("MessageSid".into(), "SM1".into()),
                ("To".into(), vesta_number.into()),
            ];

            let cross = spine
                .resolve(
                    Lane::SmsIngest,
                    host_lookup(&[("NAVIGATOR_PUBLIC_HOST", "www.example.com")]),
                    vesta_number,
                    &fields,
                    Some(&signed(&neon_token, vesta_number)),
                )
                .await
                .unwrap_err();
            assert_eq!(
                cross,
                ResolutionError::BadSignature,
                "neon's token must not verify vesta's traffic"
            );

            let own = spine
                .resolve(
                    Lane::SmsIngest,
                    host_lookup(&[("NAVIGATOR_PUBLIC_HOST", "www.example.com")]),
                    vesta_number,
                    &fields,
                    Some(&signed(&vesta_token, vesta_number)),
                )
                .await
                .expect("the number's own token verifies");
            assert_eq!(own.firm_id, vesta_firm);
            assert_eq!(own.registration.brand_key, "vesta");
            assert_eq!(own.registration.number_e164, vesta_number);

            let unknown = spine
                .resolve(
                    Lane::SmsIngest,
                    host_lookup(&[("NAVIGATOR_PUBLIC_HOST", "www.example.com")]),
                    "+15551239999",
                    &fields,
                    Some(&signed(&vesta_token, vesta_number)),
                )
                .await
                .unwrap_err();
            assert_eq!(
                unknown,
                ResolutionError::UnknownNumber("+15551239999".into())
            );
        })
        .await;
    }

    /// A registry that cannot be read is an outage, and a number whose Brand
    /// moved to another Firm than its credential is refused.
    #[tokio::test]
    async fn an_unread_registry_or_a_number_straddling_firms_is_refused() {
        store::test_support::with_required_postgres(async {
            use store::test_support::{hide_table, restore_table, seed_firm_with_new_brand};
            let secret = store::test_support::twilio::auth_token();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm, _) = seed_firm_with_new_brand(&db, "sample-torn").await;
            let (other, _) = seed_firm_with_new_brand(&db, "sample-other").await;
            let number = "+15551230021";
            store::test_support::twilio::register_number(
                &db,
                &pg,
                firm,
                "sample-torn",
                number,
                &secret,
            )
            .await;
            let kms = FakeKms::new("spine-test");
            let spine = Spine {
                registry: &pg,
                application_store: &db,
                kms: &kms,
            };
            let fields = vec![("To".to_string(), number.to_string())];
            let host = "www.example.com";
            let url = format!("https://{host}{}", Lane::SmsIngest.signed_path());
            let signature = crate::twilio_sms::twilio_signature(&secret, &url, &fields);
            let resolve = || {
                let pairs = host_lookup(&[("NAVIGATOR_PUBLIC_HOST", host)]);
                spine.resolve(Lane::SmsIngest, pairs, number, &fields, Some(&signature))
            };
            assert_eq!(resolve().await.unwrap().firm_id, firm);
            hide_table(&pg, "brand_phone_number").await;
            let unread = resolve().await;
            restore_table(&pg, "brand_phone_number").await;
            assert!(matches!(unread, Err(ResolutionError::RegistryLookup)));
            sqlx::query("UPDATE firm_brand SET firm_id=$1 WHERE brand_key='sample-torn'")
                .bind(other)
                .execute(pg.pool())
                .await
                .unwrap();
            assert!(matches!(
                resolve().await,
                Err(ResolutionError::TornRegistration)
            ));
        })
        .await;
    }
}
