//! Provider-confirmed archive for a verified personal Gmail delivery.

use std::collections::HashSet;
use std::time::Duration;

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Redirect, Response};
use axum::Extension;
use base64::{engine::general_purpose, Engine as _};
use cloud::forge::ForgeService;
use serde::{Deserialize, Serialize};
use store::inbox::filing::{self, FilingEvidence, GmailPersonalTarget};
use tower_cookies::{Cookie, Cookies};
use uuid::Uuid;

use crate::admin::AdminState;
use crate::session::{now_unix_secs, random_token_32, SessionData};

const COOKIE: &str = "navigator_inbox_gmail_archive";
const CALLBACK: &str = "/app/inbox/gmail/archive/callback";
const GMAIL_SCOPE: &str = "https://www.googleapis.com/auth/gmail.modify";

const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const GMAIL_ROOT: &str = "https://gmail.googleapis.com/gmail/v1/users/me";

pub(super) struct Config {
    pub(super) client_id: String,
    pub(super) client_secret: String,
    pub(super) redirect_uri: url::Url,
    pub(super) token_endpoint: String,
    pub(super) gmail_root: String,
}

impl Config {
    fn from_env() -> Option<Self> {
        Self::for_action("NAVIGATOR_GMAIL_ARCHIVE", CALLBACK)
    }

    pub(super) fn for_action(prefix: &str, callback: &str) -> Option<Self> {
        Self::from_lookup(callback, |suffix| {
            std::env::var(format!("{prefix}_{suffix}")).ok()
        })
    }

    fn from_lookup(callback: &str, get: impl Fn(&str) -> Option<String>) -> Option<Self> {
        let client_id = get("CLIENT_ID")?;
        let client_secret = get("CLIENT_SECRET")?;
        let redirect_uri = get("REDIRECT_URI")?.parse::<url::Url>().ok()?;
        if client_id.trim().is_empty()
            || client_secret.trim().is_empty()
            || redirect_uri.scheme() != "https"
            || redirect_uri.path() != callback
            || redirect_uri.query().is_some()
            || redirect_uri.fragment().is_some()
        {
            return None;
        }
        Some(Self {
            client_id,
            client_secret,
            redirect_uri,
            token_endpoint: TOKEN_ENDPOINT.into(),
            gmail_root: GMAIL_ROOT.into(),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Consent {
    actor: Uuid,
    conversation: Uuid,
    nonce: String,
    verifier: String,
    expires: i64,
    authenticated_at_micros: i64,
}

fn consent_cookie(value: String) -> Cookie<'static> {
    Cookie::build((COOKIE, value))
        .path(CALLBACK)
        .http_only(true)
        .same_site(tower_cookies::cookie::SameSite::Lax)
        .secure(true)
        .max_age(tower_cookies::cookie::time::Duration::minutes(10))
        .build()
}

pub async fn start(
    State(state): State<AdminState>,
    session: Option<Extension<SessionData>>,
    cookies: Cookies,
    Path(conversation): Path<Uuid>,
) -> Response {
    let Some(Extension(session)) = session else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(actor) = session.person_id else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let back = format!("/app/inbox/{conversation}");
    let Some(config) = Config::from_env() else {
        return crate::inbox::redirect_error(&back, "Gmail archive authorization is unavailable.");
    };
    authorize_browser_archive(&state, actor, &session, &cookies, conversation, &config).await
}

async fn authorize_browser_archive(
    state: &AdminState,
    actor: Uuid,
    session: &SessionData,
    cookies: &Cookies,
    conversation: Uuid,
    config: &Config,
) -> Response {
    let Ok(target) =
        filing::gmail_personal_target(&state.application_store, actor, conversation).await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let consent = Consent {
        actor,
        conversation,
        nonce: random_token_32(),
        verifier: crate::oauth::pkce_verifier(),
        expires: now_unix_secs() + 600,
        authenticated_at_micros: session.authenticated_at_micros,
    };
    let bytes = serde_json::to_vec(&consent).expect("serializable consent");
    let mut authorize =
        url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth").expect("static URL");
    authorize
        .query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("redirect_uri", config.redirect_uri.as_str())
        .append_pair("response_type", "code")
        .append_pair("scope", GMAIL_SCOPE)
        .append_pair("access_type", "online")
        .append_pair("login_hint", &target.mailbox)
        .append_pair("state", &consent.nonce)
        .append_pair(
            "code_challenge",
            &crate::oauth::pkce_challenge(&consent.verifier),
        )
        .append_pair("code_challenge_method", "S256");
    cookies.add(consent_cookie(state.sessions.encode_signed_bytes(&bytes)));
    Redirect::to(authorize.as_str()).into_response()
}

#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: String,
}

#[derive(Debug, thiserror::Error)]
pub(super) enum ArchiveError {
    #[error("The selected Gmail account or Navigator mailbox access has changed.")]
    Account,
    #[error("Gmail authorization or label readback failed. Retry the archive.")]
    Provider,
    #[error("File every current Gmail message and attachment before archiving.")]
    Incomplete,
    #[error("The original Gmail message differs from the filed copy.")]
    Original,
    #[error("The filing pointers could not be verified on the Project repository’s main branch.")]
    Main,
    #[error(
        "Gmail confirmed the archive but Navigator could not record it. Retry to reconcile the result."
    )]
    Record,
}

pub async fn callback(
    State(state): State<AdminState>,
    session: Option<Extension<SessionData>>,
    cookies: Cookies,
    Query(query): Query<Callback>,
) -> Response {
    let Some(Extension(session)) = session else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let consent = cookies
        .get(COOKIE)
        .and_then(|cookie| state.sessions.decode_signed_bytes(cookie.value()))
        .and_then(|bytes| serde_json::from_slice::<Consent>(&bytes).ok());
    let Some(consent) = consent.filter(|consent| {
        consent.expires >= now_unix_secs()
            && consent.authenticated_at_micros == session.authenticated_at_micros
            && Some(consent.actor) == session.person_id
            && crate::oauth::constant_time_eq(consent.nonce.as_bytes(), query.state.as_bytes())
    }) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    cookies.remove(consent_cookie(String::new()));
    conclude(&state, &consent, Config::from_env(), query.code).await
}

/// Archive the thread when consent returned a code.
async fn conclude(
    state: &AdminState,
    consent: &Consent,
    config: Option<Config>,
    code: Option<String>,
) -> Response {
    let back = format!("/app/inbox/{}", consent.conversation);
    let (Some(config), Some(code)) = (config, code) else {
        return crate::inbox::redirect_error(&back, "Gmail authorization was not completed.");
    };
    match archive(state, &config, consent, &code).await {
        Ok(()) => Redirect::to(&back).into_response(),
        Err(error) => crate::inbox::redirect_error(&back, &error.to_string()),
    }
}

#[derive(Deserialize)]
struct AccessToken {
    access_token: String,
    scope: String,
}

#[derive(Deserialize)]
pub(super) struct GmailProfile {
    #[serde(rename = "emailAddress")]
    pub(super) email_address: String,
}

#[derive(Deserialize)]
struct Thread {
    id: String,
    messages: Vec<GmailMessage>,
}

#[derive(Deserialize)]
struct GmailMessage {
    id: String,
    #[serde(rename = "labelIds", default)]
    labels: Vec<String>,
}

#[derive(Deserialize)]
struct RawMessage {
    id: String,
    raw: String,
}

pub(super) struct Gmail {
    pub(super) http: reqwest::Client,
    pub(super) root: String,
    pub(super) token: String,
}

impl Gmail {
    async fn authorized(
        config: &Config,
        consent: &Consent,
        code: &str,
    ) -> Result<Self, ArchiveError> {
        Self::exchange(config, &consent.verifier, code, &[GMAIL_SCOPE]).await
    }

    pub(super) async fn exchange(
        config: &Config,
        verifier: &str,
        code: &str,
        expected_scopes: &[&str],
    ) -> Result<Self, ArchiveError> {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|_| ArchiveError::Provider)?;
        let token: AccessToken = http
            .post(&config.token_endpoint)
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code),
                ("client_id", &config.client_id),
                ("client_secret", &config.client_secret),
                ("redirect_uri", config.redirect_uri.as_str()),
                ("code_verifier", verifier),
            ])
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| ArchiveError::Provider)?
            .json()
            .await
            .map_err(|_| ArchiveError::Provider)?;
        let scopes: HashSet<_> = token.scope.split_ascii_whitespace().collect();
        if scopes != expected_scopes.iter().copied().collect() || token.access_token.is_empty() {
            return Err(ArchiveError::Provider);
        }
        Ok(Self {
            http,
            root: config.gmail_root.clone(),
            token: token.access_token,
        })
    }

    pub(super) async fn read<T: serde::de::DeserializeOwned>(
        &self,
        path: &str,
        params: &[(&str, &str)],
    ) -> Result<T, ArchiveError> {
        self.http
            .get(format!("{}/{path}", self.root))
            .query(params)
            .bearer_auth(&self.token)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| ArchiveError::Provider)?
            .json()
            .await
            .map_err(|_| ArchiveError::Provider)
    }

    async fn thread(&self, id: &str) -> Result<Thread, ArchiveError> {
        if !valid_id(id) {
            return Err(ArchiveError::Provider);
        }
        let thread: Thread = self
            .read(&format!("threads/{id}"), &[("format", "minimal")])
            .await?;
        if thread.id != id || thread.messages.iter().any(|message| !valid_id(&message.id)) {
            return Err(ArchiveError::Provider);
        }
        Ok(thread)
    }

    async fn raw(&self, id: &str) -> Result<Vec<u8>, ArchiveError> {
        if !valid_id(id) {
            return Err(ArchiveError::Provider);
        }
        let message: RawMessage = self
            .read(&format!("messages/{id}"), &[("format", "raw")])
            .await?;
        if message.id != id {
            return Err(ArchiveError::Provider);
        }
        general_purpose::URL_SAFE_NO_PAD
            .decode(&message.raw)
            .or_else(|_| general_purpose::URL_SAFE.decode(&message.raw))
            .map_err(|_| ArchiveError::Original)
    }

    async fn remove_inbox(&self, ids: &[String]) -> Result<(), ArchiveError> {
        if ids.is_empty() {
            return Ok(());
        }
        self.http
            .post(format!("{}/messages/batchModify", self.root))
            .bearer_auth(&self.token)
            .json(&serde_json::json!({"ids": ids, "removeLabelIds": ["INBOX"]}))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| ArchiveError::Provider)?;
        Ok(())
    }
}

pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn verified_ids(thread: &Thread, verified: &HashSet<String>) -> Result<Vec<String>, ArchiveError> {
    let current: Vec<_> = thread
        .messages
        .iter()
        .filter(|message| !message.labels.iter().any(|label| label == "DRAFT"))
        .collect();
    if current.is_empty()
        || current.len() != verified.len()
        || !current.iter().all(|message| verified.contains(&message.id))
    {
        return Err(ArchiveError::Incomplete);
    }
    Ok(current
        .into_iter()
        .filter(|message| message.labels.iter().any(|label| label == "INBOX"))
        .map(|message| message.id.clone())
        .collect())
}

async fn archive(
    state: &AdminState,
    config: &Config,
    consent: &Consent,
    code: &str,
) -> Result<(), ArchiveError> {
    let actor = consent.actor;
    let db = &state.application_store;
    let target = filing::gmail_personal_target(db, actor, consent.conversation)
        .await
        .map_err(|_| ArchiveError::Account)?;
    let user = store::persons::find_by_id(db, actor)
        .await
        .map_err(|_| ArchiveError::Account)?
        .ok_or(ArchiveError::Account)?;
    let gmail = Gmail::authorized(config, consent, code).await?;
    archive_verified(state, actor, user.role, &target, &gmail).await
}

async fn archive_verified(
    state: &AdminState,
    actor: Uuid,
    role: store::persons::Role,
    target: &GmailPersonalTarget,
    gmail: &Gmail,
) -> Result<(), ArchiveError> {
    let db = &state.application_store;
    let profile: GmailProfile = gmail.read("profile", &[]).await?;
    if !profile.email_address.eq_ignore_ascii_case(&target.mailbox) {
        return Err(ArchiveError::Account);
    }
    let thread = gmail.thread(&target.thread_id).await?;
    let mut provider_ids = HashSet::new();
    let mut navigator_ids = HashSet::new();
    for provider in thread
        .messages
        .iter()
        .filter(|message| !message.labels.iter().any(|label| label == "DRAFT"))
    {
        let raw = gmail.raw(&provider.id).await?;
        let message_id = verified_message(state, target, actor, role, &raw).await?;
        if !navigator_ids.insert(message_id) || !provider_ids.insert(provider.id.clone()) {
            return Err(ArchiveError::Incomplete);
        }
    }
    let current_target = filing::gmail_personal_target(db, actor, target.conversation.id)
        .await
        .map_err(|_| ArchiveError::Account)?;
    if current_target.mailbox != target.mailbox
        || current_target.thread_id != target.thread_id
        || current_target.conversation.project_id != target.conversation.project_id
    {
        return Err(ArchiveError::Account);
    }
    let current = gmail.thread(&target.thread_id).await?;
    let changes = verified_ids(&current, &provider_ids)?;
    for chunk in changes.chunks(1_000) {
        gmail.remove_inbox(chunk).await?;
    }
    let confirmed = gmail.thread(&target.thread_id).await?;
    let confirmed_ids: HashSet<_> = confirmed
        .messages
        .into_iter()
        .filter(|message| {
            !message
                .labels
                .iter()
                .any(|label| label == "INBOX" || label == "DRAFT")
        })
        .map(|message| message.id)
        .collect();
    if !provider_ids.is_subset(&confirmed_ids) {
        return Err(ArchiveError::Provider);
    }
    let ids: Vec<_> = navigator_ids.into_iter().collect();
    filing::record_gmail_archive(actor, target.conversation.id, &ids)
        .await
        .map_err(|_| ArchiveError::Record)
}

async fn verified_message(
    state: &AdminState,
    target: &GmailPersonalTarget,
    actor: Uuid,
    role: store::persons::Role,
    raw: &[u8],
) -> Result<Uuid, ArchiveError> {
    let parsed = crate::eml_filing::parse_eml(raw, Some(&target.mailbox))
        .map_err(|_| ArchiveError::Original)?;
    let mut candidates = target.messages.iter().filter(|message| {
        message.provider_message_id.as_deref() == Some(parsed.message_ref.as_str())
    });
    let message = candidates.next().ok_or(ArchiveError::Incomplete)?;
    if candidates.next().is_some() {
        return Err(ArchiveError::Incomplete);
    }
    let digest = store::assets::sha256_hex(raw);
    let key = message
        .raw_storage_key
        .as_deref()
        .ok_or(ArchiveError::Original)?;
    let archived = state
        .storage
        .get(key)
        .await
        .map_err(|_| ArchiveError::Original)?;
    if store::assets::sha256_hex(&archived.bytes) != digest {
        return Err(ArchiveError::Original);
    }
    let receipt = filing::message_filing(
        &state.application_store,
        actor,
        role,
        &target.conversation,
        message,
    )
    .await
    .map_err(|_| ArchiveError::Incomplete)?
    .evidence
    .ok_or(ArchiveError::Incomplete)?;
    if parsed.attachments.iter().any(|part| {
        let sha = store::assets::sha256_hex(&part.bytes);
        !receipt
            .attachments
            .iter()
            .any(|asset| asset.sha256_hex == sha)
    }) {
        return Err(ArchiveError::Incomplete);
    }
    if let Some(asset) = &receipt.original {
        if asset.sha256_hex != digest {
            return Err(ArchiveError::Original);
        }
        verify_main(state, &receipt, asset).await?;
    }
    Ok(message.id)
}

async fn verify_main(
    state: &AdminState,
    evidence: &FilingEvidence,
    original: &store::assets::Asset,
) -> Result<(), ArchiveError> {
    let project = &evidence.project;
    let recorded = project
        .repository_url
        .as_deref()
        .ok_or(ArchiveError::Main)?;
    let private_github = recorded.starts_with("https://github.com/")
        || recorded.starts_with("ssh://git@github.com/")
        || recorded.starts_with("git@github.com:");
    if private_github {
        let provider = cloud::forge::GitHubForge::from_env().map_err(|_| ArchiveError::Main)?;
        let main = provider
            .private_main_sha(&project.code, recorded)
            .await
            .map_err(|_| ArchiveError::Main)?
            .ok_or(ArchiveError::Main)?;
        for asset in std::iter::once(original).chain(&evidence.attachments) {
            let path = pointer_path(asset)?;
            let raw = provider
                .read_file_at(&project.code, &path, Some(&main))
                .await
                .map_err(|_| ArchiveError::Main)?;
            check_pointer(raw.as_deref(), asset)?;
        }
    } else {
        let provider = store::project_surfaces::forgejo_for_project(
            &state.application_store,
            project.id,
            state.runtime_kms.as_ref(),
            |key| std::env::var(key).ok(),
        )
        .await
        .map_err(|_| ArchiveError::Main)?;
        if !provider.verify_repository_url(&project.code, recorded) {
            return Err(ArchiveError::Main);
        }
        let main = provider
            .head_commit_sha(&project.code)
            .await
            .map_err(|_| ArchiveError::Main)?
            .ok_or(ArchiveError::Main)?;
        for asset in std::iter::once(original).chain(&evidence.attachments) {
            let path = pointer_path(asset)?;
            let raw = provider
                .read_file_at(&project.code, &path, Some(&main))
                .await
                .map_err(|_| ArchiveError::Main)?;
            check_pointer(raw.as_deref(), asset)?;
        }
    }
    Ok(())
}

fn pointer_path(asset: &store::assets::Asset) -> Result<String, ArchiveError> {
    let slug = asset
        .slug
        .as_deref()
        .filter(|slug| {
            !slug.is_empty()
                && slug.split('/').all(|part| {
                    !part.is_empty()
                        && part != "."
                        && part != ".."
                        && part
                            .bytes()
                            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
                })
        })
        .ok_or(ArchiveError::Main)?;
    Ok(format!("blobs/{slug}.yaml"))
}

fn check_pointer(content: Option<&str>, asset: &store::assets::Asset) -> Result<(), ArchiveError> {
    let pointer = content
        .and_then(|raw| store::document_pointers::DocumentPointer::from_yaml(raw).ok())
        .ok_or(ArchiveError::Main)?;
    let version = pointer.current_version;
    if version.asset_id != asset.id
        || version.sha256 != asset.sha256_hex
        || version.size_bytes != asset.byte_size
    {
        return Err(ArchiveError::Main);
    }
    Ok(())
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn a_new_reply_blocks_archiving_and_a_draft_does_not() {
        let provider = |id: &str, label: &str| GmailMessage {
            id: id.into(),
            labels: vec![label.into()],
        };
        let verified = HashSet::from(["first".to_string()]);
        let mut thread = Thread {
            id: "thread".into(),
            messages: vec![provider("first", "INBOX"), provider("draft", "DRAFT")],
        };
        assert_eq!(verified_ids(&thread, &verified).unwrap(), ["first"]);
        thread.messages.push(provider("later", "INBOX"));
        assert!(matches!(
            verified_ids(&thread, &verified),
            Err(ArchiveError::Incomplete)
        ));
        thread.messages.pop();
        thread.messages[0].labels.clear();
        assert!(verified_ids(&thread, &verified).unwrap().is_empty());
    }

    const SYNTHETIC_EMAIL: &[u8] = b"From: Sender <sender@example.test>\r\nTo: owner@example.test\r\nMessage-ID: <verified@example.test>\r\nSubject: Synthetic receipt\r\nDate: Wed, 30 Sep 2026 11:00:00 +0000\r\n\r\nSynthetic receipt.\r\n";
    const SYNTHETIC_DATE: &str = "2026-09-30T11:00:00Z";

    pub(crate) struct ArchiveFixture {
        pub(crate) state: AdminState,
        pub(crate) owner: Uuid,
        pub(crate) project: Uuid,
        pub(crate) target: GmailPersonalTarget,
    }

    pub(crate) async fn archive_fixture(
        db: store::application_store::ApplicationStore,
    ) -> ArchiveFixture {
        use store::persons::{self, NewPerson, Role};

        let actor = persons::create(
            &db,
            &NewPerson::with_role("Synthetic Owner", "owner@example.test", Role::Owner),
        )
        .await
        .unwrap();
        persons::set_email_confirmed(&db, actor.id, true)
            .await
            .unwrap();
        let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, "gmail-test").await;
        store::firms::ensure_membership(
            &db,
            &store::firms::NewPersonFirmRole {
                person_id: actor.id,
                firm_id: firm,
                membership: store::firms::FirmMembership::Lawyer,
                is_dri: false,
            },
        )
        .await
        .unwrap();
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "Synthetic Archive").await;
        store::projects::add_participation(
            &db,
            project.id,
            actor.id,
            store::projects::participation_for_role(Role::Owner),
        )
        .await
        .unwrap();
        let mailbox =
            store::inbox::mailboxes::ensure_personal_mailbox(&db, actor.id, firm, &actor.email)
                .await
                .unwrap();
        let mut state = crate::expense_forms::tests::admin_state(db.clone()).await;
        state.storage = std::sync::Arc::new(store::test_support::MemoryStorage::default());
        let key = "mail/synthetic-archive.eml";
        state
            .storage
            .put(key, SYNTHETIC_EMAIL, "message/rfc822")
            .await
            .unwrap();
        let incoming = store::inbox::IngestInbound {
            firm_id: firm,
            project_id: None,
            brand_key: None,
            interaction_type: None,
            provider_post_id: None,
            parent_provider_message_id: None,
            visibility: None,
            channel: store::inbox::channel::EMAIL,
            provider_account: &actor.email,
            provider_message_id: "verified@example.test",
            provider_thread_ref: Some("gmail:thread"),
            external_address: "sender@example.test",
            external_name: None,
            subject: Some("Synthetic receipt"),
            body: "Synthetic receipt.",
            source_page: None,
            source_channel: None,
            matter_consent: false,
            promotional_opt_in: false,
            email_conversation_id: None,
            attachments: Vec::new(),
            occurred_at: SYNTHETIC_DATE,
            raw_storage_key: Some(key),
        };
        let imported = store::inbox::ingest_mailbox(&db, &incoming, mailbox.id, None, &[])
            .await
            .unwrap();
        let target = filing::gmail_personal_target(&db, actor.id, imported.conversation_id)
            .await
            .unwrap();
        ArchiveFixture {
            state,
            owner: actor.id,
            project: project.id,
            target,
        }
    }

    async fn file_synthetic_message(fixture: &ArchiveFixture) {
        use store::communications::{self, IngestArgs};

        let source = format!("inbox:{}", fixture.target.messages[0].id);
        communications::ingest(
            &fixture.state.application_store,
            &IngestArgs {
                project_id: fixture.project,
                channel: communications::channel::EMAIL_INBOUND,
                direction: communications::direction::INTERNAL,
                author_person_id: None,
                counterparty: Some("sender@example.test"),
                subject: Some("Synthetic receipt"),
                body: "Synthetic receipt.",
                source_ref: Some(&source),
                asset_id: None,
                occurred_at: SYNTHETIC_DATE,
            },
        )
        .await
        .unwrap();
        let proof = filing::message_filing(
            &fixture.state.application_store,
            fixture.owner,
            store::persons::Role::Owner,
            &fixture.target.conversation,
            &fixture.target.messages[0],
        )
        .await
        .unwrap();
        assert_eq!(proof.status, filing::FilingStatus::OnFile);
    }

    async fn synthetic_gmail() -> (wiremock::MockServer, Gmail) {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/users/me/profile"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "emailAddress": "owner@example.test",
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/messages/verified"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "verified", "raw": general_purpose::URL_SAFE_NO_PAD.encode(SYNTHETIC_EMAIL),
            })))
            .mount(&server)
            .await;
        let gmail = Gmail {
            http: reqwest::Client::new(),
            root: format!("{}/users/me", server.uri()),
            token: "synthetic".into(),
        };
        (server, gmail)
    }

    async fn archive_synthetic(
        fixture: &ArchiveFixture,
        gmail: &Gmail,
    ) -> Result<(), ArchiveError> {
        archive_verified(
            &fixture.state,
            fixture.owner,
            store::persons::Role::Owner,
            &fixture.target,
            gmail,
        )
        .await
    }

    async fn synthetic_filing_approval(
        fixture: &ArchiveFixture,
    ) -> store::inbox_triage::FilingApproval {
        use store::inbox_triage::{
            self, FilingApproval, NewInboxTriage, PrivilegeLabel, TriageDisposition,
            RULES_ONLY_PROMPT,
        };

        let db = &fixture.state.application_store;
        let message_id = fixture.target.messages[0].id;
        let review = inbox_triage::record(
            db,
            &NewInboxTriage {
                message_id,
                firm_id: fixture.target.conversation.firm_id,
                suggested_project_id: Some(fixture.project),
                project_confidence: None,
                privilege: PrivilegeLabel::Uncertain,
                privilege_confidence: None,
                rationale: None,
                model_id: None,
                prompt_version: RULES_ONLY_PROMPT.into(),
                raw_output: None,
                disposition: TriageDisposition::NeedsHuman,
                labeled_example: false,
            },
        )
        .await
        .unwrap();
        FilingApproval {
            triage_id: review.id,
            message_id,
            project_id: fixture.project,
            approved_by: fixture.owner,
            review_revision: review.updated_at,
            assignment_id: None,
        }
    }

    async fn mock_archive_after_filing(server: &wiremock::MockServer) {
        use wiremock::{
            matchers::{body_json, method, path},
            Mock, ResponseTemplate,
        };

        let reads = std::sync::atomic::AtomicUsize::new(0);
        Mock::given(method("GET"))
            .and(path("/users/me/threads/thread"))
            .respond_with(move |_: &wiremock::Request| {
                let count = reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let labels = if count < 4 { vec!["INBOX"] } else { vec![] };
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": "thread", "messages": [{"id": "verified", "labelIds": labels}],
                }))
            })
            .expect(8)
            .mount(server)
            .await;
        Mock::given(method("POST"))
            .and(path("/users/me/messages/batchModify"))
            .and(body_json(
                serde_json::json!({"ids":["verified"],"removeLabelIds":["INBOX"]}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(server)
            .await;
    }

    #[tokio::test]
    async fn gmail_archive_waits_for_approved_filing_and_survives_retry() {
        use store::inbox_triage::{self, FilingApproval};

        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db).await;
            let (server, gmail) = synthetic_gmail().await;
            mock_archive_after_filing(&server).await;
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Incomplete)
            ));
            let db = &fixture.state.application_store;
            let approval = synthetic_filing_approval(&fixture).await;
            let stale = FilingApproval {
                review_revision: approval.review_revision - chrono::TimeDelta::seconds(1),
                ..approval
            };
            let alternate = store::test_support::seed_project_on_firm(
                db,
                Some(fixture.target.conversation.firm_id),
                "Synthetic Alternate Destination",
            )
            .await;
            store::projects::add_participation(
                db,
                alternate.id,
                fixture.owner,
                store::projects::participation_for_role(store::persons::Role::Owner),
            )
            .await
            .unwrap();
            let wrong_destination = FilingApproval {
                project_id: alternate.id,
                ..approval
            };
            for rejected in [&stale, &wrong_destination] {
                assert!(matches!(
                    inbox_triage::file_approved_message(db, rejected).await,
                    Err(store::inbox::InboxError::NotFound)
                ));
            }
            assert!(store::communications::for_project(db, alternate.id)
                .await
                .unwrap()
                .is_empty());
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Incomplete)
            ));
            assert!(store::communications::for_project(db, fixture.project)
                .await
                .unwrap()
                .is_empty());
            let filed = inbox_triage::file_approved_message(db, &approval)
                .await
                .unwrap();
            assert_eq!(
                inbox_triage::file_approved_message(db, &approval)
                    .await
                    .unwrap(),
                filed
            );
            let communications = store::communications::for_project(db, fixture.project)
                .await
                .unwrap();
            assert_eq!(communications.len(), 1);
            assert_eq!(communications[0].id, filed);
            assert_eq!(
                communications[0].direction,
                store::communications::direction::INTERNAL
            );
            archive_synthetic(&fixture, &gmail).await.unwrap();
            archive_synthetic(&fixture, &gmail).await.unwrap();
            let recorded = filing::gmail_personal_target(
                &fixture.state.application_store,
                fixture.owner,
                fixture.target.conversation.id,
            )
            .await
            .unwrap();
            assert!(recorded.messages[0].gmail_archived_at.is_some());
        })
        .await;
    }

    /// Consent archives the thread and returns to it. A message whose
    /// attachment has no filed copy is not verified.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn consent_archives_the_thread_and_every_attachment_must_be_filed() {
        use wiremock::{
            matchers::{method, path},
            Mock, ResponseTemplate,
        };

        store::test_support::with_native_application_fixture(|db, pg| async move {
            let fixture = archive_fixture(db.clone()).await;
            file_synthetic_message(&fixture).await;
            let (server, _) = synthetic_gmail().await;
            Mock::given(method("POST"))
                .and(path("/token"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "access_token": "synthetic", "scope": GMAIL_SCOPE,
                })))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/users/me/threads/thread"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": "thread", "messages": [{"id": "verified", "labelIds": []}],
                })))
                .mount(&server)
                .await;
            let config = Config {
                client_id: "test-client".into(),
                client_secret: "test-only".into(),
                redirect_uri: url::Url::parse("https://example.test/callback").unwrap(),
                token_endpoint: format!("{}/token", server.uri()),
                gmail_root: format!("{}/users/me", server.uri()),
            };
            let conversation = fixture.target.conversation.id;
            let consent = Consent {
                actor: fixture.owner,
                conversation,
                nonce: String::new(),
                verifier: crate::oauth::pkce_verifier(),
                expires: 0,
                authenticated_at_micros: 0,
            };
            let code = Some("synthetic-code".to_owned());
            let archived = conclude(&fixture.state, &consent, Some(config), code).await;
            assert_eq!(
                archived.headers()["location"],
                format!("/app/inbox/{conversation}").as_str()
            );

            let message = &fixture.target.messages[0];
            let filed = store::documents::ingest_bytes(
                &db,
                &fixture.state.storage,
                &store::documents::IngestArgs {
                    project_id: fixture.project,
                    source: "upload",
                    filename: "paper.pdf",
                    kind: "unclassified",
                    content_type: "application/pdf",
                    description: None,
                    visibility: store::documents::visibility::INTERNAL,
                    secondary_storage_key: None,
                },
                b"%PDF synthetic",
            )
            .await
            .unwrap();
            sqlx::query("UPDATE asset SET source_message_id=$2 WHERE id=$1")
                .bind(filed.asset_id)
                .bind(message.id.to_string())
                .execute(pg.pool())
                .await
                .unwrap();
            sqlx::query(
                "INSERT INTO inbox_message_asset (id,firm_id,message_id,asset_id,filename,position,sha256,inserted_at)
                 VALUES ($1,$2,$3,$4,'paper.pdf',0,$5,now())",
            )
            .bind(Uuid::now_v7())
            .bind(fixture.target.conversation.firm_id)
            .bind(message.id)
            .bind(filed.asset_id)
            .bind(store::assets::sha256_hex(b"%PDF synthetic"))
            .execute(pg.pool())
            .await
            .unwrap();
            for (content, on_file) in [("%PDF synthetic", true), ("%PDF replaced", false)] {
                let raw = format!(
                    "From: Sender <sender@example.test>\r\nTo: owner@example.test\r\n\
                     Message-ID: <verified@example.test>\r\nSubject: Synthetic receipt\r\n\
                     Date: Wed, 30 Sep 2026 11:00:00 +0000\r\nMIME-Version: 1.0\r\n\
                     Content-Type: multipart/mixed; boundary=part\r\n\r\n\
                     --part\r\nContent-Type: text/plain\r\n\r\nSynthetic receipt.\r\n\
                     --part\r\nContent-Type: application/pdf; name=paper.pdf\r\n\
                     Content-Disposition: attachment; filename=paper.pdf\r\n\r\n\
                     {content}\r\n--part--\r\n"
                );
                let key = message.raw_storage_key.as_deref().unwrap();
                fixture
                    .state
                    .storage
                    .put(key, raw.as_bytes(), "message/rfc822")
                    .await
                    .unwrap();
                let verified = verified_message(
                    &fixture.state,
                    &fixture.target,
                    fixture.owner,
                    store::persons::Role::Owner,
                    raw.as_bytes(),
                )
                .await;
                assert_eq!(verified.is_ok(), on_file);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn archive_keeps_a_late_reply_in_gmail_and_handles_provider_failure() {
        use wiremock::{
            matchers::{method, path},
            Mock, ResponseTemplate,
        };

        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db).await;
            file_synthetic_message(&fixture).await;
            let (server, gmail) = synthetic_gmail().await;
            let reads = std::sync::atomic::AtomicUsize::new(0);
            Mock::given(method("GET"))
                .and(path("/users/me/threads/thread"))
                .respond_with(move |_: &wiremock::Request| {
                    let count = reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if count > 1 {
                        return ResponseTemplate::new(503);
                    }
                    let mut messages =
                        vec![serde_json::json!({"id": "verified", "labelIds": ["INBOX"]})];
                    if count == 1 {
                        messages.push(serde_json::json!({"id": "late", "labelIds": ["INBOX"]}));
                    }
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "id": "thread", "messages": messages,
                    }))
                })
                .expect(3)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/users/me/messages/batchModify"))
                .respond_with(ResponseTemplate::new(204))
                .expect(0)
                .mount(&server)
                .await;
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Incomplete)
            ));
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Provider)
            ));
            let current = filing::gmail_personal_target(
                &fixture.state.application_store,
                fixture.owner,
                fixture.target.conversation.id,
            )
            .await
            .unwrap();
            assert!(current.messages[0].gmail_archived_at.is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn archive_consent_is_bound_to_the_mailbox_owner_and_browser_session() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db).await;
            let config = Config {
                client_id: "test-client".into(),
                client_secret: "test-only".into(),
                redirect_uri: url::Url::parse(
                    "https://example.test/app/inbox/gmail/archive/callback",
                )
                .unwrap(),
                token_endpoint: TOKEN_ENDPOINT.into(),
                gmail_root: GMAIL_ROOT.into(),
            };
            let mut session = SessionData::fresh("owner@example.test", store::persons::Role::Owner);
            session.person_id = Some(fixture.owner);
            let cookie_jar = Cookies::default();
            let conversation = fixture.target.conversation.id;
            let redirected = authorize_browser_archive(
                &fixture.state,
                fixture.owner,
                &session,
                &cookie_jar,
                conversation,
                &config,
            )
            .await;
            assert_eq!(redirected.status(), StatusCode::SEE_OTHER);
            let redirect =
                url::Url::parse(redirected.headers()["location"].to_str().unwrap()).unwrap();
            let state = redirect
                .query_pairs()
                .find(|(key, _)| key == "state")
                .map(|(_, nonce)| nonce.into_owned())
                .unwrap();
            let cookie = cookie_jar.get(COOKIE).unwrap();
            assert_eq!(cookie.path(), Some(CALLBACK));
            assert_eq!(cookie.http_only(), Some(true));
            assert_eq!(cookie.secure(), Some(true));
            let different_actor = Uuid::now_v7();
            let denied = authorize_browser_archive(
                &fixture.state,
                different_actor,
                &session,
                &Cookies::default(),
                conversation,
                &config,
            )
            .await;
            assert_eq!(denied.status(), StatusCode::NOT_FOUND);
            let mut reauthenticated = session.clone();
            reauthenticated.authenticated_at_micros += 1;
            let denial = callback(
                State(fixture.state.clone()),
                Some(Extension(reauthenticated)),
                cookie_jar.clone(),
                Query(Callback {
                    code: None,
                    state: state.clone(),
                }),
            )
            .await;
            assert_eq!(denial.status(), StatusCode::NOT_FOUND);
            let canceled = callback(
                State(fixture.state),
                Some(Extension(session)),
                cookie_jar.clone(),
                Query(Callback { code: None, state }),
            )
            .await;
            assert_eq!(canceled.status(), StatusCode::SEE_OTHER);
            assert!(canceled.headers()["location"]
                .to_str()
                .unwrap()
                .contains(conversation.to_string().as_str()));
            assert!(cookie_jar.get(COOKIE).is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn filing_pointer_must_match_the_exact_asset_revision() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let id = store::test_support::seed_body_asset(&db, SYNTHETIC_EMAIL).await;
            let mut asset = store::assets::find_by_id(&db, id).await.unwrap().unwrap();
            let missing_path = pointer_path(&asset);
            assert!(matches!(missing_path, Err(ArchiveError::Main)));
            asset.slug = Some("email/synthetic-receipt.eml".into());
            assert_eq!(pointer_path(&asset).unwrap(), "blobs/email/synthetic-receipt.eml.yaml");
            let pointer = format!(
                "kind: filing\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {}\n  created_at: {SYNTHETIC_DATE}\n  sha256: {}\n  size_bytes: {}\n",
                asset.id, asset.sha256_hex, asset.byte_size,
            );
            check_pointer(Some(&pointer), &asset).unwrap();
            assert!(matches!(check_pointer(None, &asset), Err(ArchiveError::Main)));
            asset.byte_size += 1;
            assert!(matches!(check_pointer(Some(&pointer), &asset), Err(ArchiveError::Main)));
        })
        .await;
    }

    #[tokio::test]
    async fn gmail_archive_mutation_removes_only_inbox_from_verified_ids() {
        use wiremock::{
            matchers::{body_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/users/me/messages/batchModify"))
            .and(body_json(
                serde_json::json!({"ids":["verified"],"removeLabelIds":["INBOX"]}),
            ))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let gmail = Gmail {
            http: reqwest::Client::new(),
            root: format!("{}/users/me", server.uri()),
            token: "synthetic".into(),
        };
        gmail.remove_inbox(&["verified".into()]).await.unwrap();
        gmail.remove_inbox(&[]).await.unwrap();
    }

    fn lookup(redirect: &str) -> impl Fn(&str) -> Option<String> + '_ {
        move |key| {
            let settings = [
                ("CLIENT_ID", "test-client"),
                ("CLIENT_SECRET", "test-only"),
                ("REDIRECT_URI", redirect),
            ];
            let setting = settings.iter().find(|(name, _)| *name == key);
            setting.map(|(_, value)| (*value).into())
        }
    }

    /// Archive authorization runs only with a complete client and an HTTPS
    /// redirect to the exact callback, with no query or fragment.
    #[test]
    fn archive_config_requires_a_client_and_the_exact_https_callback() {
        let config = Config::from_lookup(
            CALLBACK,
            lookup("https://example.test/app/inbox/gmail/archive/callback"),
        )
        .unwrap();
        assert_eq!(config.client_id, "test-client");
        assert_eq!(config.token_endpoint, TOKEN_ENDPOINT);
        assert_eq!(config.gmail_root, GMAIL_ROOT);
        for redirect in [
            "http://example.test/app/inbox/gmail/archive/callback",
            "https://example.test/app/inbox/other",
            "https://example.test/app/inbox/gmail/archive/callback?next=1",
            "https://example.test/app/inbox/gmail/archive/callback#top",
            "not a url",
        ] {
            assert!(
                Config::from_lookup(CALLBACK, lookup(redirect)).is_none(),
                "{redirect}"
            );
        }
        let blank_secret = |key: &str| {
            (key == "CLIENT_SECRET")
                .then(|| " ".to_string())
                .or_else(|| lookup("https://example.test/app/inbox/gmail/archive/callback")(key))
        };
        assert!(Config::from_lookup(CALLBACK, blank_secret).is_none());
        assert!(Config::from_lookup(CALLBACK, |_| None).is_none());
    }

    fn gmail_at(server: &wiremock::MockServer) -> Gmail {
        Gmail {
            http: reqwest::Client::new(),
            root: format!("{}/users/me", server.uri()),
            token: "synthetic".into(),
        }
    }

    /// Provider reads accept only well-formed ids and the exact object
    /// asked for; a refusal or an undecodable original is never trusted.
    #[tokio::test]
    async fn gmail_reads_check_ids_and_decode_the_original() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let body = |value: serde_json::Value| ResponseTemplate::new(200).set_body_json(value);
        for (route, response) in [
            (
                "/users/me/threads/other",
                body(serde_json::json!({"id": "else", "messages": []})),
            ),
            (
                "/users/me/threads/badmsg",
                body(serde_json::json!({"id": "badmsg", "messages": [{"id": "a b"}]})),
            ),
            ("/users/me/threads/down", ResponseTemplate::new(500)),
            (
                "/users/me/messages/swapped",
                body(serde_json::json!({"id": "else", "raw": ""})),
            ),
            (
                "/users/me/messages/garbled",
                body(serde_json::json!({"id": "garbled", "raw": "*"})),
            ),
            (
                "/users/me/messages/padded",
                body(serde_json::json!({
                    "id": "padded", "raw": general_purpose::URL_SAFE.encode(b"ab"),
                })),
            ),
        ] {
            Mock::given(method("GET"))
                .and(path(route))
                .respond_with(response)
                .mount(&server)
                .await;
        }
        Mock::given(method("POST"))
            .and(path("/users/me/messages/batchModify"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let gmail = gmail_at(&server);
        for id in ["", "a/b", "other", "badmsg", "down"] {
            assert!(
                matches!(gmail.thread(id).await, Err(ArchiveError::Provider)),
                "{id}"
            );
        }
        assert!(matches!(
            gmail.raw("a b").await,
            Err(ArchiveError::Provider)
        ));
        assert!(matches!(
            gmail.raw("swapped").await,
            Err(ArchiveError::Provider)
        ));
        assert!(matches!(
            gmail.raw("garbled").await,
            Err(ArchiveError::Original)
        ));
        assert_eq!(gmail.raw("padded").await.unwrap(), b"ab");
        assert!(matches!(
            gmail.remove_inbox(&["verified".into()]).await,
            Err(ArchiveError::Provider)
        ));
        assert!(!valid_id(&"a".repeat(129)));
    }

    /// The routes refuse a browser without a Navigator person, and the
    /// callback refuses a browser that carries no signed consent.
    #[tokio::test]
    async fn archive_routes_refuse_requests_without_a_person_or_consent() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db).await;
            let conversation = fixture.target.conversation.id;
            let anonymous = start(
                State(fixture.state.clone()),
                None,
                Cookies::default(),
                Path(conversation),
            )
            .await;
            assert_eq!(anonymous.status(), StatusCode::NOT_FOUND);
            let personless = SessionData::fresh("owner@example.test", store::persons::Role::Owner);
            let denied = start(
                State(fixture.state.clone()),
                Some(Extension(personless)),
                Cookies::default(),
                Path(conversation),
            )
            .await;
            assert_eq!(denied.status(), StatusCode::NOT_FOUND);
            let mut session = SessionData::fresh("owner@example.test", store::persons::Role::Owner);
            session.person_id = Some(fixture.owner);
            assert!(Config::from_env().is_none(), "the test host has no client");
            let unconfigured = start(
                State(fixture.state.clone()),
                Some(Extension(session.clone())),
                Cookies::default(),
                Path(conversation),
            )
            .await;
            assert_eq!(unconfigured.status(), StatusCode::SEE_OTHER);
            assert!(unconfigured.headers()["location"]
                .to_str()
                .unwrap()
                .contains("error="));
            for session in [None, Some(Extension(session))] {
                let refused = callback(
                    State(fixture.state.clone()),
                    session,
                    Cookies::default(),
                    Query(Callback {
                        code: Some("code".into()),
                        state: "nonce".into(),
                    }),
                )
                .await;
                assert_eq!(refused.status(), StatusCode::NOT_FOUND);
            }
        })
        .await;
    }

    /// The code exchange must return exactly the Gmail modify scope before
    /// any mailbox read, and only the mailbox owner can archive.
    #[tokio::test]
    async fn archive_exchanges_the_code_for_exactly_the_modify_scope() {
        use wiremock::{
            matchers::{method, path},
            Mock, ResponseTemplate,
        };
        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db).await;
            let (server, _) = synthetic_gmail().await;
            Mock::given(method("GET"))
                .and(path("/users/me/threads/thread"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": "thread", "messages": [{"id": "verified", "labelIds": ["INBOX"]}],
                })))
                .mount(&server)
                .await;
            let scopes = std::sync::atomic::AtomicUsize::new(0);
            Mock::given(method("POST"))
                .and(path("/token"))
                .respond_with(move |_: &wiremock::Request| {
                    let scope = match scopes.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
                        0 => return ResponseTemplate::new(400),
                        1 => format!("{GMAIL_SCOPE} openid"),
                        _ => GMAIL_SCOPE.to_string(),
                    };
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({
                        "access_token": "synthetic", "scope": scope,
                    }))
                })
                .mount(&server)
                .await;
            let config = Config {
                client_id: "test-client".into(),
                client_secret: "test-only".into(),
                redirect_uri: url::Url::parse(
                    "https://example.test/app/inbox/gmail/archive/callback",
                )
                .unwrap(),
                token_endpoint: format!("{}/token", server.uri()),
                gmail_root: format!("{}/users/me", server.uri()),
            };
            let consent = |actor: Uuid| Consent {
                actor,
                conversation: fixture.target.conversation.id,
                nonce: "nonce".into(),
                verifier: "verifier".into(),
                expires: now_unix_secs() + 600,
                authenticated_at_micros: 0,
            };
            assert!(matches!(
                archive(&fixture.state, &config, &consent(Uuid::now_v7()), "code").await,
                Err(ArchiveError::Account)
            ));
            let owner = consent(fixture.owner);
            for expected in ["refused", "wider scope", "unfiled"] {
                let result = archive(&fixture.state, &config, &owner, "code").await;
                let matched = match expected {
                    "unfiled" => matches!(result, Err(ArchiveError::Incomplete)),
                    _ => matches!(result, Err(ArchiveError::Provider)),
                };
                assert!(matched, "{expected}");
            }
        })
        .await;
    }

    /// The archive refuses another Gmail account, an original that differs
    /// from Navigator's stored copy, and filing pointers it cannot read on
    /// the Project repository's main branch.
    #[tokio::test]
    async fn archive_refuses_another_account_a_changed_original_and_unverified_pointers() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db).await;
            let other = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/users/me/profile"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "emailAddress": "someone-else@example.test",
                })))
                .mount(&other)
                .await;
            assert!(matches!(
                archive_synthetic(&fixture, &gmail_at(&other)).await,
                Err(ArchiveError::Account)
            ));

            let (server, gmail) = synthetic_gmail().await;
            Mock::given(method("GET"))
                .and(path("/users/me/threads/thread"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "id": "thread", "messages": [{"id": "verified", "labelIds": ["INBOX"]}],
                })))
                .mount(&server)
                .await;
            let key = fixture.target.messages[0].raw_storage_key.clone().unwrap();
            fixture
                .state
                .storage
                .put(
                    &key,
                    b"Subject: changed\r\n\r\nchanged\r\n",
                    "message/rfc822",
                )
                .await
                .unwrap();
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Original)
            ));

            let id = store::test_support::seed_body_asset(
                &fixture.state.application_store,
                SYNTHETIC_EMAIL,
            )
            .await;
            let asset = store::assets::find_by_id(&fixture.state.application_store, id)
                .await
                .unwrap()
                .unwrap();
            let mut project =
                store::projects::find_by_id(&fixture.state.application_store, fixture.project)
                    .await
                    .unwrap()
                    .unwrap();
            for repository in [None, Some("https://forge.example.test/firm/archive.git")] {
                project.repository_url = repository.map(str::to_owned);
                let evidence = FilingEvidence {
                    project: project.clone(),
                    original: Some(asset.clone()),
                    attachments: Vec::new(),
                };
                assert!(matches!(
                    verify_main(&fixture.state, &evidence, &asset).await,
                    Err(ArchiveError::Main)
                ));
            }
        })
        .await;
    }

    /// The configured routes send only the mailbox owner to Google, and a
    /// callback whose mailbox access is gone returns to the message unarchived.
    #[tokio::test]
    async fn configured_routes_authorize_the_owner_and_report_lost_access() {
        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db).await;
            // Nextest runs each test in its own process.
            for (key, value) in [
                ("CLIENT_ID", "test-client"),
                ("CLIENT_SECRET", "test-only"),
                (
                    "REDIRECT_URI",
                    "https://example.test/app/inbox/gmail/archive/callback",
                ),
            ] {
                std::env::set_var(format!("NAVIGATOR_GMAIL_ARCHIVE_{key}"), value);
            }
            let mut session = SessionData::fresh("owner@example.test", store::persons::Role::Owner);
            session.person_id = Some(fixture.owner);
            let begin = |conversation: Uuid| {
                start(
                    State(fixture.state.clone()),
                    Some(Extension(session.clone())),
                    Cookies::default(),
                    Path(conversation),
                )
            };
            let redirected = begin(fixture.target.conversation.id).await;
            assert_eq!(redirected.status(), StatusCode::SEE_OTHER);
            let google = url::Url::parse(redirected.headers()["location"].to_str().unwrap());
            assert_eq!(google.unwrap().host_str(), Some("accounts.google.com"));
            let stranger = begin(Uuid::now_v7()).await;
            assert_eq!(stranger.status(), StatusCode::NOT_FOUND);

            let gone = Uuid::now_v7();
            let consent = Consent {
                actor: fixture.owner,
                conversation: gone,
                nonce: "nonce".into(),
                verifier: "verifier".into(),
                expires: now_unix_secs() + 600,
                authenticated_at_micros: session.authenticated_at_micros,
            };
            let cookies = Cookies::default();
            cookies.add(consent_cookie(
                fixture
                    .state
                    .sessions
                    .encode_signed_bytes(&serde_json::to_vec(&consent).unwrap()),
            ));
            let refused = callback(
                State(fixture.state.clone()),
                Some(Extension(session.clone())),
                cookies,
                Query(Callback {
                    code: Some("synthetic".into()),
                    state: "nonce".into(),
                }),
            )
            .await;
            assert_eq!(refused.status(), StatusCode::SEE_OTHER);
            let location = refused.headers()["location"].to_str().unwrap();
            assert!(location.starts_with(&format!("/app/inbox/{gone}")));
            assert!(location.contains("error="));
        })
        .await;
    }

    /// A Gmail thread archives only when every message is distinct, still the
    /// reviewed conversation, and confirmed out of the Inbox.
    #[tokio::test]
    async fn an_ambiguous_moved_or_unconfirmed_thread_is_not_recorded_as_archived() {
        use wiremock::{
            matchers::{method, path},
            Mock, ResponseTemplate,
        };
        store::test_support::with_native_application_fixture(|db, _| async move {
            let mut fixture = archive_fixture(db).await;
            file_synthetic_message(&fixture).await;
            let (server, gmail) = synthetic_gmail().await;
            let message = serde_json::json!({"id": "verified", "labelIds": ["INBOX"]});
            let thread =
                |messages: Vec<serde_json::Value>| {
                    Mock::given(method("GET"))
                        .and(path("/users/me/threads/thread"))
                        .respond_with(ResponseTemplate::new(200).set_body_json(
                            serde_json::json!({"id": "thread", "messages": messages}),
                        ))
                };
            Mock::given(method("POST"))
                .and(path("/users/me/messages/batchModify"))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            let repeated = thread(vec![message.clone(), message.clone()])
                .mount_as_scoped(&server)
                .await;
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Incomplete)
            ));
            drop(repeated);

            thread(vec![message]).mount(&server).await;
            let reviewed = fixture.target.conversation.project_id;
            fixture.target.conversation.project_id = Some(fixture.project);
            assert_ne!(reviewed, fixture.target.conversation.project_id);
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Account)
            ));
            fixture.target.conversation.project_id = reviewed;
            assert!(matches!(
                archive_synthetic(&fixture, &gmail).await,
                Err(ArchiveError::Provider)
            ));
            let kept = filing::gmail_personal_target(
                &fixture.state.application_store,
                fixture.owner,
                fixture.target.conversation.id,
            )
            .await
            .unwrap();
            assert!(kept.messages[0].gmail_archived_at.is_none());
            server.verify().await;
        })
        .await;
    }

    /// The original must match its filed copy, and every attachment Gmail
    /// holds must be on file, before the message counts as verified.
    #[tokio::test]
    async fn an_unfiled_attachment_or_a_different_original_is_not_verified() {
        const WITH_ATTACHMENT: &[u8] = b"From: Sender <sender@example.test>\r\nTo: owner@example.test\r\nMessage-ID: <verified@example.test>\r\nSubject: Synthetic receipt\r\nDate: Wed, 30 Sep 2026 11:00:00 +0000\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"part\"\r\n\r\n--part\r\nContent-Type: text/plain\r\n\r\nSynthetic receipt.\r\n--part\r\nContent-Type: text/csv; name=\"totals.csv\"\r\nContent-Disposition: attachment; filename=\"totals.csv\"\r\n\r\ntotal,1\r\n--part--\r\n";
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let mut fixture = archive_fixture(db.clone()).await;
            file_synthetic_message(&fixture).await;
            let key = fixture.target.messages[0].raw_storage_key.clone().unwrap();
            let owner = fixture.owner;
            let role = store::persons::Role::Owner;
            fixture
                .state
                .storage
                .put(&key, WITH_ATTACHMENT, "message/rfc822")
                .await
                .unwrap();
            assert!(matches!(
                verified_message(
                    &fixture.state,
                    &fixture.target,
                    owner,
                    role,
                    WITH_ATTACHMENT
                )
                .await,
                Err(ArchiveError::Incomplete)
            ));

            fixture
                .state
                .storage
                .put(&key, SYNTHETIC_EMAIL, "message/rfc822")
                .await
                .unwrap();
            let message = fixture.target.messages[0].id;
            let verified = verified_message(
                &fixture.state,
                &fixture.target,
                owner,
                role,
                SYNTHETIC_EMAIL,
            )
            .await;
            assert_eq!(verified.unwrap(), message);

            for (bytes, expected) in [
                (b"different original".as_slice(), "original"),
                (SYNTHETIC_EMAIL, "main"),
            ] {
                let asset = store::test_support::seed_body_asset(&db, bytes).await;
                sqlx::query("UPDATE asset SET project_id=$2 WHERE id=$1")
                    .bind(asset)
                    .bind(fixture.project)
                    .execute(pg.pool())
                    .await
                    .unwrap();
                sqlx::query("UPDATE communication SET asset_id=$1 WHERE project_id=$2")
                    .bind(asset)
                    .bind(fixture.project)
                    .execute(pg.pool())
                    .await
                    .unwrap();
                let refused = verified_message(
                    &fixture.state,
                    &fixture.target,
                    owner,
                    role,
                    SYNTHETIC_EMAIL,
                )
                .await
                .unwrap_err();
                let matched = match expected {
                    "original" => matches!(refused, ArchiveError::Original),
                    _ => matches!(refused, ArchiveError::Main),
                };
                assert!(matched, "{expected}");
            }

            let twin = fixture.target.messages[0].clone();
            fixture.target.messages.push(twin);
            assert!(matches!(
                verified_message(
                    &fixture.state,
                    &fixture.target,
                    owner,
                    role,
                    SYNTHETIC_EMAIL
                )
                .await,
                Err(ArchiveError::Incomplete)
            ));
        })
        .await;
    }

    fn project_identity(root: &std::path::Path, firm: Uuid, origin: &str) {
        let directory = root.join(firm.to_string());
        std::fs::create_dir_all(&directory).unwrap();
        let now = now_unix_secs();
        let claims = serde_json::json!({
            "iss": "fixture", "sub": "fixture-workload", "aud": "forge-test",
            "iat": now, "exp": now + 600
        });
        let token = format!(
            "fixture.{}.fixture",
            general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let binding = serde_json::json!({
            "origin": origin, "issuer": "fixture", "subject": "fixture-workload",
            "audience": "forge-test"
        });
        std::fs::write(directory.join("token"), token).unwrap();
        std::fs::write(directory.join("binding.json"), binding.to_string()).unwrap();
    }

    fn pointer_for(asset: &store::assets::Asset, sha256: &str) -> String {
        format!(
            "kind: filing\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {}\n  created_at: {SYNTHETIC_DATE}\n  sha256: {sha256}\n  size_bytes: {}\n",
            asset.id, asset.byte_size,
        )
    }

    /// Filing counts only when main on the Project's own repository, on either
    /// forge, points at the exact original.
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // Both forges answer the same three questions.
    async fn main_must_point_at_the_exact_original_on_the_recorded_repository() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        store::test_support::with_native_application_fixture(|db, _| async move {
            let fixture = archive_fixture(db.clone()).await;
            let id = store::test_support::seed_body_asset(&db, SYNTHETIC_EMAIL).await;
            let mut asset = store::assets::find_by_id(&db, id).await.unwrap().unwrap();
            asset.slug = Some("receipt.eml".into());
            let mut project = store::projects::find_by_id(&db, fixture.project)
                .await
                .unwrap()
                .unwrap();
            let code = project.code.clone();
            let firm = store::firms::find_by_id(&db, project.firm_id.unwrap())
                .await
                .unwrap()
                .unwrap();
            let server = MockServer::start().await;
            let head = "a".repeat(40);
            let get = |route: String, answer: ResponseTemplate| {
                Mock::given(method("GET"))
                    .and(path(route))
                    .respond_with(answer)
            };
            let identity = tempfile::tempdir().unwrap();
            project_identity(identity.path(), firm.id, &server.uri());
            // Nextest runs each test in its own process.
            for key in [
                "NAVIGATOR_GITHUB_APP_ID",
                "NAVIGATOR_GITHUB_INSTALLATION_ID",
                "NAVIGATOR_GITHUB_APP_PRIVATE_KEY",
            ] {
                std::env::remove_var(key);
            }
            let mount = identity.path().display().to_string();
            let origin = server.uri();
            for (key, value) in [
                (
                    cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV,
                    origin.as_str(),
                ),
                (
                    cloud::forgejo_organization::FORGEJO_IDENTITY_DIR,
                    mount.as_str(),
                ),
                (cloud::forge::GITHUB_API_BASE_ENV, origin.as_str()),
                (cloud::forge::NAVIGATOR_GITHUB_TOKEN_ENV, "test-token"),
                ("NAVIGATOR_GITHUB_ORG", "an-organization"),
                ("NAVIGATOR_GCP_PROJECT_ID", "example-project"),
            ] {
                std::env::set_var(key, value);
            }
            let forgejo = format!("/api/v1/repos/{}/{code}", firm.slug);
            let github = format!("/repos/an-organization/{code}");
            get(
                format!("{forgejo}/branches/main"),
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({"commit": {"id": head, "timestamp": SYNTHETIC_DATE}}),
                ),
            )
            .mount(&server)
            .await;
            get(
                github.clone(),
                ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "html_url": format!("https://github.com/an-organization/{code}"),
                    "name": code, "private": true, "archived": false
                })),
            )
            .mount(&server)
            .await;
            get(
                format!("{github}/git/ref/heads/main"),
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"object": {"sha": head}})),
            )
            .mount(&server)
            .await;
            let exact = pointer_for(&asset, &asset.sha256_hex);
            let stale = pointer_for(&asset, &"0".repeat(64));
            for (repository, file) in [
                (
                    format!("{origin}/{}/{code}", firm.slug),
                    format!("{forgejo}/raw/blobs/receipt.eml.yaml"),
                ),
                (
                    format!("https://github.com/an-organization/{code}"),
                    format!("{github}/contents/blobs/receipt.eml.yaml"),
                ),
            ] {
                project.repository_url = Some(repository);
                let evidence = FilingEvidence {
                    project: project.clone(),
                    original: Some(asset.clone()),
                    attachments: Vec::new(),
                };
                let unfiled = verify_main(&fixture.state, &evidence, &asset).await;
                assert!(matches!(unfiled, Err(ArchiveError::Main)));
                let old = get(
                    file.clone(),
                    ResponseTemplate::new(200).set_body_string(&stale),
                )
                .mount_as_scoped(&server)
                .await;
                let outdated = verify_main(&fixture.state, &evidence, &asset).await;
                assert!(matches!(outdated, Err(ArchiveError::Main)));
                drop(old);
                get(file, ResponseTemplate::new(200).set_body_string(&exact))
                    .mount(&server)
                    .await;
                verify_main(&fixture.state, &evidence, &asset)
                    .await
                    .unwrap();
            }
            project.repository_url = Some(format!("{origin}/another-firm/{code}"));
            let foreign = FilingEvidence {
                project,
                original: Some(asset.clone()),
                attachments: Vec::new(),
            };
            assert!(matches!(
                verify_main(&fixture.state, &foreign, &asset).await,
                Err(ArchiveError::Main)
            ));
        })
        .await;
    }
}
