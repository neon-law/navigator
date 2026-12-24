//! Server-side session-cookie store.
//!
//! Sessions are stateless: the entire payload (subject, expiry,
//! role, CSRF token) lives in a single HMAC-signed cookie. The
//! server doesn't keep any per-session state, so horizontal scaling
//! "just works" — every node that shares `SESSION_SECRET` accepts
//! every cookie.
//!
//! Cookie format: `<base64url(json{...})>.<base64url(hmac-sha256)>`.
//! Tamper attempts (changing the payload, forging the signature)
//! fail constant-time verification via the `hmac` crate.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

use base64::Engine;
use hmac::digest::KeyInit;
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use store::persons::Role;
use store::seed::SeedModel;

/// HTTP cookie name carrying the signed session payload.
pub const SESSION_COOKIE_NAME: &str = "navigator_session";

/// Default session lifetime — 8 hours.
pub const DEFAULT_SESSION_TTL_SECS: i64 = 8 * 60 * 60;

/// CLI bearer-token lifetime — 8 hours. Matches the browser session so a
/// laptop login lasts a working day; a CLI token is a portable file
/// credential (`~/.navigator.json`), so this still bounds the blast radius
/// until granular server-side revocation lands.
pub const CLI_SESSION_TTL_SECS: i64 = 8 * 60 * 60;

/// CI seed-token lifetime — 10 minutes. A seed reconcile needs far less
/// than a laptop login, and a replayed Forgejo OIDC JWT must not yield a
/// long-lived Navigator session.
pub const CI_SESSION_TTL_SECS: i64 = 10 * 60;

/// Which front door minted a session — a browser cookie, a portable CLI
/// bearer token, or a short-lived CI token.
/// Defaults to [`SessionSource::Browser`] so tokens minted before this
/// field existed still decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionSource {
    #[default]
    Browser,
    Cli,
    Ci,
}

/// Restricts a CI session to one endpoint, a closed set of seed models, and
/// one Project's records. Minted by `POST /auth/ci/forgejo/seed-token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedScope {
    /// The one route this session may reach, e.g. `/app/api/seed`.
    pub endpoint: String,
    /// The seed models this session may reconcile.
    pub models: Vec<SeedModel>,
    /// The `project.code` this session's writes are confined to.
    pub project_code: String,
    /// A pull-request CI session may validate seed documents but may not
    /// perform a live write. Main reconciliation sessions leave this false.
    #[serde(default)]
    pub dry_run_only: bool,
}

/// The read-only fields and routes needed by `navigator project gate --check`
/// for one minted Project, plus the two notices a Project repository's CI
/// sends: the main-push and pull-request doors, which post to the Project's
/// own private channel and touch no matter record. It does not
/// authorize document bytes or any other route.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DocumentScope {
    /// The only Project id whose gate reads may be served: revision metadata,
    /// document integrity, and the nonsecret Project coordinates.
    pub project_id: Uuid,
    /// The Project code returned by the lookup the CLI uses to resolve its id.
    pub project_code: String,
}

/// Lets one CD run on `main` start and follow its own Project's Drive Export.
/// The commit and run come from Forgejo's signed claims, so the runner can
/// name neither another Project nor another commit. It carries no document
/// bytes and no Drive credential.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriveExportScope {
    pub project_id: Uuid,
    pub project_code: String,
    /// The merge commit the run reports on.
    pub commit_sha: String,
    /// The CD run and attempt, which a retry within the run repeats.
    pub run_key: String,
}

/// The server-enforced capabilities of a CI session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum SessionScope {
    Seed(SeedScope),
    Document(DocumentScope),
    DriveExport(DriveExportScope),
}

impl SessionScope {
    /// Whether this session may reach this exact HTTP method and path.
    #[must_use]
    pub fn allows_request(&self, method: &str, path: &str) -> bool {
        match self {
            Self::Seed(scope) => method == "POST" && path == scope.endpoint,
            Self::DriveExport(_) => {
                method == "POST" && path == crate::drive_export_api::DRIVE_EXPORT_ENDPOINT
            }
            Self::Document(scope) => {
                (method == "POST"
                    && (path == format!("/app/api/projects/{}/events/main-push", scope.project_id)
                        || path
                            == format!(
                                "/app/api/projects/{}/events/pull-request",
                                scope.project_id
                            )))
                    || method == "GET"
                        && (path == "/app/api/projects"
                            || path
                                == format!(
                                    "/app/api/projects/{}/documents/revisions",
                                    scope.project_id
                                )
                            || path
                                == format!(
                                    "/app/api/projects/{}/documents/integrity",
                                    scope.project_id
                                )
                            || path
                                == format!("/app/api/projects/{}/section-counts", scope.project_id)
                            || path == format!("/app/api/project-surfaces/{}", scope.project_id))
            }
        }
    }

    #[must_use]
    pub fn as_seed(&self) -> Option<&SeedScope> {
        match self {
            Self::Seed(scope) => Some(scope),
            Self::Document(_) | Self::DriveExport(_) => None,
        }
    }
}

/// Payload encoded into the session cookie. Signed HMAC-SHA256 by
/// [`SessionStore::encode`] / decoded by [`SessionStore::decode`].
///
/// `role` is the DB-sourced system-wide tier — read from
/// `persons.role` at OIDC callback time, **not** from any token
/// claim. See [`docs/access-model.md`](../../../docs/access-model.md).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionData {
    /// OIDC `sub` claim — the IdP's stable identifier for the
    /// person. Rauthy / Google / etc. each use their own format.
    pub sub: String,
    /// Email from the OIDC `email` claim. Optional because some
    /// IdPs withhold it without explicit `scope=email`.
    #[serde(default)]
    pub email: Option<String>,
    /// Whether the current sign-in verified this address.
    #[serde(default)]
    pub email_verified: bool,
    /// `persons.id` from our own database — the local row we
    /// upserted after the OIDC handshake. `None` only briefly
    /// during boot-time tests that bypass the callback.
    #[serde(default)]
    pub person_id: Option<Uuid>,
    /// Original authentication time, preserved across renewal and delegation.
    #[serde(default)]
    pub authenticated_at_micros: i64,
    /// Unix epoch seconds — cookies past this time are rejected.
    pub exp: i64,
    /// System-wide tier read from `persons.role`.
    pub role: Role,
    /// Per-session CSRF token, embedded in every admin form.
    pub csrf_token: String,
    /// Which front door minted this session. `Browser` for the OIDC /
    /// password cookie flow, `Cli` for a `navigator site login` bearer token.
    #[serde(default)]
    pub source: SessionSource,
    /// Slug of the OIDC provider that authenticated this session
    /// (`portal::oauth::ProviderId::slug`), or `None` for a door with no
    /// upstream provider — the Identity Platform password form, a CLI bearer.
    ///
    /// Read on sign-out so RP-initiated logout ends the SSO session at the
    /// provider that actually holds it. Stored as the slug rather than the
    /// enum so this module keeps no dependency on the OAuth layer, and
    /// `serde(default)` so sessions minted before the field existed keep
    /// decoding — they simply fall back to the primary provider.
    #[serde(default)]
    pub provider: Option<String>,
    /// A CI-minted session's explicit capability scope. Interactive sessions
    /// leave this `None`; a CI session without it is rejected fail-closed.
    #[serde(default)]
    pub scope: Option<SessionScope>,
}

impl SessionData {
    /// Firm workspace styling follows the session's tier.
    pub(crate) fn uses_firm_workspace(&self) -> bool {
        self.role != Role::Client
    }

    /// True when `exp` has passed.
    #[must_use]
    pub fn is_expired(&self) -> bool {
        self.exp <= now_unix()
    }

    /// A CI token without an explicit capability is not a valid session.
    #[must_use]
    pub fn is_legacy_unscoped_ci(&self) -> bool {
        self.source == SessionSource::Ci && self.scope.is_none()
    }

    /// Convenience: build a session that expires in `DEFAULT_SESSION_TTL_SECS`.
    #[must_use]
    pub fn fresh(sub: impl Into<String>, role: Role) -> Self {
        Self {
            sub: sub.into(),
            email: None,
            person_id: None,
            exp: now_unix() + DEFAULT_SESSION_TTL_SECS,
            role,
            csrf_token: random_token_32(),
            source: SessionSource::Browser,
            provider: None,
            authenticated_at_micros: chrono::Utc::now().timestamp_micros(),
            email_verified: false,
            scope: None,
        }
    }
}

/// HMAC-signing store. Cheap to clone (key is `Arc`-wrapped).
#[derive(Clone)]
pub struct SessionStore {
    key: Arc<Vec<u8>>,
}

impl SessionStore {
    #[must_use]
    pub fn new(key: impl Into<Vec<u8>>) -> Self {
        Self {
            key: Arc::new(key.into()),
        }
    }

    /// Build from `SESSION_SECRET` env var. Returns `None` if unset
    /// so the binary can decide whether to fail boot or fall back to
    /// a disabled session backend.
    #[must_use]
    pub fn from_env() -> Option<Self> {
        std::env::var("SESSION_SECRET").ok().map(Self::new)
    }

    /// The signer for fingerprinted, time-bound document links
    /// ([`webapp::document_link`]), keyed by a sub-key of this secret so a
    /// link signature can never stand in for a cookie signature.
    #[must_use]
    pub fn document_link_signer(&self) -> webapp::document_link::DocumentLinkSigner {
        webapp::document_link::DocumentLinkSigner::from_secret(&self.key)
    }

    /// Sign + base64-encode arbitrary bytes into a cookie value
    /// string. Use for the pre-auth (OAuth state + PKCE verifier)
    /// cookie too.
    #[must_use]
    pub fn encode_signed_bytes(&self, payload: &[u8]) -> String {
        let body = b64().encode(payload);
        let sig = b64().encode(self.sign(body.as_bytes()));
        format!("{body}.{sig}")
    }

    /// Decode + constant-time-verify a signed cookie value, returning
    /// the original bytes. `None` on any tamper / format error.
    #[must_use]
    pub fn decode_signed_bytes(&self, raw: &str) -> Option<Vec<u8>> {
        let (body, sig_b64) = raw.rsplit_once('.')?;
        let expected_sig = b64().decode(sig_b64).ok()?;
        if !self.verify(body.as_bytes(), &expected_sig) {
            return None;
        }
        b64().decode(body).ok()
    }

    /// Sign + base64-encode `data` into a cookie value string.
    #[must_use]
    pub fn encode(&self, data: &SessionData) -> String {
        self.encode_signed_bytes(
            &serde_json::to_vec(data).expect("session data is always serializable"),
        )
    }

    /// Decode + verify a cookie value. Returns `None` on:
    /// missing separator, bad base64, bad signature (constant-time),
    /// malformed JSON, or expired payload.
    #[must_use]
    pub fn decode(&self, raw: &str) -> Option<SessionData> {
        let bytes = self.decode_signed_bytes(raw)?;
        let data: SessionData = serde_json::from_slice(&bytes).ok()?;
        // A cookie minted by the retired client impersonation names the client
        // as its subject; honoured without its read-only marker it would act
        // as them, so it is no session at all.
        let retired: RetiredClientImpersonation = serde_json::from_slice(&bytes).ok()?;
        if data.is_expired() || retired.viewing_as_dri.is_some() {
            return None;
        }
        Some(data)
    }

    fn sign(&self, payload: &[u8]) -> Vec<u8> {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC accepts any key");
        mac.update(payload);
        mac.finalize().into_bytes().to_vec()
    }

    fn verify(&self, payload: &[u8], expected_sig: &[u8]) -> bool {
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.key).expect("HMAC accepts any key");
        mac.update(payload);
        // `verify_slice` is constant-time.
        mac.verify_slice(expected_sig).is_ok()
    }
}

#[derive(Deserialize)]
struct RetiredClientImpersonation {
    #[serde(default)]
    viewing_as_dri: Option<serde::de::IgnoredAny>,
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
}

fn now_unix() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock is past epoch")
            .as_secs(),
    )
    .expect("clock fits in i64")
}

/// 32 random bytes, url-safe base64 encoded. Used for CSRF tokens
/// and OAuth state values.
#[must_use]
pub fn random_token_32() -> String {
    let buf: [u8; 32] = rand::random();
    b64().encode(buf)
}

/// Current unix epoch seconds. Public so the oauth module's
/// pre-auth cookie can compute its own expiry.
#[must_use]
pub fn now_unix_secs() -> i64 {
    now_unix()
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_session_secret_comes_from_the_environment() {
        // Nextest runs each test in its own process, so the environment is this test's alone.
        std::env::remove_var("SESSION_SECRET");
        assert!(super::SessionStore::from_env().is_none());
        std::env::set_var(
            "SESSION_SECRET",
            "synthetic-session-key-synthetic-session-key",
        );
        assert!(super::SessionStore::from_env().is_some());
    }

    /// A cookie from the retired client impersonation names the client as
    /// its subject, so it must not decode as theirs.
    #[test]
    fn a_retired_impersonation_cookie_is_no_session() {
        let store = store();
        let mut payload = serde_json::to_value(SessionData::fresh("client", Role::Client)).unwrap();
        assert!(store
            .decode(&store.encode_signed_bytes(&serde_json::to_vec(&payload).unwrap()))
            .is_some());
        payload["viewing_as_dri"] = serde_json::json!({ "actor_sub": "lawyer" });
        assert!(store
            .decode(&store.encode_signed_bytes(&serde_json::to_vec(&payload).unwrap()))
            .is_none());
    }

    use super::{
        now_unix, random_token_32, Role, SessionData, SessionSource, SessionStore,
        DEFAULT_SESSION_TTL_SECS,
    };

    fn store() -> SessionStore {
        SessionStore::new("test-key-not-for-production")
    }

    /// A document-scoped CI session may send its own Project's two notices
    /// and nothing for another Project.
    #[test]
    fn a_document_scope_posts_only_its_own_projects_notices() {
        let id = uuid::Uuid::now_v7();
        let scope = super::SessionScope::Document(super::DocumentScope {
            project_id: id,
            project_code: "sample".to_string(),
        });
        for event in ["main-push", "pull-request"] {
            let path = format!("/app/api/projects/{id}/events/{event}");
            assert!(scope.allows_request("POST", &path), "{path}");
            assert!(!scope.allows_request("GET", &path), "{path}");
            let other = format!("/app/api/projects/{}/events/{event}", uuid::Uuid::now_v7());
            assert!(!scope.allows_request("POST", &other), "{other}");
        }
        assert!(!scope.allows_request("POST", &format!("/app/api/projects/{id}/events/other")));
    }

    /// A Drive Export session starts its own export and reaches nothing else.
    #[test]
    fn a_drive_export_scope_reaches_only_its_own_endpoint() {
        let id = uuid::Uuid::now_v7();
        let scope = super::SessionScope::DriveExport(super::DriveExportScope {
            project_id: id,
            project_code: "sample".into(),
            commit_sha: "a".repeat(40),
            run_key: "7.1".into(),
        });
        assert!(scope.allows_request("POST", "/app/api/drive-export"));
        assert!(!scope.allows_request("GET", "/app/api/drive-export"));
        assert!(!scope.allows_request("GET", "/app/api/projects"));
        assert!(!scope.allows_request("GET", &format!("/app/api/projects/{id}/drive-export")));
        assert!(scope.as_seed().is_none());
        let encoded = serde_json::to_value(&scope).unwrap();
        assert_eq!(
            serde_json::from_value::<super::SessionScope>(encoded).unwrap(),
            scope
        );
    }

    #[test]
    fn fresh_session_has_expiry_in_the_future() {
        let s = SessionData::fresh("nick@neonlaw.com", Role::Admin);
        assert!(s.exp > now_unix());
        assert!(s.exp <= now_unix() + DEFAULT_SESSION_TTL_SECS);
        assert!(!s.is_expired());
        assert!(!s.csrf_token.is_empty());
        // A browser session by default; the CLI mint overrides this.
        assert_eq!(s.source, SessionSource::Browser);
    }

    #[test]
    fn source_round_trips_through_the_signed_store() {
        let store = store();
        let mut s = SessionData::fresh("x", Role::Admin);
        s.source = SessionSource::Cli;
        let decoded = store.decode(&store.encode(&s)).expect("valid token");
        assert_eq!(decoded.source, SessionSource::Cli);
    }

    #[test]
    fn legacy_payload_without_source_decodes_as_browser() {
        // A token minted before `source` existed has no such JSON field;
        // serde's default must heal it to Browser rather than failing.
        let mut v = serde_json::to_value(SessionData::fresh("x", Role::Client)).unwrap();
        v.as_object_mut().unwrap().remove("source");
        let s: SessionData = serde_json::from_value(v).unwrap();
        assert_eq!(s.source, SessionSource::Browser);
    }

    #[test]
    fn encode_then_decode_round_trips_exactly() {
        let store = store();
        let original = SessionData::fresh("nick@neonlaw.com", Role::Admin);
        let cookie = store.encode(&original);
        let decoded = store.decode(&cookie).expect("decode should succeed");
        assert_eq!(decoded, original);
    }

    #[test]
    fn decode_rejects_payload_tamper() {
        let store = store();
        let cookie = store.encode(&SessionData::fresh("libra", Role::Client));
        // Flip one byte in the body half.
        let (body, sig) = cookie.split_once('.').unwrap();
        let tampered_body: String = body
            .chars()
            .enumerate()
            .map(|(i, c)| if i == 0 { 'X' } else { c })
            .collect();
        let tampered = format!("{tampered_body}.{sig}");
        assert!(store.decode(&tampered).is_none());
    }

    #[test]
    fn decode_rejects_signature_tamper() {
        let store = store();
        let cookie = store.encode(&SessionData::fresh("libra", Role::Client));
        let (body, _) = cookie.split_once('.').unwrap();
        let forged = format!("{body}.AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert!(store.decode(&forged).is_none());
    }

    #[test]
    fn decode_rejects_cookie_signed_by_a_different_key() {
        let cookie = SessionStore::new("key-a").encode(&SessionData::fresh("libra", Role::Client));
        assert!(SessionStore::new("key-b").decode(&cookie).is_none());
    }

    #[test]
    fn decode_rejects_expired_session() {
        let store = store();
        let mut s = SessionData::fresh("libra", Role::Client);
        s.exp = now_unix() - 60; // expired 60s ago
        let cookie = store.encode(&s);
        assert!(store.decode(&cookie).is_none());
    }

    #[test]
    fn decode_rejects_garbage_input() {
        let store = store();
        assert!(store.decode("").is_none());
        assert!(store.decode("not-a-cookie").is_none());
        assert!(store.decode("only-one-part").is_none());
        assert!(store.decode("a.b.c").is_none());
    }

    #[test]
    fn random_tokens_are_unique_and_url_safe() {
        let a = random_token_32();
        let b = random_token_32();
        assert_ne!(a, b);
        // url-safe base64 of 32 bytes (no padding) = 43 chars.
        assert_eq!(a.len(), 43);
        // No `+` or `/`.
        assert!(!a.contains('+') && !a.contains('/'));
    }

    /// A seed session reaches only its one route; a document session carries
    /// no seed models at all.
    #[test]
    fn a_seed_scope_reaches_only_its_own_endpoint() {
        let seed = super::SessionScope::Seed(super::SeedScope {
            endpoint: "/app/api/seed".into(),
            models: Vec::new(),
            project_code: "sample".into(),
            dry_run_only: true,
        });
        assert!(seed.allows_request("POST", "/app/api/seed"));
        assert!(!seed.allows_request("GET", "/app/api/seed"));
        assert!(!seed.allows_request("POST", "/app/api/projects"));
        assert!(seed.as_seed().is_some_and(|scope| scope.dry_run_only));
        let document = super::SessionScope::Document(super::DocumentScope {
            project_id: uuid::Uuid::now_v7(),
            project_code: "sample".into(),
        });
        assert!(document.as_seed().is_none());
    }
}
