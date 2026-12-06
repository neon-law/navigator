//! Firm-owned selection of the correspondence provider.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The Firm's mail provider and its public client configuration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "provider", rename_all = "lowercase", deny_unknown_fields)]
pub enum MailProvider {
    #[default]
    Gmail,
    Outlook {
        tenant_id: Uuid,
        client_id: Uuid,
    },
}
