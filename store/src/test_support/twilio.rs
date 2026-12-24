//! Seed a registered receiving number and its Firm-owned credential.

use crate::application_store::ApplicationStore;
use crate::brand_phone_numbers::{self, ChannelKinds, NewBrandPhoneNumber};
use crate::postgres::PostgresDb;
use uuid::Uuid;

/// An independent signing credential for a synthetic receiving number.
#[must_use]
pub fn auth_token() -> String {
    Uuid::new_v4().simple().to_string()
}

/// Seal `token` as `firm_id`'s Twilio auth token, register `number` for
/// `brand_key` over it, and return the secret ref the registration pins.
///
/// # Panics
///
/// The synthetic Firm must have an Admin DRI, and its test stores must accept the binding.
pub async fn register_number(
    db: &ApplicationStore,
    pg: &PostgresDb,
    firm_id: Uuid,
    brand_key: &str,
    number: &str,
    token: &str,
) -> Uuid {
    // The secret store admits only the Firm's Admin DRI, so the seed acts
    // as the Firm's seeded administrator rather than minting a synthetic
    // person no membership row would admit.
    let dri = crate::firms::memberships_for_firm(db, firm_id)
        .await
        .expect("seed reads the Firm's memberships")
        .into_iter()
        .find(|row| row.is_dri && row.membership == crate::firms::FirmMembership::Admin)
        .expect("seed firm has an Admin DRI to authorize the secret put");
    let secret_ref = crate::firm_secrets::put_twilio_auth_token(
        db,
        crate::firm_secrets::SecretPutRequest {
            actor_role: crate::persons::Role::Admin,
            actor_person_id: Some(dri.person_id),
            firm_id,
            provider: crate::firm_secrets::IntegrationProvider::Twilio,
            kind: crate::firm_secrets::IntegrationSecretKind::TwilioAuthToken,
            value: token,
        },
        &cloud::FakeKms::new("spine-test"),
    )
    .await
    .expect("seed stores the number's token");
    brand_phone_numbers::put(
        pg,
        &NewBrandPhoneNumber {
            number_e164: number.into(),
            brand_key: brand_key.into(),
            twilio_account_sid: format!("AC{}", Uuid::now_v7().simple()),
            auth_token_secret_ref: secret_ref,
            channel_kinds: ChannelKinds::Both,
        },
    )
    .await
    .unwrap();
    secret_ref
}
