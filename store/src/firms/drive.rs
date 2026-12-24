//! PostgreSQL reads and writes for a Firm's Google Drive switch and Drive Export destination.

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

/// The shared drive that receives the Firm's Drive Export, if the Owner set one.
///
/// # Errors
/// [`FirmError::DriveSettingsUnavailable`] when PostgreSQL cannot be reached.
pub async fn export_drive(firm_id: Uuid) -> Result<Option<String>, FirmError> {
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(|_| FirmError::DriveSettingsUnavailable)?;
    Ok(
        sqlx::query_scalar("SELECT export_drive_id FROM firm_drive_settings WHERE firm_id = $1")
            .bind(firm_id)
            .fetch_optional(db.pool())
            .await?
            .flatten(),
    )
}

/// Save the shared drive that receives the Firm's Drive Export. A blank id
/// clears it. `ingest_drive` is the drive Navigator reads documents from,
/// which can never receive an export.
///
/// # Errors
/// [`FirmError::InvalidExportDrive`] for anything but another shared drive's id,
/// [`FirmError::NotAuthorized`] for anyone but an Owner who manages the Firm, and
/// [`FirmError::DriveSettingsUnavailable`] when PostgreSQL cannot be reached.
pub async fn set_export_drive(
    application_store: &ApplicationStore,
    actor_role: Role,
    actor_person_id: Option<Uuid>,
    firm_id: Uuid,
    drive_id: &str,
    ingest_drive: Option<&str>,
) -> Result<(), FirmError> {
    if actor_role != Role::Owner {
        return Err(FirmError::NotAuthorized);
    }
    authorize_manage_firm(application_store, actor_role, actor_person_id, firm_id).await?;
    let drive_id = Some(drive_id.trim()).filter(|id| !id.is_empty());
    if drive_id.is_some_and(|id| {
        !(10..=128).contains(&id.len())
            || !id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
            || ingest_drive == Some(id)
    }) {
        return Err(FirmError::InvalidExportDrive);
    }
    let db = crate::postgres::PostgresDb::application()
        .await
        .map_err(|_| FirmError::DriveSettingsUnavailable)?;
    sqlx::query(
        "INSERT INTO firm_drive_settings (firm_id, google_drive, export_drive_id) VALUES ($1, false, $2)
         ON CONFLICT (firm_id) DO UPDATE SET export_drive_id = EXCLUDED.export_drive_id",
    )
    .bind(firm_id)
    .bind(drive_id)
    .execute(db.pool())
    .await?;
    Ok(())
}
