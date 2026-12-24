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
    use super::*;
    use axum::http::StatusCode;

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
        assert!(check_add(&form("Dana Doe", "dana@example.com", "opposing_counsel")).is_ok());
        assert!(check_add(&form(" ", "dana@example.com", "opposing_counsel")).is_err());
        assert!(check_add(&form("Dana Doe", "dana", "opposing_counsel")).is_err());
        assert!(check_add(&form(
            "Dana Doe",
            "dana@example.com",
            "counterparty_officer"
        ))
        .is_err());
        assert!(check_add(&form("Dana Doe", "dana@example.com", "court")).is_err());
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn the_contacts_tab_adds_and_edits_only_people_on_the_lawyers_matter() {
        store::test_support::with_postgres(async {
            use crate::expense_forms::tests::{lawyer_on_matter, location};
            let db = store::application_store::ApplicationStore::uninitialized();
            let (project, session) =
                lawyer_on_matter(&db, "contacts tab", "contacts-lawyer@example.com").await;
            let code = project.code.clone();
            let tab = format!("/app/projects/{code}/contacts");
            let add_form = |phone: &str, reason: &str| {
                Form(AddContactForm {
                    name: " Dana Counsel ".into(),
                    email: "dana-counsel@example.com".into(),
                    phone: phone.into(),
                    reason: reason.into(),
                    prefers: "phone".into(),
                })
            };
            let add_as = |session: Option<SessionData>, phone: &str, reason: &str| {
                add(
                    State(db.clone()),
                    session.map(Extension),
                    Path(code.clone()),
                    add_form(phone, reason),
                )
            };

            assert_eq!(
                add_as(None, "", "opposing_counsel").await.status(),
                StatusCode::NOT_FOUND
            );
            let outsider = {
                let mut outsider = SessionData::fresh("outsider", store::persons::Role::Lawyer);
                outsider.person_id = Some(Uuid::now_v7());
                outsider
            };
            assert_eq!(
                add_as(Some(outsider.clone()), "", "opposing_counsel")
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            assert!(location(&add_as(Some(session.clone()), "", "court").await)
                .starts_with(&format!("{tab}?error=")));
            assert!(location(
                &add_as(Some(session.clone()), "not a phone", "opposing_counsel").await
            )
            .contains("error=That%20phone%20number"));
            let added = add_as(Some(session.clone()), "(702) 555-0100", "opposing_counsel").await;
            assert!(location(&added).starts_with(&format!("{tab}?flash=Dana%20Counsel%20added")));

            let dana = store::persons::find_by_email_ci(&db, "dana-counsel@example.com")
                .await
                .unwrap()
                .unwrap();
            assert!(store::project_references::is_referenced(
                &db,
                project.id,
                store::project_references::Party::person(dana.id)
            )
            .await
            .unwrap());
            let phones = store::person_phones::list_phones(&db, dana.id)
                .await
                .unwrap();
            assert_eq!(phones.len(), 1);
            assert!(phones[0].is_primary);
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            assert_eq!(
                store::contact_preferences::for_people(&pg, &[dana.id])
                    .await
                    .unwrap()
                    .get(&dana.id)
                    .map(String::as_str),
                Some("phone")
            );

            let edit_as = |session: Option<SessionData>, person: Uuid, phone: &str| {
                edit(
                    State(db.clone()),
                    session.map(Extension),
                    Path((code.clone(), person)),
                    Form(EditContactForm {
                        phone: phone.into(),
                        prefers: "email".into(),
                    }),
                )
            };
            assert_eq!(
                edit_as(None, dana.id, "").await.status(),
                StatusCode::NOT_FOUND
            );
            assert_eq!(
                edit_as(Some(session.clone()), Uuid::now_v7(), "")
                    .await
                    .status(),
                StatusCode::NOT_FOUND
            );
            assert!(
                location(&edit_as(Some(session.clone()), dana.id, "12").await)
                    .contains("error=That%20phone%20number")
            );
            let saved = edit_as(Some(session.clone()), dana.id, "702-555-0199").await;
            assert_eq!(location(&saved), format!("{tab}?flash=Contact%20saved."));
            let phones = store::person_phones::list_phones(&db, dana.id)
                .await
                .unwrap();
            assert_eq!(phones.len(), 2);
            assert_eq!(
                phones.iter().filter(|phone| phone.is_primary).count(),
                1,
                "the edited number becomes the one primary"
            );
            assert_eq!(
                store::contact_preferences::for_people(&pg, &[dana.id])
                    .await
                    .unwrap()
                    .get(&dana.id)
                    .map(String::as_str),
                Some("email")
            );
        })
        .await;
    }

    /// Every write behind the Contacts tab reports its own failure, and the
    /// person joins the matter only when all of them succeed.
    #[tokio::test]
    async fn a_contact_joins_the_matter_only_when_every_write_succeeds() {
        use crate::expense_forms::tests::{lawyer_on_matter, location};
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (project, session) =
                lawyer_on_matter(&db, "contact failures", "contact-lawyer@example.com").await;
            let code = project.code.clone();
            let submit = |phone: &str| {
                let mut contact = form("Sample Contact", "contact@example.com", "opposing_counsel");
                contact.phone = phone.into();
                add(
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Path(code.clone()),
                    Form(contact),
                )
            };
            for table in [
                "person",
                "person_phone",
                "person_contact_preference",
                "project_reference",
            ] {
                store::test_support::refuse_writes(&pg, table).await;
                let refused = submit("(702) 555-0100").await;
                store::test_support::accept_writes(&pg, table).await;
                assert!(location(&refused).contains("error=Contacts%20are%20unavailable"));
            }
            assert!(location(&submit("").await).contains("flash="));
            let contact = store::persons::find_by_email_ci(&db, "contact@example.com")
                .await
                .unwrap()
                .unwrap();
            store::test_support::refuse_writes(&pg, "person_contact_preference").await;
            let refused = edit(
                State(db.clone()),
                Some(Extension(session.clone())),
                Path((code.clone(), contact.id)),
                Form(EditContactForm {
                    phone: String::new(),
                    prefers: "phone".into(),
                }),
            )
            .await;
            store::test_support::accept_writes(&pg, "person_contact_preference").await;
            assert!(location(&refused).contains("error=Contacts%20are%20unavailable"));
            let prefers = store::contact_preferences::for_people(&pg, &[contact.id])
                .await
                .unwrap();
            assert_eq!(prefers.get(&contact.id).map(String::as_str), Some("email"));
        })
        .await;
    }

    /// A preference the store cannot keep is reported on the tab.
    #[tokio::test]
    async fn a_lost_store_reports_contacts_unavailable() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            use crate::expense_forms::tests::{lawyer_on_matter, location};
            let (project, session) =
                lawyer_on_matter(&db, "Contacted matter", "contact-lawyer@example.test").await;
            let new = store::persons::NewPerson::new("Sample Client", "edited@example.test");
            let client = store::persons::create(&db, &new).await.unwrap().id;
            store::projects::add_participation(&db, project.id, client, "client")
                .await
                .unwrap();
            let create = || {
                add(
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Path(project.code.clone()),
                    Form(form(
                        "Sample Contact",
                        "added@example.test",
                        "opposing_counsel",
                    )),
                )
            };
            let change = || {
                let input = EditContactForm {
                    phone: String::new(),
                    prefers: "email".into(),
                };
                edit(
                    State(db.clone()),
                    Some(Extension(session.clone())),
                    Path((project.code.clone(), client)),
                    Form(input),
                )
            };
            for table in ["person_contact_preference", "project_reference"] {
                store::test_support::hide_table(&pg, table).await;
                let refused = create().await;
                store::test_support::restore_table(&pg, table).await;
                assert!(location(&refused).contains("error="));
            }
            store::test_support::hide_table(&pg, "person_contact_preference").await;
            let refused = change().await;
            store::test_support::restore_table(&pg, "person_contact_preference").await;
            assert!(location(&refused).contains("error="));
            for adding in [true, false] {
                let answers = store::faulty_postgres::answers_as_the_pool_closes(&pg, &|| {
                    Box::pin(async {
                        let answer = if adding {
                            create().await
                        } else {
                            change().await
                        };
                        let to = answer.headers().get("location");
                        to.is_some_and(|to| to.to_str().unwrap().contains("error="))
                    })
                })
                .await;
                assert!(answers.contains(&true));
            }
            assert!(location(&change().await).contains("flash="));
        })
        .await;
    }
}
