//! Wire types for the signed-in Counsel and their Credential.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize, Serialize)]
pub struct CounselIdentity {
    pub person_id: Uuid,
    pub name: String,
    /// The sign-in email.
    pub email: String,
    /// The address the lawyer practices under, when it differs from sign-in.
    #[serde(default)]
    pub attorney_email: Option<String>,
    pub firm: String,
    pub brand: String,
    pub booking_url: Option<String>,
}

impl CounselIdentity {
    /// The address counsel and signature blocks print: the attorney email when set, the sign-in email otherwise.
    #[must_use]
    pub fn counsel_email(&self) -> &str {
        self.attorney_email.as_deref().unwrap_or(&self.email)
    }
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CounselBlock {
    pub identity: CounselIdentity,
    pub jurisdiction: String,
    pub admission: Option<CredentialEdit>,
    pub office: Option<CounselOffice>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct CounselOffice {
    pub state: String,
    pub address: Vec<String>,
    pub phone: String,
    pub fallback: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CredentialStatus {
    Active,
    Inactive,
    Unknown,
}

impl CredentialStatus {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Inactive => "inactive",
            Self::Unknown => "unknown",
        }
    }

    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "active" => Some(Self::Active),
            "inactive" => Some(Self::Inactive),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialEdit {
    pub number: String,
    pub status: CredentialStatus,
    pub license_url: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::CredentialStatus;

    #[test]
    fn a_credential_status_round_trips_and_an_unrecognized_one_is_refused() {
        for status in ["active", "inactive", "unknown"] {
            assert_eq!(
                CredentialStatus::parse(status).map(CredentialStatus::as_str),
                Some(status)
            );
        }
        assert_eq!(CredentialStatus::parse("suspended"), None);
    }
}
