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
    if session.source == SessionSource::Ci
        || session.scope.is_some()
        || session.viewing_as_dri.is_some()
    {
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
        firm: name,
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
    use store::persons::NewPerson;
    use store::test_support::{ensure_person, seed_firm_with_new_brand, with_required_postgres};

    fn lawyer_session(id: Uuid, role: Role) -> LawyerSession {
        let mut session = SessionData::fresh("synthetic-counsel", role);
        session.person_id = Some(id);
        LawyerSession(session)
    }

    #[tokio::test]
    async fn counsel_uses_only_the_actors_admission_and_scopes_firm_admin_edits() {
        with_required_postgres(async {
            let db = ApplicationStore::uninitialized();
            let (firm_id, admin_id) = seed_firm_with_new_brand(&db, "neon").await;
            let (_, other_admin) = seed_firm_with_new_brand(&db, "iep-defenders").await;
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
}
