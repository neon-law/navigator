//! Web adapter for the People command boundary.
//!
//! The DTOs, validation, and the create/update/delete writes live in
//! `store::people_commands` so `web`, `cli`, and `mcp` share one command
//! boundary without duplicating persistence. This module re-exports that
//! surface for the JSON `/app/api/people*` routes and the browser lawyer forms.
//!
//! `send_welcome` — the one command that needs the mailer — lives in
//! `workflows::email::welcome` and is re-exported here. It moved down a
//! crate so the `send_welcome_email` MCP tool can reach the same
//! command: `portal` depends on `mcp`, so a command defined here was one
//! the agent door structurally could not call, and it grew its own path
//! instead (ENG-317).

pub use store::people_commands::{
    create_person, delete_person, parse_role, CreatePersonCommand, PeopleCommandError,
    UpdateContext, UpdatePersonCommand,
};
pub use workflows::email::welcome::send_welcome;

/// Update the canonical Person, then reconcile identity on its existing Stripe Customers.
pub async fn update_person(
    db: &store::application_store::ApplicationStore,
    id: uuid::Uuid,
    input: &UpdatePersonCommand,
    ctx: &UpdateContext<'_>,
) -> Result<store::persons::Person, PeopleCommandError> {
    update_person_with_email_attestation(db, id, input, ctx, false).await
}

/// Record a verified correction and reconcile its existing linked Customers.
pub(crate) async fn update_person_with_email_attestation(
    db: &store::application_store::ApplicationStore,
    id: uuid::Uuid,
    input: &UpdatePersonCommand,
    ctx: &UpdateContext<'_>,
    attest_primary_email: bool,
) -> Result<store::persons::Person, PeopleCommandError> {
    let person = store::people_commands::update_person_with_email_attestation(
        db,
        id,
        input,
        ctx,
        attest_primary_email,
    )
    .await?;
    if input.name.is_some() || input.email.is_some() {
        crate::stripe_customers_api::sync_linked(db, person.id).await;
    }
    Ok(person)
}

#[cfg(test)]
mod tests {}
