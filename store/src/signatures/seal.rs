//! Signer roles recorded when a DocuSign envelope is prepared or registered.
//! The seal matches these bindings to the provider's completed recipients.

use cloud::StorageService;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The approved role and mailbox for one signer. The provider supplies the
/// displayed identity and when the person signed.
#[derive(Debug, Serialize, Deserialize)]
pub struct SignerBinding {
    pub role: String,
    pub mailbox: String,
    pub bar_number: Option<String>,
}

/// The role bindings for one envelope and its Firm account.
#[derive(Debug, Serialize, Deserialize)]
pub struct SignerPlan {
    pub account: Uuid,
    pub signers: Vec<SignerBinding>,
}

#[derive(Debug, thiserror::Error)]
pub enum SignerPlanError {
    #[error("the signer plan could not be encoded: {0}")]
    Encoding(#[from] serde_json::Error),
    #[error("the signer plan could not be stored: {0}")]
    Storage(#[from] cloud::StorageError),
}

fn key(notation: Uuid, envelope: Uuid) -> String {
    format!("notations/{notation}/signatures/{envelope}/signers.json")
}

/// Save the role bindings before the Signature is available to completion handlers.
pub async fn save(
    storage: &dyn StorageService,
    notation: Uuid,
    envelope: Uuid,
    plan: &SignerPlan,
) -> Result<(), SignerPlanError> {
    storage
        .put(
            &key(notation, envelope),
            &serde_json::to_vec(plan)?,
            "application/json",
        )
        .await?;
    Ok(())
}

/// Read the plan for this Notation and envelope. Older envelopes may lack it.
pub async fn read(
    storage: &dyn StorageService,
    notation: Uuid,
    envelope: Uuid,
) -> Result<Option<SignerPlan>, SignerPlanError> {
    match storage.get(&key(notation, envelope)).await {
        Ok(object) => Ok(Some(serde_json::from_slice(&object.bytes)?)),
        Err(cloud::StorageError::NotFound(_)) => Ok(None),
        Err(error) => Err(error.into()),
    }
}
