//! JSON doors over Firm and Brand administration, so the CLI can rename a
//! Firm, set its Portal Theme Brand, move a Brand between Firms, detach a Brand, and delete an unworn
//! Brand or an empty Firm without the owner console.
//!
//! Every handler is a thin seam over one `store::firms` or `store::brands`
//! accessor, and that accessor is what authorizes: Owner for a move, Owner or
//! the Firm's own Admin for the rest. A refusal the caller can act on — a
//! Firm still owning Projects or Brands, a Brand still worn or named by a
//! Project — is a `409` carrying the store's own message. A scoped session
//! reaches none of these doors.
use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    Json,
};
use model::mail_provider::MailProvider;
use serde::Deserialize;
use store::brands::BrandError;
use store::firms::FirmError;
use uuid::Uuid;

use crate::api::{AdminSession, ApiError, ApiState, LawyerSession};

fn conflict(message: &str) -> Response {
    (
        StatusCode::CONFLICT,
        Json(serde_json::json!({ "error": "conflict", "message": message })),
    )
        .into_response()
}

fn firm_refusal(error: &FirmError) -> Response {
    match error {
        FirmError::NotAuthorized
        | FirmError::NoSuchFirm(_)
        | FirmError::UnknownBrand(_)
        | FirmError::BrandHasNoFirm(_)
        | FirmError::NoSuchPerson(_)
        | FirmError::NotAMember(_, _) => ApiError::NotFound.into_response(),
        FirmError::InvalidCalendarOwner
        | FirmError::GmailCalendarOwner
        | FirmError::InvalidApprovedEmailDomain
        | FirmError::InvalidPlanContactEmail => {
            ApiError::MalformedBody(error.user_message()).into_response()
        }
        FirmError::BrandHasProjects
        | FirmError::FirmOwnsProjects(_)
        | FirmError::FirmOwnsBrands(_)
        | FirmError::ThemeBrandNotOwned(_, _)
        | FirmError::UnapprovedEmailDomain
        | FirmError::DuplicateMembership
        | FirmError::ClientCannotJoinFirm(_)
        | FirmError::IneligibleAdminDriTier(_)
        | FirmError::WrongAdminDriMembership(_, _)
        | FirmError::AdminDriCrossFirm(_, _)
        | FirmError::WouldLeaveFirmWithoutAdminDri(_) => conflict(&error.user_message()),
        _ => {
            tracing::error!(%error, "api: firm administration failed");
            ApiError::Db(error.to_string()).into_response()
        }
    }
}

fn brand_refusal(error: &BrandError) -> Response {
    match error {
        BrandError::NotAuthorized | BrandError::NoSuchBrand(_) => {
            ApiError::NotFound.into_response()
        }
        BrandError::StillReferenced => conflict(&error.user_message()),
        _ => {
            tracing::error!(%error, "api: brand administration failed");
            ApiError::Db(error.to_string()).into_response()
        }
    }
}

#[derive(Deserialize)]
pub(crate) struct CalendarOwner {
    owner: String,
}

pub(crate) async fn calendar_owner(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if session.role != store::persons::Role::Owner || session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    store::firms::find_by_id(&state.application_store, id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?
        .ok_or(ApiError::NotFound)?;
    let owner = store::firms::calendar_owner(id)
        .await
        .map_err(|e| ApiError::Db(e.to_string()))?;
    Ok(Json(serde_json::json!({"owner":owner})))
}

pub(crate) async fn set_calendar_owner(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Json(body): Json<CalendarOwner>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::select_google_calendar(
        &state.application_store,
        session.role,
        session.person_id,
        id,
        &body.owner,
    )
    .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => firm_refusal(&e),
    }
}

pub(crate) async fn set_hearing_policy(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Json(policy): Json<model::project_deadlines::HearingPolicy>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::set_hearing_policy(
        &state.application_store, session.role, session.person_id, id, policy,
    ).await {
        Ok(policy) => Json(policy).into_response(),
        Err(FirmError::InvalidDeadlineSchedulingPolicy) => {
            ApiError::DeadlineInvalid(
                "hearing buffers must be at most 720 minutes and the daily cap must be between 1 and 30".into()
            ).into_response()
        },
        Err(error) => firm_refusal(&error),
    }
}

#[derive(Deserialize)]
pub(crate) struct MailProviderQuery {
    project: Option<Uuid>,
}

/// Resolve a participating Project's owning Firm, or the serving Brand for mailbox setup.
pub(crate) async fn mail_provider(
    State(state): State<ApiState>,
    LawyerSession(session): LawyerSession,
    brand: Option<axum::Extension<views::brand::BrandKey>>,
    Query(query): Query<MailProviderQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if session.scope.is_some() {
        return Err(ApiError::Forbidden);
    }
    let firm = if let Some(project) = query.project {
        let lens = store::access::matter_lens(
            &state.application_store,
            session.person_id,
            session.role,
            project,
        )
        .await
        .map_err(ApiError::Db)?;
        if !matches!(lens, Some(store::access::ProjectLens::Lawyer)) {
            return Err(ApiError::NotFound);
        }
        store::projects::find_by_id(&state.application_store, project)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?
            .and_then(|project| project.firm_id)
            .ok_or(ApiError::NotFound)?
    } else {
        let brand = brand.ok_or(ApiError::NotFound)?;
        store::firms::firm_id_for_brand_key(&state.application_store, brand.0.as_str())
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?
            .ok_or(ApiError::NotFound)?
    };
    let allowed = store::firm_capability::FirmCapability::ViewDirectory
        .resolve(
            &state.application_store,
            session.role,
            session.person_id,
            firm,
        )
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    if !allowed.is_allowed() {
        return Err(ApiError::NotFound);
    }
    let settings = store::firms::mail_provider(firm)
        .await
        .map_err(|error| ApiError::Db(error.to_string()))?;
    let project_lawyer = if let (Some(project), Some(person_id), MailProvider::Gmail) =
        (query.project, session.person_id, settings)
    {
        let lawyers = store::projects::lawyer_dri_people(&state.application_store, project)
            .await
            .map_err(|error| ApiError::Db(error.to_string()))?;
        // When multiple lawyers share responsibility, only the signed-in
        // Lawyer DRI supplies the route.
        if lawyers.len() == 1 {
            lawyers.into_iter().next()
        } else {
            lawyers.into_iter().find(|lawyer| lawyer.id == person_id)
        }
    } else {
        None
    };
    let mailbox = match (project_lawyer, session.person_id) {
        (Some(lawyer), _) => Some(lawyer.attorney_email.unwrap_or(lawyer.email)),
        // Microsoft sign-in does not mark its mutable email claim as verified.
        (None, Some(person_id))
            if query.project.is_some() || matches!(settings, MailProvider::Outlook { .. }) =>
        {
            store::persons::find_by_id(&state.application_store, person_id)
                .await?
                .map(|person| person.email)
        }
        _ => None,
    };
    Ok(Json(
        serde_json::json!({"firm_id": firm, "mail": settings, "mailbox": mailbox, "project": query.project}),
    ))
}

pub(crate) async fn set_mail_provider(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(id): Path<Uuid>,
    Json(settings): Json<MailProvider>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::set_mail_provider(
        &state.application_store,
        session.role,
        session.person_id,
        id,
        settings,
    )
    .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(FirmError::InvalidMailProvider) => ApiError::MalformedBody(
            "Outlook requires a nonzero tenant id and public client id".into(),
        )
        .into_response(),
        Err(error) => firm_refusal(&error),
    }
}

#[derive(Deserialize)]
pub(crate) struct EditFirm {
    #[serde(default)]
    name: Option<String>,
    /// Absent leaves the Portal Theme Brand alone; `null` clears it.
    #[expect(clippy::option_option, reason = "absent and null mean different edits")]
    #[serde(default, deserialize_with = "crate::api::present_string")]
    portal_theme_brand_key: Option<Option<String>>,
    approved_email_domain: Option<String>,
    /// Absent leaves the plan contact address alone; `null` clears it.
    #[expect(clippy::option_option, reason = "absent and null mean different edits")]
    #[serde(default, deserialize_with = "crate::api::present_string")]
    plan_contact_email: Option<Option<String>>,
}

/// `PATCH /app/api/firms/{id}` — rename a Firm, or set or clear its Portal
/// Theme Brand or plan contact address. Only an Owner can set its approved
/// email domain.
pub(crate) async fn update(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
    Json(input): Json<EditFirm>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    let name = input.name.as_deref().map(str::trim);
    if name.is_some_and(str::is_empty) {
        return ApiError::MalformedBody("name must not be empty".into()).into_response();
    }
    if name.is_none()
        && input.portal_theme_brand_key.is_none()
        && input.approved_email_domain.is_none()
        && input.plan_contact_email.is_none()
    {
        return ApiError::MalformedBody(
            "Supply a name, portal_theme_brand_key, approved_email_domain, or plan_contact_email."
                .into(),
        )
        .into_response();
    }
    let edit = store::firms::FirmEdit {
        name: name.map(str::to_string),
        portal_theme_brand_key: input.portal_theme_brand_key,
        approved_email_domain: input.approved_email_domain,
        plan_contact_email: input.plan_contact_email,
        ..store::firms::FirmEdit::default()
    };
    match store::firms::update(
        &state.application_store,
        session.role,
        session.person_id,
        firm_id,
        &edit,
    )
    .await
    {
        Ok(firm) => Json(serde_json::json!({
            "id": firm.id,
            "name": firm.name,
            "slug": firm.slug,
            "portal_theme_brand_key": firm.portal_theme_brand_key,
            "approved_email_domain": firm.approved_email_domain,
            "plan_contact_email": firm.plan_contact_email,
        }))
        .into_response(),
        Err(error) => firm_refusal(&error),
    }
}

/// `DELETE /app/api/firms/{id}` — delete a Firm that owns no Projects and no
/// Brands.
pub(crate) async fn delete(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::delete(
        &state.application_store,
        session.role,
        session.person_id,
        firm_id,
    )
    .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => firm_refusal(&error),
    }
}

#[derive(Deserialize)]
pub(crate) struct AddMember {
    email: String,
}

/// `POST /app/api/firms/{id}/members` — give the existing Person who answers
/// to `email` the membership their role names. A Person the caller may not
/// reach is the same `404` as an unknown address.
pub(crate) async fn add_member(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
    Json(body): Json<AddMember>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    let person =
        match store::persons::find_by_any_email(&state.application_store, &body.email).await {
            Ok(Some(person)) => person,
            Ok(None) => return ApiError::NotFound.into_response(),
            Err(error) => return ApiError::Db(error.to_string()).into_response(),
        };
    match store::firms::grant_membership(
        &state.application_store,
        session.role,
        session.person_id,
        person.id,
        firm_id,
    )
    .await
    {
        Ok(granted) => (
            StatusCode::CREATED,
            Json(serde_json::json!({
                "person_id": granted.person_id,
                "firm_id": granted.firm_id,
                "membership": granted.membership.as_str(),
            })),
        )
            .into_response(),
        Err(error) => firm_refusal(&error),
    }
}

/// `DELETE /app/api/firms/{id}/members` — remove the Person who answers to
/// `email` from the Firm, through `store::firms::remove_membership`: Owner,
/// or an Admin of the Firm; removing an Admin takes Owner or the Firm's Admin DRI, and
/// the Admin DRI itself is refused. A Person the caller may not reach is the
/// same `404` as an unknown address or a non-member.
pub(crate) async fn remove_member(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
    Json(body): Json<AddMember>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    let person =
        match store::persons::find_by_any_email(&state.application_store, &body.email).await {
            Ok(Some(person)) => person,
            Ok(None) => return ApiError::NotFound.into_response(),
            Err(error) => return ApiError::Db(error.to_string()).into_response(),
        };
    match store::firms::remove_membership(
        &state.application_store,
        session.role,
        session.person_id,
        person.id,
        firm_id,
    )
    .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => firm_refusal(&error),
    }
}

pub(crate) async fn admin_dri(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firm_capability::FirmCapability::ManageMembership
        .resolve(
            &state.application_store,
            session.role,
            session.person_id,
            firm_id,
        )
        .await
    {
        Ok(decision) if decision.is_allowed() => {}
        Ok(_) => return ApiError::NotFound.into_response(),
        Err(error) => return firm_refusal(&error),
    }
    match store::firms::memberships_for_firm(&state.application_store, firm_id).await {
        Ok(memberships) => {
            let person_id = memberships
                .into_iter()
                .find(|member| member.is_dri)
                .map(|member| member.person_id);
            Json(serde_json::json!({"person_id": person_id})).into_response()
        }
        Err(error) => firm_refusal(&error),
    }
}

#[derive(Deserialize)]
pub(crate) struct PersonTarget {
    person_id: Uuid,
}

pub(crate) async fn transfer_admin_dri(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
    Json(body): Json<PersonTarget>,
) -> Response {
    if session.scope.is_some() || session.role != store::persons::Role::Owner {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::appoint_admin_dri(
        &state.application_store,
        session.role,
        session.person_id,
        firm_id,
        body.person_id,
    )
    .await
    {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => firm_refusal(&error),
    }
}

pub(crate) async fn demote_admin(
    AdminSession(session): AdminSession,
    Path(firm_id): Path<Uuid>,
    Json(body): Json<PersonTarget>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::demote_admin_or_confirm(
        session.role,
        session.person_id,
        body.person_id,
        firm_id,
    )
    .await
    {
        Ok(membership) => Json(serde_json::json!({
            "person_id": membership.person_id,
            "firm_id": membership.firm_id,
            "membership": membership.membership.as_str(),
            "is_dri": membership.is_dri,
        }))
        .into_response(),
        Err(error) => firm_refusal(&error),
    }
}

/// `DELETE /app/api/firms/{id}/brands/{key}` — stop a Firm wearing a Brand.
pub(crate) async fn detach_brand(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path((firm_id, key)): Path<(Uuid, String)>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::detach_brand(
        &state.application_store,
        session.role,
        session.person_id,
        firm_id,
        &key,
    )
    .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => firm_refusal(&error),
    }
}

#[derive(Deserialize)]
pub(crate) struct MoveBrand {
    firm_id: Uuid,
}

/// `PUT /app/api/brands/{key}/firm` — move a Brand to another Firm. Owner
/// only: a move changes whose legal entity the Brand's public pages name.
pub(crate) async fn move_brand(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(key): Path<String>,
    Json(input): Json<MoveBrand>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    match store::firms::move_brand(
        &state.application_store,
        session.role,
        session.person_id,
        &key,
        input.firm_id,
    )
    .await
    {
        Ok(()) => {
            Json(serde_json::json!({ "brand": key, "firm_id": input.firm_id })).into_response()
        }
        Err(error) => firm_refusal(&error),
    }
}

/// `DELETE /app/api/brands/{key}` — delete a Brand no Firm wears and no
/// Project names.
pub(crate) async fn delete_brand(
    State(state): State<ApiState>,
    AdminSession(session): AdminSession,
    Path(key): Path<String>,
) -> Response {
    if session.scope.is_some() {
        return ApiError::Forbidden.into_response();
    }
    let brand = match store::brands::find_by_key(&state.application_store, &key).await {
        Ok(Some(brand)) => brand,
        Ok(None) => return ApiError::NotFound.into_response(),
        Err(error) => return brand_refusal(&error),
    };
    match store::brands::delete(
        &state.application_store,
        session.role,
        session.person_id,
        brand.id,
    )
    .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => brand_refusal(&error),
    }
}

#[cfg(test)]
mod tests {
    use axum::body::{to_bytes, Body};
    use axum::http::{header, Request};
    use store::{application_store::ApplicationStore, persons::Role};
    use tower::ServiceExt as _;

    use super::*;

    #[tokio::test]
    async fn mail_provider_door_limits_reads_and_writes_to_the_firm() {
        store::test_support::with_required_postgres(async {
            let db = store::postgres::PostgresDb::application().await.unwrap();
            let firm: Uuid = sqlx::query_scalar(
                "INSERT INTO firm (name, status, slug) VALUES ('Synthetic Mail Firm','active','synthetic-mail') RETURNING id",
            ).fetch_one(db.pool()).await.unwrap();
            let other_firm: Uuid = sqlx::query_scalar(
                "INSERT INTO firm (name, status, slug) VALUES ('Synthetic Other Firm','active','synthetic-mail-other') RETURNING id",
            ).fetch_one(db.pool()).await.unwrap();
            let brand = views::brand::BrandKey::Neon;
            store::test_support::seed_project_brand(&db, firm, brand.as_str()).await;
            let actor = |name: &'static str, email: &'static str, role: &'static str| {
                sqlx::query_scalar::<_, Uuid>("INSERT INTO person (name,email,role) VALUES ($1,$2,$3) RETURNING id")
                    .bind(name).bind(email).bind(role).fetch_one(db.pool())
            };
            let lawyer = actor("Synthetic Lawyer", "lawyer@example.test", "lawyer").await.unwrap();
            let outsider = actor("Synthetic Other Lawyer", "other@example.test", "lawyer").await.unwrap();
            let colleague = actor("Synthetic Colleague", "colleague@example.test", "lawyer").await.unwrap();
            let owner = actor("Synthetic Owner", "owner@example.test", "owner").await.unwrap();
            for (person, firm) in [(lawyer, firm), (outsider, other_firm)] {
                sqlx::query("INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1,$2,'lawyer')")
                    .bind(person).bind(firm).execute(db.pool()).await.unwrap();
            }
            let mut state = crate::test_support::app_state(ApplicationStore::uninitialized()).await;
            state.policy = crate::policy::PolicyClient::embedded().unwrap();
            let sessions = state.sessions.clone();
            let router = crate::test_support::on_neon_host(crate::router(state));
            let write_path = format!("/app/api/firms/{firm}/mail-provider");
            let payload = serde_json::to_vec(&MailProvider::Outlook {
                tenant_id: Uuid::from_u128(1), client_id: Uuid::from_u128(2),
            }).unwrap();
            let request = async |method: &str, path: &str, person: Uuid, role: Role| {
                let mut session = crate::SessionData::fresh("synthetic-subject", role);
                session.person_id = Some(person);
                session.source = crate::session::SessionSource::Cli;
                let bearer = format!("Bearer {}", sessions.encode(&session));
                let body = if method == "PUT" { Body::from(payload.clone()) } else { Body::empty() };
                router.clone().oneshot(
                    Request::builder().method(method).uri(path)
                        .header(header::AUTHORIZATION, bearer)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(body).unwrap(),
                ).await.unwrap()
            };
            assert_eq!(request("PUT", &write_path, lawyer, Role::Lawyer).await.status(), StatusCode::FORBIDDEN);
            assert_eq!(request("PUT", &write_path, owner, Role::Owner).await.status(), StatusCode::NO_CONTENT);
            let read_path = "/app/api/mail-provider";
            assert_eq!(request("GET", read_path, outsider, Role::Lawyer).await.status(), StatusCode::NOT_FOUND);
            let response = request("GET", read_path, lawyer, Role::Lawyer).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body: serde_json::Value = serde_json::from_slice(
                &to_bytes(response.into_body(), 4_096).await.unwrap(),
            ).unwrap();
            assert_eq!(body["firm_id"], firm.to_string());
            assert_eq!(body["mail"]["provider"], "outlook");
            assert_eq!(body["mailbox"], "lawyer@example.test");

            let application_store = ApplicationStore::uninitialized();
            let project = store::test_support::seed_project_on_firm(
                &application_store, Some(other_firm), "Synthetic Other Matter",
            ).await;
            let project_path = format!("{read_path}?project={}", project.id);
            let read_project_mail = async |person| {
                let response = request("GET", &project_path, person, Role::Lawyer).await;
                assert_eq!(response.status(), StatusCode::OK);
                serde_json::from_slice::<serde_json::Value>(
                    &to_bytes(response.into_body(), 4_096).await.unwrap(),
                ).unwrap()
            };
            for (person, participation) in [(lawyer, "lawyer"), (outsider, "client")] {
                sqlx::query("INSERT INTO person_project_role (person_id, project_id, participation) VALUES ($1,$2,$3)")
                    .bind(person).bind(project.id).bind(participation).execute(db.pool()).await.unwrap();
            }
            assert_eq!(request("GET", &project_path, lawyer, Role::Lawyer).await.status(), StatusCode::NOT_FOUND);
            assert_eq!(request("GET", &project_path, outsider, Role::Lawyer).await.status(), StatusCode::NOT_FOUND);
            sqlx::query("UPDATE person_project_role SET participation='lawyer' WHERE person_id=$1 AND project_id=$2")
                .bind(outsider).bind(project.id).execute(db.pool()).await.unwrap();
            let route = read_project_mail(outsider).await;
            assert_eq!(route["firm_id"], other_firm.to_string());
            assert_eq!(route["project"], project.id.to_string());
            assert_eq!(route["mail"]["provider"], "gmail");
            assert_eq!(route["mailbox"], "other@example.test");

            sqlx::query("UPDATE person SET attorney_email='counsel@example.test' WHERE id=$1")
                .bind(outsider).execute(db.pool()).await.unwrap();
            sqlx::query("UPDATE person_project_role SET is_lawyer_dri=true WHERE person_id=$1 AND project_id=$2")
                .bind(outsider).bind(project.id).execute(db.pool()).await.unwrap();
            assert_eq!(read_project_mail(outsider).await["mailbox"], "counsel@example.test");

            for person in [lawyer, colleague] {
                sqlx::query("INSERT INTO person_firm_role (person_id, firm_id, membership) VALUES ($1,$2,'lawyer')")
                    .bind(person).bind(other_firm).execute(db.pool()).await.unwrap();
            }
            sqlx::query("INSERT INTO person_project_role (person_id, project_id, participation) VALUES ($1,$2,'lawyer')")
                .bind(colleague).bind(project.id).execute(db.pool()).await.unwrap();
            assert_eq!(read_project_mail(colleague).await["mailbox"], "counsel@example.test");

            sqlx::query("UPDATE person_project_role SET is_lawyer_dri=true WHERE person_id=$1 AND project_id=$2")
                .bind(lawyer).bind(project.id).execute(db.pool()).await.unwrap();
            assert_eq!(read_project_mail(lawyer).await["mailbox"], "lawyer@example.test");
            assert_eq!(read_project_mail(outsider).await["mailbox"], "counsel@example.test");
            assert_eq!(read_project_mail(colleague).await["mailbox"], "colleague@example.test");
        }).await;
    }
}
