//! The acting principal for an MCP call.
//!
//! Defined in `mcp` (not `web`) so the dispatcher and the tools
//! can mention it without dragging in a web-stack dependency.
//! The `web` crate is responsible for actually populating the
//! [`Principal`] from whatever auth path it owns (Google OAuth
//! access tokens via `portal::google_oauth`, JWTs via
//! `portal::auth::require_auth`, IAP headers, etc.) — `mcp` only
//! reads it back out of request extensions.

/// The authenticated email behind an MCP call. Trusted: the value
/// has already been validated by the upstream auth middleware
/// (`require_google_oauth` against Google's `tokeninfo`, or
/// `require_auth` against a signed JWT).
///
/// Tools that mutate data must trust this over any caller-supplied
/// `email`-style argument: in production the LLM doesn't know
/// who's signed in, only the auth layer does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    pub email: String,
    pub person_id: Option<uuid::Uuid>,
    /// Client Project approved by a connection bearing an existing scoped token.
    pub formation_project: Option<uuid::Uuid>,
    pub chatgpt_connection: Option<ChatGptConnection>,
    /// Firm bound into a remote connector's signed access token.
    pub firm_id: Option<uuid::Uuid>,
    /// The in-process, read-only Assistant Chat admission scope.
    pub assistant_chat: Option<AssistantChatScope>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatGptConnection {
    pub id: uuid::Uuid,
    pub origin: String,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssistantChatScope {
    pub project_id: Option<uuid::Uuid>,
}

impl Principal {
    #[must_use]
    pub fn new(email: impl Into<String>) -> Self {
        Self {
            email: email.into(),
            formation_project: None,
            chatgpt_connection: None,
            firm_id: None,
            person_id: None,
            assistant_chat: None,
        }
    }
    /// Use the immutable Person identifier on Navigator sessions. The external
    /// verified-email transport resolves its address through the directory.
    pub(crate) async fn person(
        &self,
        db: &store::application_store::ApplicationStore,
    ) -> Result<Option<store::persons::Person>, store::persons::PersonError> {
        match self.person_id {
            Some(id) => store::persons::find_by_id(db, id).await,
            None => store::persons::find_by_email_ci(db, self.email.trim()).await,
        }
    }
}
