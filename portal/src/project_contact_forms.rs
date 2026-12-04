//! A matter's Contacts tab: Add contact and Edit contact.
//!
//! `POST /app/projects/{code}/contacts/add` finds or creates the Person by email, records their phone and preferred
//! contact method, and references them on the matter for the chosen reason (opposing counsel, the court's clerk, an
//! expert, …). A reference grants nothing on the matter. `POST /app/projects/{code}/contacts/{person}/edit` changes a
//! contact's phone and preferred method. Both return (303) to the tab, with `?flash=` on success and `?error=` when
//! the write is refused.
use axum::{
    extract::{Form, Path, State},
    response::Response,
    Extension,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::admin::not_found_response;
use crate::session::SessionData;

#[derive(Deserialize)]
pub(crate) struct AddContactForm {
    #[serde(default)]
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) email: String,
    #[serde(default)]
    pub(crate) phone: String,
    #[serde(default)]
    pub(crate) reason: String,
    #[serde(default)]
    pub(crate) prefers: String,
}

#[derive(Deserialize)]
pub(crate) struct EditContactForm {
    #[serde(default)]
    pub(crate) phone: String,
    #[serde(default)]
    pub(crate) prefers: String,
}

fn back(code: &str, key: &str, message: &str) -> Response {
    crate::project_billing_forms::back_to_page(
        &format!("/app/projects/{code}/contacts"),
        (key == "flash").then_some(message),
        (key != "flash").then_some(message),
    )
}

/// What the Add contact form asks for, checked before anything is written.
fn check_add(input: &AddContactForm) -> Result<(), &'static str> {
    if input.name.trim().is_empty() {
        return Err("Give the contact a name.");
    }
    let email = input.email.trim();
    if email.is_empty() || !email.contains('@') || email.contains(char::is_whitespace) {
        return Err("Give the contact an email address; Navigator keeps every person by email.");
    }
    if !model::project_references::CONTACT_FORM_REASONS.contains(&input.reason.as_str()) {
        return Err("Choose the contact’s role on this matter.");
    }
    Ok(())
}

/// The phone first: a number that can’t be read refuses the whole write. On Edit the number becomes the person’s
/// primary one (an earlier number stays on their record); on Add it is primary only when they have none.
async fn record_phone(
    application_store: &store::application_store::ApplicationStore,
    person_id: Uuid,
    raw: &str,
    make_primary: bool,
) -> Result<(), &'static str> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(());
    }
    let existing = store::person_phones::list_phones(application_store, person_id)
        .await
        .map_err(|_| "Contacts are unavailable right now.")?;
    store::person_phones::set_phone(
        application_store,
        person_id,
        raw,
        store::person_phones::PhoneLabel::default(),
        make_primary || existing.iter().all(|phone| !phone.is_primary),
    )
    .await
    .map(|_| ())
    .map_err(|error| match error {
        store::person_phones::PhoneError::InvalidNumber(_) => {
            "That phone number can’t be read. Include the area code, for example (702) 555-0100."
        }
        _ => "Contacts are unavailable right now.",
    })
}

/// `POST /app/projects/{code}/contacts/add`
pub(crate) async fn add(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path(code): Path<String>,
    Form(input): Form<AddContactForm>,
) -> Response {
    let Some((project_id, _)) =
        crate::project_tab_forms::admit(&application_store, session, &code).await
    else {
        return not_found_response();
    };
    if let Err(message) = check_add(&input) {
        return back(&code, "error", message);
    }
    let name = input.name.trim();
    let Ok(person) = store::persons::find_or_create(
        &application_store,
        &store::persons::NewPerson::new(name, input.email.trim()),
    )
    .await
    else {
        return back(&code, "error", "Contacts are unavailable right now.");
    };
    if let Err(message) = record_phone(&application_store, person.id, &input.phone, false).await {
        return back(&code, "error", message);
    }
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
        return back(&code, "error", "Contacts are unavailable right now.");
    };
    if store::contact_preferences::set(&pg, person.id, Some(input.prefers.as_str()))
        .await
        .is_err()
    {
        return back(&code, "error", "Contacts are unavailable right now.");
    }
    match store::project_references::reference(
        &application_store,
        project_id,
        store::project_references::Party::person(person.id),
        &input.reason,
    )
    .await
    {
        Ok(_) => back(&code, "flash", &format!("{} added to {code}.", person.name)),
        Err(_) => back(&code, "error", "Contacts are unavailable right now."),
    }
}

/// `POST /app/projects/{code}/contacts/{person}/edit`. Only a person this matter references, or its client, can be
/// edited from its tab.
pub(crate) async fn edit(
    State(application_store): State<store::application_store::ApplicationStore>,
    session: Option<Extension<SessionData>>,
    Path((code, person_id)): Path<(String, Uuid)>,
    Form(input): Form<EditContactForm>,
) -> Response {
    let Some((project_id, _)) =
        crate::project_tab_forms::admit(&application_store, session, &code).await
    else {
        return not_found_response();
    };
    let referenced = store::project_references::is_referenced(
        &application_store,
        project_id,
        store::project_references::Party::person(person_id),
    )
    .await
    .unwrap_or(false);
    let client = store::projects::participations_for_project(&application_store, project_id)
        .await
        .unwrap_or_default()
        .iter()
        .any(|p| {
            p.person_id == person_id
                && store::projects::PARTICIPATION_CLIENT_SIDE.contains(&p.participation.as_str())
        });
    if !referenced && !client {
        return not_found_response();
    }
    if let Err(message) = record_phone(&application_store, person_id, &input.phone, true).await {
        return back(&code, "error", message);
    }
    let Ok(pg) = store::postgres::PostgresDb::application().await else {
        return back(&code, "error", "Contacts are unavailable right now.");
    };
    match store::contact_preferences::set(&pg, person_id, Some(input.prefers.as_str())).await {
        Ok(()) => back(&code, "flash", "Contact saved."),
        Err(_) => back(&code, "error", "Contacts are unavailable right now."),
    }
}

#[cfg(test)]
mod tests {
    use super::{check_add, AddContactForm};

    fn form(name: &str, email: &str, reason: &str) -> AddContactForm {
        AddContactForm {
            name: name.into(),
            email: email.into(),
            phone: String::new(),
            reason: reason.into(),
            prefers: "email".into(),
        }
    }

    #[test]
    fn add_contact_needs_a_name_an_email_and_a_contact_reason() {
        assert!(check_add(&form("Dana Reyes", "dana@example.com", "opposing_counsel")).is_ok());
        assert!(check_add(&form(" ", "dana@example.com", "opposing_counsel")).is_err());
        assert!(check_add(&form("Dana Reyes", "dana", "opposing_counsel")).is_err());
        assert!(check_add(&form(
            "Dana Reyes",
            "dana@example.com",
            "counterparty_officer"
        ))
        .is_err());
        assert!(check_add(&form("Dana Reyes", "dana@example.com", "court")).is_err());
    }
}
