//! PostgreSQL reads and writes for a Firm's Google Drive switch and shared folder name.

use super::{authorize_manage_firm, FirmError};
use crate::application_store::ApplicationStore;
use crate::persons::Role;
use uuid::Uuid;

/// Whether the Firm's Projects use Google Drive folders. A Firm without a saved choice has Drive off.
///
/// # Errors
/// [`FirmError::DriveSettingsUnavailable`] when PostgreSQL cannot be reached.
pub async fn google_drive(firm_id: Uuid) -> Result<bool, FirmError> {
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(|_| FirmError::DriveSettingsUnavailable)?;
    Ok(sqlx::query_scalar(
        "SELECT s.google_drive FROM firm_drive_settings s JOIN firm f ON f.id=s.firm_id
             WHERE s.firm_id=$1 AND f.workspace_provider='google_workspace'",
    )
    .bind(firm_id)
    .fetch_optional(db.pool())
    .await?
    .unwrap_or(false))
}

/// Save the Owner's Google Drive choice for the Firm.
///
/// # Errors
/// [`FirmError::NotAuthorized`] for anyone but an Owner who manages the Firm, and
/// [`FirmError::DriveSettingsUnavailable`] when PostgreSQL cannot be reached.
pub async fn set_google_drive(
    application_store: &ApplicationStore,
    actor_role: Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
    enabled: bool,
) -> Result<(), FirmError> {
    if actor_role != Role::Owner {
        return Err(FirmError::NotAuthorized);
    }
    authorize_manage_firm(application_store, actor_role, actor_person_id, firm_id).await?;
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(|_| FirmError::DriveSettingsUnavailable)?;
    sqlx::query(
        "INSERT INTO firm_drive_settings (firm_id, google_drive) VALUES ($1, $2)
         ON CONFLICT (firm_id) DO UPDATE SET google_drive = EXCLUDED.google_drive",
    )
    .bind(firm_id)
    .bind(enabled)
    .execute(db.pool())
    .await?;
    Ok(())
}

/// The name of the Google shared drive that holds the Firm's Project repositories.
///
/// # Errors
/// [`FirmError::DriveSettingsUnavailable`] when PostgreSQL cannot be reached.
pub async fn shared_folder(firm_id: Uuid) -> Result<Option<String>, FirmError> {
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(|_| FirmError::DriveSettingsUnavailable)?;
    Ok(
        sqlx::query_scalar("SELECT shared_folder FROM firm_drive_settings WHERE firm_id = $1")
            .bind(firm_id)
            .fetch_optional(db.pool())
            .await?
            .flatten(),
    )
}

/// Save the Owner's shared folder name for the Firm. A blank name clears it.
///
/// # Errors
/// [`FirmError::InvalidSharedFolder`] for a path or an overlong name,
/// [`FirmError::NotAuthorized`] for anyone but an Owner who manages the Firm, and
/// [`FirmError::DriveSettingsUnavailable`] when PostgreSQL cannot be reached.
pub async fn set_shared_folder(
    application_store: &ApplicationStore,
    actor_role: Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
    name: &str,
) -> Result<(), FirmError> {
    if actor_role != Role::Owner {
        return Err(FirmError::NotAuthorized);
    }
    authorize_manage_firm(application_store, actor_role, actor_person_id, firm_id).await?;
    let name = Some(name.trim()).filter(|name| !name.is_empty());
    if name.is_some_and(|name| !model::workspace::is_valid_shared_folder(name)) {
        return Err(FirmError::InvalidSharedFolder);
    }
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(|_| FirmError::DriveSettingsUnavailable)?;
    sqlx::query(
        "INSERT INTO firm_drive_settings (firm_id, google_drive, shared_folder) VALUES ($1, false, $2)
         ON CONFLICT (firm_id) DO UPDATE SET shared_folder = EXCLUDED.shared_folder",
    )
    .bind(firm_id)
    .bind(name)
    .execute(db.pool())
    .await?;
    Ok(())
}
