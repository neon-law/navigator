//! Resolve Counsel from the authenticated Person and the request's Firm and Brand.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use model::counsel::{
    CounselBlock, CounselIdentity, CounselOffice, CredentialEdit, CredentialStatus,
};
use store::application_store::ApplicationStore;
use store::firm_capability::FirmCapability;
use store::jurisdictions::{Jurisdiction, JURISDICTION_TYPE_STATE};
use store::persons::Role;
use uuid::Uuid;

use crate::api::{ApiError, LawyerSession};
use crate::session::{SessionData, SessionSource};

pub(crate) async fn identity(
    State(store): State<ApplicationStore>,
    LawyerSession(session): LawyerSession,
) -> Result<Json<CounselIdentity>, ApiError> {
    Ok(Json(resolve_identity(&store, &session).await?))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct BookingLinkEdit {
    url: String,
}

pub(crate) async fn set_booking_link(
    State(store): State<ApplicationStore>,
    LawyerSession(session): LawyerSession,
    Json(input): Json<BookingLinkEdit>,
) -> Result<StatusCode, ApiError> {
    let identity = resolve_identity(&store, &session).await?;
    let url = input.url.trim();
    if !url.is_empty() && !model::projects::is_valid_resource_url(url) {
        return Err(ApiError::MalformedBody(
            model::projects::RESOURCE_URL_INVALID.into(),
        ));
    }
    if !store::persons::set_booking_url(identity.person_id, (!url.is_empty()).then_some(url))
        .await?
    {
        return Err(ApiError::Forbidden);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn block(
    State(store): State<ApplicationStore>,
    LawyerSession(session): LawyerSession,
    Path(state): Path<String>,
) -> Result<Json<CounselBlock>, ApiError> {
    let identity = resolve_identity(&store, &session).await?;
    let jurisdiction = jurisdiction(&store, &state).await?;
    let admission = store::credentials::find_by_person_and_jurisdiction(
        &store,
        identity.person_id,
        jurisdiction.id,
    )
    .await
    .map_err(storage_error)?
    .map(|row| CredentialEdit {
        number: row.license_number,
        status: CredentialStatus::parse(&row.status).unwrap_or(CredentialStatus::Unknown),
        license_url: row.license_url,
    });
    let office = views::brand::firm_office_for(&jurisdiction.code).map(|choice| CounselOffice {
        state: choice.office.state.to_owned(),
        address: choice.office.address_lines(),
        phone: views::brand::firm_phone().to_owned(),
        fallback: choice.fallback,
    });
    Ok(Json(CounselBlock {
        identity,
        jurisdiction: jurisdiction.name,
        admission,
        office,
    }))
}

pub(crate) async fn edit(
    State(store): State<ApplicationStore>,
    LawyerSession(session): LawyerSession,
    Path((person_id, state)): Path<(Uuid, String)>,
    Json(mut input): Json<CredentialEdit>,
) -> Result<StatusCode, ApiError> {
    let actor = interactive_person(&session)?;
    let target = store::persons::find_by_id(&store, person_id)
        .await?
        .filter(|person| person.role.is_lawyer_tier())
        .ok_or(ApiError::NotFound)?;
    if actor != person_id && session.role != Role::Owner {
        if !session.role.is_admin_tier() || target.role == Role::Owner {
            return Err(ApiError::NotFound);
        }
        let firm_id = host_firm(&store).await?;
        let allowed = FirmCapability::ManageCredentials
            .resolve(&store, session.role, Some(actor), firm_id)
            .await
            .map_err(storage_error)?;
        let target_is_member = store::firms::membership_for_person(&store, person_id, firm_id)
            .await
            .map_err(storage_error)?
            .is_some();
        if !allowed.is_allowed() || !target_is_member {
            return Err(ApiError::NotFound);
        }
    }

    input.number = input.number.trim().to_owned();
    if input.number.is_empty() || input.number.chars().any(char::is_control) {
        return Err(ApiError::MalformedBody(
            "supply a bar number on one line".into(),
        ));
    }
    if let Some(url) = &input.license_url {
        let url = url::Url::parse(url).ok().filter(|url| {
            url.scheme() == "https"
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        });
        input.license_url = Some(
            url.ok_or_else(|| ApiError::MalformedBody("supply an HTTPS license URL".into()))?
                .to_string(),
        );
    }
    let jurisdiction = jurisdiction(&store, &state).await?;
    store::credentials::upsert(person_id, jurisdiction.id, &input)
        .await
        .map_err(storage_error)?;
    Ok(StatusCode::NO_CONTENT)
}

fn interactive_person(session: &SessionData) -> Result<Uuid, ApiError> {
    if session.source == SessionSource::Ci || session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    session.person_id.ok_or(ApiError::Unauthenticated)
}

async fn resolve_identity(
    store: &ApplicationStore,
    session: &SessionData,
) -> Result<CounselIdentity, ApiError> {
    let person_id = interactive_person(session)?;
    let person = store::persons::find_by_id(store, person_id)
        .await?
        .filter(|person| person.role.is_lawyer_tier())
        .ok_or(ApiError::Forbidden)?;
    let firm_id = host_firm(store).await?;
    if person.role != Role::Owner
        && store::firms::membership_for_person(store, person_id, firm_id)
            .await
            .map_err(storage_error)?
            .is_none_or(|row| row.membership == store::firms::FirmMembership::Clerk)
    {
        return Err(ApiError::Forbidden);
    }
    let firm = store::firms::find_by_id(store, firm_id)
        .await
        .map_err(storage_error)?
        .ok_or(ApiError::NotFound)?;
    let name = if let Some(entity_id) = firm.entity_id {
        store::entities::find_by_id(store, entity_id)
            .await
            .map_err(storage_error)?
            .map_or(firm.name, |entity| entity.name)
    } else {
        firm.name
    };
    Ok(CounselIdentity {
        person_id,
        name: person.name,
        email: person.email,
        attorney_email: person.attorney_email,
        firm: name,
        booking_url: store::persons::booking_url(person_id).await?,
        brand: views::brand::brand_key().as_str().to_owned(),
    })
}

async fn host_firm(store: &ApplicationStore) -> Result<Uuid, ApiError> {
    store::firms::firm_id_for_brand_key(store, views::brand::brand_key().as_str())
        .await
        .map_err(storage_error)?
        .ok_or(ApiError::NotFound)
}

async fn jurisdiction(store: &ApplicationStore, state: &str) -> Result<Jurisdiction, ApiError> {
    store::jurisdictions::find_by_code(store, &state.trim().to_ascii_uppercase())
        .await
        .map_err(ApiError::Jurisdictions)?
        .filter(|row| row.jurisdiction_type == JURISDICTION_TYPE_STATE)
        .ok_or_else(|| ApiError::MalformedBody("supply a two-letter US state or DC code".into()))
}

fn storage_error(error: impl std::fmt::Display) -> ApiError {
    tracing::error!(%error, "counsel storage failed");
    ApiError::Db("counsel storage is unavailable".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use store::firms::{FirmMembership, NewPersonFirmRole};
    use store::jurisdictions::NewJurisdiction;

    #[test]
    fn a_storage_failure_is_reported_without_its_detail() {
        assert!(matches!(
            storage_error("synthetic bucket refusal"),
            ApiError::Db(message) if message == "counsel storage is unavailable"
        ));
    }
    use store::persons::NewPerson;
    use store::test_support::{ensure_person, seed_firm_with_new_brand, with_required_postgres};

    fn lawyer_session(id: Uuid, role: Role) -> LawyerSession {
        let mut session = SessionData::fresh("synthetic-counsel", role);
        session.person_id = Some(id);
        LawyerSession(session)
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn booking_links_belong_to_the_signed_in_lawyer() {
        with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, _) = seed_firm_with_new_brand(&db, "neon").await;
            let mut lawyers = Vec::new();
            for email in ["lawyer-a@example.test", "lawyer-b@example.test"] {
                let person = ensure_person(
                    &db,
                    &NewPerson::with_role("Example Counsel", email, Role::Lawyer),
                )
                .await;
                store::firms::add_membership(
                    &db,
                    &NewPersonFirmRole {
                        person_id: person.id,
                        firm_id,
                        membership: FirmMembership::Lawyer,
                        is_dri: false,
                    },
                )
                .await
                .unwrap();
                lawyers.push(person.id);
            }
            let read = |person| identity(State(db.clone()), lawyer_session(person, Role::Lawyer));
            assert!(read(lawyers[0]).await.unwrap().0.booking_url.is_none());
            for (person, url) in lawyers.iter().zip([
                "https://one.example.test/book",
                "https://two.example.test/book",
            ]) {
                assert_eq!(
                    set_booking_link(
                        State(db.clone()),
                        lawyer_session(*person, Role::Lawyer),
                        Json(BookingLinkEdit { url: url.into() })
                    )
                    .await
                    .unwrap(),
                    StatusCode::NO_CONTENT
                );
                assert_eq!(
                    read(*person).await.unwrap().0.booking_url.as_deref(),
                    Some(url)
                );
            }
            assert!(matches!(
                set_booking_link(
                    State(db.clone()),
                    lawyer_session(lawyers[0], Role::Lawyer),
                    Json(BookingLinkEdit {
                        url: "javascript:alert(1)".into()
                    })
                )
                .await,
                Err(ApiError::MalformedBody(_))
            ));
            assert_eq!(
                read(lawyers[0]).await.unwrap().0.booking_url.as_deref(),
                Some("https://one.example.test/book")
            );
            set_booking_link(
                State(db.clone()),
                lawyer_session(lawyers[0], Role::Lawyer),
                Json(BookingLinkEdit { url: String::new() }),
            )
            .await
            .unwrap();
            assert!(read(lawyers[0]).await.unwrap().0.booking_url.is_none());
            assert_eq!(
                read(lawyers[1]).await.unwrap().0.booking_url.as_deref(),
                Some("https://two.example.test/book")
            );

            // A Firm with no legal entity on record signs with its own name.
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            sqlx::query("UPDATE firm SET entity_id=NULL, name='Synthetic Counsel PC' WHERE id=$1")
                .bind(firm_id)
                .execute(pg.pool())
                .await
                .unwrap();
            assert_eq!(
                read(lawyers[1]).await.unwrap().0.firm,
                "Synthetic Counsel PC"
            );

            // A lawyer whose admission ends while the link is saved keeps the earlier one.
            let ended = format!(
                "UPDATE person SET deactivated_at=now(), deactivated_by=id WHERE id='{}'",
                lawyers[1]
            );
            let refused = store::faulty_postgres::refused_after_interleaving(
                &pg,
                "UPDATE person SET booking_url",
                &ended,
                &mut |db, _| {
                    let session = lawyer_session(lawyers[1], Role::Lawyer);
                    let url = "https://three.example.test/book".to_owned();
                    Box::pin(async move {
                        let saved =
                            set_booking_link(State(db), session, Json(BookingLinkEdit { url }));
                        matches!(saved.await, Err(ApiError::Forbidden))
                    })
                },
            )
            .await;
            assert!(refused);
            assert_eq!(
                store::persons::booking_url(lawyers[1])
                    .await
                    .unwrap()
                    .as_deref(),
                Some("https://two.example.test/book")
            );
        })
        .await;
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one door walked through each refusal to its success
    async fn counsel_uses_only_the_actors_admission_and_scopes_firm_admin_edits() {
        with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, admin_id) = seed_firm_with_new_brand(&db, "neon").await;
            let (_, other_admin) = seed_firm_with_new_brand(&db, "synthetic-brand").await;
            let lawyer = ensure_person(
                &db,
                &NewPerson::with_role("Test Counsel", "counsel@example.com", Role::Lawyer),
            )
            .await;
            store::firms::add_membership(
                &db,
                &NewPersonFirmRole {
                    person_id: lawyer.id,
                    firm_id,
                    membership: FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            for (name, code) in [("Washington", "WA"), ("Oregon", "OR")] {
                store::jurisdictions::find_or_create(
                    &db,
                    &NewJurisdiction::new(name, code, JURISDICTION_TYPE_STATE),
                )
                .await
                .unwrap();
            }
            let edit_args = || {
                (
                    Path((lawyer.id, "WA".into())),
                    Json(CredentialEdit {
                        number: "00042".into(),
                        status: CredentialStatus::Active,
                        license_url: None,
                    }),
                )
            };
            let (path, input) = edit_args();
            assert!(matches!(
                edit(
                    State(db.clone()),
                    lawyer_session(other_admin, Role::Admin),
                    path,
                    input
                )
                .await,
                Err(ApiError::NotFound)
            ));
            let (path, input) = edit_args();
            assert_eq!(
                edit(
                    State(db.clone()),
                    lawyer_session(admin_id, Role::Admin),
                    path,
                    input
                )
                .await
                .unwrap(),
                StatusCode::NO_CONTENT
            );
            // An Admin does not write an Owner's admission.
            let owner = ensure_person(
                &db,
                &NewPerson::with_role("Test Owner", "owner@example.com", Role::Owner),
            )
            .await;
            let (_, input) = edit_args();
            let refused = edit(
                State(db.clone()),
                lawyer_session(admin_id, Role::Admin),
                Path((owner.id, "WA".into())),
                input,
            )
            .await;
            assert!(matches!(refused, Err(ApiError::NotFound)));
            for (number, license_url, accepted) in [
                (" \t ", None, false),
                ("00042", Some("http://bar.example.org/00042"), false),
                ("00042", Some("not a url"), false),
                ("00042", Some("https://bar.example.org/00042"), true),
            ] {
                let outcome = edit(
                    State(db.clone()),
                    lawyer_session(lawyer.id, Role::Lawyer),
                    Path((lawyer.id, "WA".into())),
                    Json(CredentialEdit {
                        number: number.into(),
                        status: CredentialStatus::Active,
                        license_url: license_url.map(Into::into),
                    }),
                )
                .await;
                if accepted {
                    assert_eq!(outcome.unwrap(), StatusCode::NO_CONTENT);
                } else {
                    assert!(matches!(outcome, Err(ApiError::MalformedBody(_))));
                }
            }
            let Json(result) = block(
                State(db.clone()),
                lawyer_session(lawyer.id, Role::Lawyer),
                Path("wa".into()),
            )
            .await
            .unwrap();
            assert_eq!(result.identity.person_id, lawyer.id);
            assert_eq!(result.identity.brand, "neon");
            assert_eq!(result.admission.unwrap().number, "00042");
            let office = result.office.unwrap();
            assert_eq!(office.state, "Washington");
            assert!(!office.fallback);

            let Json(result) = block(
                State(db.clone()),
                lawyer_session(lawyer.id, Role::Lawyer),
                Path("OR".into()),
            )
            .await
            .unwrap();
            assert!(result.admission.is_none());
            let office = result.office.unwrap();
            assert_eq!(office.state, "Nevada");
            assert!(office.fallback);

            let Json(result) = block(
                State(db),
                lawyer_session(admin_id, Role::Admin),
                Path("WA".into()),
            )
            .await
            .unwrap();
            assert!(result.admission.is_none());
        })
        .await;
    }

    /// A person with no Firm role on this host has no counsel record, a
    /// jurisdiction must be a state, and a lost store is an error.
    #[tokio::test]
    async fn counsel_needs_a_firm_role_a_state_and_a_readable_store() {
        with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let brand = views::brand::brand_key().as_str();
            let (firm_id, _) = seed_firm_with_new_brand(&db, brand).await;
            let person = ensure_person(
                &db,
                &NewPerson::with_role("Example Counsel", "counsel@example.test", Role::Lawyer),
            )
            .await
            .id;
            let read = |session: LawyerSession, state: &str| {
                block(State(db.clone()), session, Path(state.to_owned()))
            };
            let lawyer = || lawyer_session(person, Role::Lawyer);
            assert!(matches!(
                read(lawyer(), "NV").await,
                Err(ApiError::Forbidden)
            ));
            let mut machine = lawyer();
            machine.0.source = SessionSource::Ci;
            assert!(matches!(
                read(machine, "NV").await,
                Err(ApiError::Forbidden)
            ));
            store::firms::add_membership(
                &db,
                &NewPersonFirmRole {
                    person_id: person,
                    firm_id,
                    membership: FirmMembership::Lawyer,
                    is_dri: false,
                },
            )
            .await
            .unwrap();
            let unknown = read(lawyer(), "Nevada").await;
            assert!(matches!(unknown, Err(ApiError::MalformedBody(_))));
            for table in ["person_firm_role", "firm", "jurisdiction"] {
                store::test_support::hide_table(&pg, table).await;
                let lost = read(lawyer(), "NV").await;
                store::test_support::restore_table(&pg, table).await;
                assert!(lost.is_err());
            }
        })
        .await;
    }
}
