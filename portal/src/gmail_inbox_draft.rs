//! Unsent reply drafts for the verified owner of a personal Gmail mailbox.

use axum::extract::{Form, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Redirect, Response};
use axum::Extension;
use base64::{engine::general_purpose, Engine as _};
use serde::{Deserialize, Serialize};
use store::inbox::filing::{gmail_personal_target, GmailPersonalTarget};
use store::inbox_draft_submissions::{self as submissions, Scope, Submission};
use tower_cookies::{Cookie, Cookies};
use uuid::Uuid;

use crate::admin::AdminState;
use crate::gmail_inbox_archive::{valid_id, Config, Gmail, GmailProfile};
use crate::session::{now_unix_secs, random_token_32, SessionData, SessionSource};

const COOKIE: &str = "navigator_inbox_gmail_draft";
const CALLBACK: &str = "/app/inbox/gmail/drafts/callback";
const SCOPES: [&str; 2] = [
    "https://www.googleapis.com/auth/gmail.compose",
    "https://www.googleapis.com/auth/gmail.metadata",
];

#[derive(Deserialize)]
pub struct DraftForm {
    submission: Uuid,
    message: Uuid,
    body: String,
}

#[derive(Serialize, Deserialize)]
struct Consent {
    actor: Uuid,
    conversation: Uuid,
    submission: Uuid,
    message: Uuid,
    mailbox: Uuid,
    thread: String,
    nonce: String,
    verifier: String,
    expires: i64,
    authenticated_at_micros: i64,
}

impl Consent {
    fn scope(&self) -> Scope<'_> {
        Scope {
            submission: self.submission,
            actor: self.actor,
            conversation: self.conversation,
            mailbox: self.mailbox,
            message: self.message,
            thread: &self.thread,
        }
    }

    fn matches(&self, session: &SessionData, nonce: &str) -> bool {
        session.source == SessionSource::Browser
            && self.expires >= now_unix_secs()
            && self.authenticated_at_micros == session.authenticated_at_micros
            && Some(self.actor) == session.person_id
            && crate::oauth::constant_time_eq(self.nonce.as_bytes(), nonce.as_bytes())
    }
}

#[derive(Debug, thiserror::Error)]
enum DraftError {
    #[error("Gmail authorization was not completed.")]
    Denied,
    #[error("The selected Gmail account or personal mailbox access has changed.")]
    Account,
    #[error("Navigator could not verify the original Gmail message in this thread.")]
    Original,
    #[error("Gmail authorization or message lookup failed. Try again.")]
    Provider,
    #[error(
        "Gmail did not confirm the draft. Check Gmail Drafts before starting a new submission."
    )]
    Uncertain,
    #[error("Navigator could not read or record this draft submission.")]
    Record,
}

fn cookie(value: String) -> Cookie<'static> {
    Cookie::build((COOKIE, value))
        .path(CALLBACK)
        .http_only(true)
        .same_site(tower_cookies::cookie::SameSite::Lax)
        .secure(true)
        .max_age(tower_cookies::cookie::time::Duration::minutes(10))
        .build()
}

fn inbox(conversation: Uuid) -> String {
    format!("/app/inbox/{conversation}")
}

fn result_path(scope: Scope<'_>) -> String {
    format!(
        "{}/gmail/drafts/{}?message={}",
        inbox(scope.conversation),
        scope.submission,
        scope.message
    )
}

async fn target(
    state: &AdminState,
    actor: Uuid,
    conversation: Uuid,
) -> Result<GmailPersonalTarget, DraftError> {
    gmail_personal_target(&state.application_store, actor, conversation)
        .await
        .ok()
        .filter(|target| target.conversation.channel == "email")
        .ok_or(DraftError::Account)
}

pub async fn start(
    State(state): State<AdminState>,
    session: Option<Extension<SessionData>>,
    cookies: Cookies,
    Path(conversation): Path<Uuid>,
    Form(form): Form<DraftForm>,
) -> Response {
    let Some(Extension(session)) = session else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(actor) = session
        .person_id
        .filter(|_| session.source == SessionSource::Browser)
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let back = inbox(conversation);
    let target = match target(&state, actor, conversation).await {
        Ok(target) => target,
        Err(error) => return crate::inbox::redirect_error(&back, &error.to_string()),
    };
    let Some(mailbox) = target.conversation.mailbox_id else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if source_message(&target, form.message).is_err() {
        return crate::inbox::redirect_error(&back, &DraftError::Original.to_string());
    }
    if form.body.trim().is_empty() || form.body.len() > 65_536 || form.body.contains('\0') {
        return crate::inbox::redirect_error(
            &back,
            "Write a reply of up to 64 KB before continuing.",
        );
    }
    let Some(config) = Config::for_action("NAVIGATOR_GMAIL_DRAFT", CALLBACK) else {
        return crate::inbox::redirect_error(&back, "Gmail draft authorization is unavailable.");
    };
    let consent = Consent {
        actor,
        conversation,
        submission: form.submission,
        message: form.message,
        mailbox,
        thread: target.thread_id,
        nonce: random_token_32(),
        verifier: crate::oauth::pkce_verifier(),
        expires: now_unix_secs() + 600,
        authenticated_at_micros: session.authenticated_at_micros,
    };
    match submissions::begin(consent.scope(), &form.body).await {
        Ok(Submission::Created(_)) => {
            return Redirect::to(&result_path(consent.scope())).into_response()
        }
        Ok(Submission::Pending) => {}
        Ok(Submission::Claimed) => {
            return crate::inbox::redirect_error(&back, &DraftError::Uncertain.to_string())
        }
        Err(_) => return crate::inbox::redirect_error(&back, &DraftError::Record.to_string()),
    }
    let bytes = serde_json::to_vec(&consent).expect("serializable consent");
    let mut authorize =
        url::Url::parse("https://accounts.google.com/o/oauth2/v2/auth").expect("static URL");
    authorize
        .query_pairs_mut()
        .append_pair("client_id", &config.client_id)
        .append_pair("redirect_uri", config.redirect_uri.as_str())
        .append_pair("response_type", "code")
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("access_type", "online")
        .append_pair("prompt", "consent")
        .append_pair("login_hint", &target.mailbox)
        .append_pair("state", &consent.nonce)
        .append_pair(
            "code_challenge",
            &crate::oauth::pkce_challenge(&consent.verifier),
        )
        .append_pair("code_challenge_method", "S256");
    cookies.add(cookie(state.sessions.encode_signed_bytes(&bytes)));
    Redirect::to(authorize.as_str()).into_response()
}

#[derive(Deserialize)]
pub struct Callback {
    code: Option<String>,
    state: String,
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
    let Some(consent) = consent.filter(|consent| consent.matches(&session, &query.state)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    cookies.remove(cookie(String::new()));
    let config = Config::for_action("NAVIGATOR_GMAIL_DRAFT", CALLBACK);
    conclude(&state, &consent, config, query.code).await
}

/// Save the draft when consent returned a code; otherwise erase the reply.
async fn conclude(
    state: &AdminState,
    consent: &Consent,
    config: Option<Config>,
    code: Option<String>,
) -> Response {
    let back = inbox(consent.conversation);
    let result = match (config, code) {
        (Some(config), Some(code)) => create(state, consent, &config, &code).await,
        _ => Err(DraftError::Denied),
    };
    match result {
        Ok(()) => Redirect::to(&result_path(consent.scope())).into_response(),
        Err(error) => {
            if submissions::cancel(consent.scope()).await.is_err() {
                return crate::inbox::redirect_error(&back, &DraftError::Record.to_string());
            }
            crate::inbox::redirect_error(&back, &error.to_string())
        }
    }
}

async fn create(
    state: &AdminState,
    consent: &Consent,
    config: &Config,
    code: &str,
) -> Result<(), DraftError> {
    let initial = target(state, consent.actor, consent.conversation).await?;
    if initial.conversation.mailbox_id != Some(consent.mailbox)
        || initial.thread_id != consent.thread
    {
        return Err(DraftError::Account);
    }
    let gmail = Gmail::exchange(config, &consent.verifier, code, &SCOPES)
        .await
        .map_err(|_| DraftError::Provider)?;
    create_verified(state, consent.scope(), &initial, &gmail).await
}

async fn create_verified(
    state: &AdminState,
    scope: Scope<'_>,
    initial: &GmailPersonalTarget,
    gmail: &Gmail,
) -> Result<(), DraftError> {
    let profile: GmailProfile = gmail
        .read("profile", &[])
        .await
        .map_err(|_| DraftError::Provider)?;
    if !valid_mailbox(&initial.mailbox)
        || !profile.email_address.eq_ignore_ascii_case(&initial.mailbox)
    {
        return Err(DraftError::Account);
    }
    match submissions::find(scope)
        .await
        .map_err(|_| DraftError::Record)?
    {
        Some(Submission::Created(_)) => return Ok(()),
        Some(Submission::Pending) => {}
        _ => return Err(DraftError::Uncertain),
    }
    let source = source_message(initial, scope.message)?;
    let headers = reply_headers(gmail, initial, source).await?;
    let current = target(state, scope.actor, scope.conversation).await?;
    if current.conversation.mailbox_id != Some(scope.mailbox)
        || current.mailbox != initial.mailbox
        || current.thread_id != scope.thread
    {
        return Err(DraftError::Account);
    }
    if source_message(&current, scope.message)? != source {
        return Err(DraftError::Original);
    }
    let Some(body) = submissions::claim(scope)
        .await
        .map_err(|_| DraftError::Record)?
    else {
        return match submissions::find(scope)
            .await
            .map_err(|_| DraftError::Record)?
        {
            Some(Submission::Created(_)) => Ok(()),
            _ => Err(DraftError::Uncertain),
        };
    };
    let raw = general_purpose::URL_SAFE_NO_PAD.encode(headers.mime(&current.mailbox, &body));
    let created: GmailDraft = gmail
        .http
        .post(format!("{}/drafts", gmail.root))
        .bearer_auth(&gmail.token)
        .json(&serde_json::json!({"message":{"threadId":scope.thread,"raw":raw}}))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|_| DraftError::Uncertain)?
        .json()
        .await
        .map_err(|_| DraftError::Uncertain)?;
    if !valid_id(&created.id)
        || !valid_id(&created.message.id)
        || created.message.thread_id != scope.thread
        || created.message.labels != ["DRAFT"]
    {
        return Err(DraftError::Uncertain);
    }
    submissions::complete(scope, &created.message.id)
        .await
        .map_err(|_| DraftError::Uncertain)
}

#[derive(Deserialize)]
struct GmailDraft {
    id: String,
    message: GmailMessage,
}

#[derive(Deserialize)]
struct GmailThread {
    id: String,
    messages: Vec<GmailMessage>,
}

#[derive(Deserialize)]
struct GmailMessage {
    id: String,
    #[serde(rename = "threadId")]
    thread_id: String,
    #[serde(rename = "labelIds", default)]
    labels: Vec<String>,
    payload: Option<GmailPayload>,
}

#[derive(Deserialize)]
struct GmailPayload {
    headers: Vec<GmailHeader>,
}

#[derive(Deserialize)]
struct GmailHeader {
    name: String,
    value: String,
}

fn source_message(target: &GmailPersonalTarget, message: Uuid) -> Result<&str, DraftError> {
    target
        .messages
        .iter()
        .find(|candidate| candidate.id == message && candidate.direction == "inbound")
        .and_then(|candidate| candidate.provider_message_id.as_deref())
        .filter(|id| valid_message_id(id))
        .ok_or(DraftError::Original)
}

async fn reply_headers(
    gmail: &Gmail,
    target: &GmailPersonalTarget,
    source: &str,
) -> Result<ReplyHeaders, DraftError> {
    let thread: GmailThread = gmail
        .read(
            &format!("threads/{}", target.thread_id),
            &[
                ("format", "metadata"),
                ("metadataHeaders", "From"),
                ("metadataHeaders", "Subject"),
                ("metadataHeaders", "Message-ID"),
                ("metadataHeaders", "References"),
            ],
        )
        .await
        .map_err(|_| DraftError::Provider)?;
    if thread.id != target.thread_id {
        return Err(DraftError::Original);
    }
    let mut matches = thread.messages.iter().filter_map(|message| {
        if message.thread_id != thread.id
            || !valid_id(&message.id)
            || message
                .labels
                .iter()
                .any(|label| matches!(label.as_str(), "DRAFT" | "SENT"))
        {
            return None;
        }
        let headers = &message.payload.as_ref()?.headers;
        let id = one_header(headers, "Message-ID")?;
        (id.trim_matches(['<', '>']) == source).then_some(headers)
    });
    let headers = matches.next().ok_or(DraftError::Original)?;
    if matches.next().is_some() {
        return Err(DraftError::Original);
    }
    ReplyHeaders::verified(headers, source, &target.conversation.external_address)
}

fn one_header<'a>(headers: &'a [GmailHeader], name: &str) -> Option<&'a str> {
    let mut values = headers
        .iter()
        .filter(|header| header.name.eq_ignore_ascii_case(name));
    let value = values.next()?.value.trim();
    (values.next().is_none() && !value.contains(['\r', '\n', '\0'])).then_some(value)
}

fn valid_message_id(value: &str) -> bool {
    value.len() <= 250
        && value.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty() && !domain.is_empty() && !domain.contains('@')
        })
        && value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() && !matches!(byte, b'<' | b'>'))
}

fn valid_mailbox(value: &str) -> bool {
    valid_message_id(value)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@.!#$%&'*+-/=?^_`{|}~".contains(&b))
}

struct ReplyHeaders {
    from: String,
    subject: String,
    message_id: String,
    references: Vec<String>,
}

impl ReplyHeaders {
    fn verified(
        headers: &[GmailHeader],
        source: &str,
        counterparty: &str,
    ) -> Result<Self, DraftError> {
        let from = one_header(headers, "From").ok_or(DraftError::Original)?;
        let subject = one_header(headers, "Subject").ok_or(DraftError::Original)?;
        let input = format!("From: {from}\r\nSubject: {subject}\r\n\r\n");
        let parsed = mail_parser::MessageParser::default()
            .parse(input.as_bytes())
            .ok_or(DraftError::Original)?;
        let addresses = parsed.from().ok_or(DraftError::Original)?;
        let from = addresses
            .first()
            .and_then(|mailbox| mailbox.address())
            .ok_or(DraftError::Original)?;
        if addresses.iter().count() != 1
            || !valid_mailbox(from)
            || !from.eq_ignore_ascii_case(counterparty)
        {
            return Err(DraftError::Original);
        }
        let subject = parsed
            .subject()
            .filter(|subject| subject.len() <= 500 && !subject.contains(['\r', '\n', '\0']))
            .ok_or(DraftError::Original)?;
        let references = one_header(headers, "References")
            .unwrap_or_default()
            .split_ascii_whitespace()
            .filter_map(|part| part.strip_prefix('<')?.strip_suffix('>'))
            .filter(|id| valid_message_id(id) && *id != source)
            .take(40)
            .map(str::to_owned)
            .collect();
        Ok(Self {
            from: from.into(),
            subject: subject.into(),
            message_id: source.into(),
            references,
        })
    }

    fn mime(&self, mailbox: &str, body: &str) -> Vec<u8> {
        let mut subject = self.subject.clone();
        if !subject
            .get(..3)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("Re:"))
        {
            subject.insert_str(0, "Re: ");
        }
        let subject = encode_subject(&subject);
        let references = self
            .references
            .iter()
            .chain(std::iter::once(&self.message_id))
            .map(|id| format!("<{id}>"))
            .collect::<Vec<_>>()
            .join("\r\n ");
        let mut message = format!(
            "From: {mailbox}\r\nTo: {}\r\nSubject: {subject}\r\nIn-Reply-To: <{}>\r\nReferences: {references}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: base64\r\n\r\n",
            self.from, self.message_id
        ).into_bytes();
        let normalized = body.replace("\r\n", "\n").replace('\r', "\n");
        let encoded = general_purpose::STANDARD.encode(normalized);
        for line in encoded.as_bytes().chunks(76) {
            message.extend_from_slice(line);
            message.extend_from_slice(b"\r\n");
        }
        message
    }
}

fn encode_subject(subject: &str) -> String {
    if subject.is_ascii() {
        return subject.to_owned();
    }
    let mut words = Vec::new();
    let mut segment = String::new();
    for character in subject.chars() {
        if segment.len() + character.len_utf8() > 42 {
            words.push(format!(
                "=?UTF-8?B?{}?=",
                general_purpose::STANDARD.encode(&segment)
            ));
            segment.clear();
        }
        segment.push(character);
    }
    words.push(format!(
        "=?UTF-8?B?{}?=",
        general_purpose::STANDARD.encode(segment)
    ));
    words.join("\r\n ")
}

#[derive(Deserialize)]
pub struct ResultQuery {
    message: Uuid,
}

pub async fn result(
    State(state): State<AdminState>,
    session: Option<Extension<SessionData>>,
    Path((conversation, submission)): Path<(Uuid, Uuid)>,
    Query(query): Query<ResultQuery>,
) -> Response {
    let Some(actor) = crate::inbox::actor_id(session) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(target) = target(&state, actor, conversation).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(mailbox) = target.conversation.mailbox_id else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let scope = Scope {
        submission,
        actor,
        conversation,
        mailbox,
        message: query.message,
        thread: &target.thread_id,
    };
    let Ok(Some(Submission::Created(id))) = submissions::find(scope).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Some(url) = gmail_draft_url(&target.mailbox, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let destination = webapp::html_escape::escape_attr(url.as_str());
    let back = webapp::html_escape::escape_attr(&inbox(conversation));
    Html(format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\"><title>Gmail draft · Navigator</title><main><h1>Draft saved in Gmail</h1><p><a href=\"{destination}\" rel=\"noreferrer\">Open the unsent draft in Gmail</a></p><p><a href=\"{back}\">Back to Inbox</a></p></main></html>",
    ))
    .into_response()
}

fn gmail_draft_url(mailbox: &str, id: &str) -> Option<url::Url> {
    if !valid_mailbox(mailbox) || !valid_id(id) {
        return None;
    }
    let mut url = url::Url::parse("https://mail.google.com/mail/u/").ok()?;
    url.path_segments_mut()
        .ok()?
        .pop_if_empty()
        .push(mailbox)
        .push("");
    url.set_fragment(Some(&format!("drafts/{id}")));
    Some(url)
}

#[cfg(test)]
mod tests;
