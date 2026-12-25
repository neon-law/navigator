//! Firm-private Slack Web API adapter.
//!
//! The adapter accepts only provider-issued member IDs. Navigator never turns
//! an email address or a client participation row into a Slack invite.

mod notes;
pub mod simulator;
pub use notes::NoteReceipt;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde::Deserialize;
use serde_json::json;
use thiserror::Error;

const SLACK_BASE_URL: &str = "https://slack.com/api";
/// Slack's own cap for one `conversations.list` page.
const CHANNEL_PAGE_SIZE: u32 = 200;
/// A Firm past this many pages of private channels is not a matter list.
/// Bounded so a cursor the provider never clears cannot spin forever.
const MAX_CHANNEL_PAGES: usize = 20;

/// Line appended to every outbound Slack body from the persistent staging
/// deployment. Same spelling `store::NAVIGATOR_SIMULATED_MATTERS` documents.
pub const SLACK_STAGING_MARK: &str = "from Staging";

/// Same name as `store::NAVIGATOR_ENVIRONMENT`.
const NAVIGATOR_ENVIRONMENT: &str = "NAVIGATOR_ENVIRONMENT";
/// Same name as `store::NAVIGATOR_SIMULATED_MATTERS`.
const NAVIGATOR_SIMULATED_MATTERS: &str = "NAVIGATOR_SIMULATED_MATTERS";

/// Persistent staging is the production runtime profile over simulated
/// matters. `NAVIGATOR_ENVIRONMENT` admits only `dev` or `production`;
/// staging is never a profile value. The hosted staging row sets
/// `NAVIGATOR_SIMULATED_MATTERS=true` in its `config.toml` so a process
/// that otherwise matches production can still label its Slack traffic.
#[must_use]
pub fn labels_slack_from_staging_from<F: Fn(&str) -> Option<String>>(get: F) -> bool {
    let production_profile = matches!(
        get(NAVIGATOR_ENVIRONMENT).as_deref(),
        None | Some("" | "production")
    );
    production_profile && get(NAVIGATOR_SIMULATED_MATTERS).as_deref() == Some("true")
}

/// [`labels_slack_from_staging_from`] against the process environment.
#[must_use]
pub fn labels_slack_from_staging_env() -> bool {
    labels_slack_from_staging_from(|key| std::env::var(key).ok())
}

/// Append [`SLACK_STAGING_MARK`] as its own last line when this process is
/// the persistent staging deployment. Idempotent on a body that already
/// ends with that line.
#[must_use]
pub fn outbound_slack_text(text: &str, from_staging: bool) -> String {
    if !from_staging {
        return text.to_string();
    }
    let trimmed = text.trim_end();
    let last_line = trimmed.rsplit('\n').next().unwrap_or(trimmed);
    if last_line == SLACK_STAGING_MARK {
        return text.to_string();
    }
    if trimmed.is_empty() {
        return SLACK_STAGING_MARK.to_string();
    }
    format!("{trimmed}\n{SLACK_STAGING_MARK}")
}

/// A plain-text stand-in for a Block Kit payload. Slack requires a top-level
/// `text` alongside `blocks` (for notifications and screen readers), and an
/// implementor that cannot post blocks delivers this instead. The words come
/// from the blocks themselves — section text and fields, header text, context
/// text — so a degraded delivery degrades to the same message, and an
/// image-only payload degrades to empty rather than to invented copy.
#[must_use]
pub fn blocks_to_fallback_text(blocks: &[serde_json::Value]) -> String {
    let mut texts = Vec::new();
    for block in blocks {
        collect_block_text(block, &mut texts);
    }
    texts.join("\n")
}

fn collect_block_text(block: &serde_json::Value, texts: &mut Vec<String>) {
    let Some(object) = block.as_object() else {
        return;
    };
    match object.get("type").and_then(serde_json::Value::as_str) {
        Some("section") => {
            push_block_text(object.get("text"), texts);
            if let Some(fields) = object.get("fields").and_then(serde_json::Value::as_array) {
                for field in fields {
                    push_block_text(Some(field), texts);
                }
            }
        }
        Some("header") => push_block_text(object.get("text"), texts),
        Some("context") => {
            if let Some(elements) = object.get("elements").and_then(serde_json::Value::as_array) {
                for element in elements {
                    push_block_text(Some(element), texts);
                }
            }
        }
        _ => {}
    }
}

fn push_block_text(value: Option<&serde_json::Value>, texts: &mut Vec<String>) {
    if let Some(text) = value
        .and_then(|value| value.get("text"))
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.trim().is_empty())
    {
        texts.push(text.to_string());
    }
}

#[derive(Debug, Error)]
pub enum SlackError {
    #[error("Slack credential is unavailable")]
    MissingCredential,
    #[error("Slack request failed")]
    Transport,
    #[error("Slack returned HTTP {0}")]
    HttpStatus(u16),
    #[error("Slack rejected the request")]
    Api,
    #[error("Slack returned an incomplete response")]
    IncompleteResponse,
    #[error("Slack channel name is already in use")]
    NameTaken,
    #[error("Slack returned a channel that is not private")]
    NotPrivate,
    #[error("Slack note request already names different text")]
    NoteKeyConflict,
}

/// `is_archived` is `false` on every channel `find_private_channel` can
/// return — `conversations.list` is called with `exclude_archived: true`, so
/// a search result is never stale in that dimension. It only ever reads
/// `true` on the result of [`SlackService::get_channel`], which looks up an
/// already-recorded id directly rather than by name and so can observe a
/// channel a search would silently hide.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackChannel {
    pub id: String,
    pub name: String,
    pub is_archived: bool,
    pub is_private: bool,
}

/// An ID issued by Slack for an eligible Firm participant. It is deliberately
/// not constructible from an email address in this module.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SlackMemberId(String);

impl SlackMemberId {
    pub fn new(provider_id: impl Into<String>) -> Result<Self, SlackError> {
        let provider_id = provider_id.into();
        if provider_id.is_empty() || !provider_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
            return Err(SlackError::Api);
        }
        Ok(Self(provider_id))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A Firm's Slack bot, addressed by channel name or id. The name is the
/// Project's environment-qualified channel name (`navigator-<code>` or
/// `staging-<code>`), never a bare Project code, so a deployment's channels
/// cannot collide with another's in the same workspace.
#[async_trait]
pub trait SlackService: Send + Sync {
    async fn find_private_channel(
        &self,
        channel_name: &str,
    ) -> Result<Option<SlackChannel>, SlackError>;
    async fn create_private_channel(&self, channel_name: &str) -> Result<SlackChannel, SlackError>;
    async fn invite_firm_members(
        &self,
        channel_id: &str,
        members: &[SlackMemberId],
    ) -> Result<(), SlackError>;
    /// Post or read back a lawyer-authorized note in the exact private channel.
    async fn post_private_note(
        &self,
        channel_id: &str,
        key: &str,
        text: &str,
    ) -> Result<NoteReceipt, SlackError>;

    async fn post_message(&self, channel_id: &str, text: &str) -> Result<(), SlackError>;
    /// Look up the exact channel Navigator already recorded, by id. Unlike a
    /// name search, this sees a channel even after it has been renamed away
    /// from its recorded name or archived — the two states a search-based
    /// lookup cannot distinguish from "never existed". `Ok(None)` means the
    /// id no longer resolves to any channel (deleted, or a foreign/malformed
    /// id).
    async fn get_channel(&self, channel_id: &str) -> Result<Option<SlackChannel>, SlackError>;
    /// Rename a channel the bot is a member of, keeping its id and history.
    /// The reconcile uses it to bring a recorded channel back to its
    /// canonical name (ENG-1286). Slack's `name_taken` is reported as such.
    async fn rename_channel(
        &self,
        channel_id: &str,
        channel_name: &str,
    ) -> Result<SlackChannel, SlackError>;
    /// Archive a channel, keeping its id and history. `Ok(true)` when this
    /// call archived it; `Ok(false)` when it already was, so a re-run is a
    /// no-op. Navigator archives a matter's channel and never deletes it.
    async fn archive_channel(&self, channel_id: &str) -> Result<bool, SlackError>;
    /// Unarchive a channel. `Ok(true)` when this call unarchived it;
    /// `Ok(false)` when it was not archived.
    async fn unarchive_channel(&self, channel_id: &str) -> Result<bool, SlackError>;
    /// Post a message and return Slack's timestamp for it, the address
    /// [`SlackService::update_message`] edits.
    async fn post_message_ts(&self, channel_id: &str, text: &str) -> Result<String, SlackError>;
    /// Replace the text of a message this bot posted. `Ok(false)` when Slack
    /// no longer has that message, so the caller can post a new one.
    async fn update_message(
        &self,
        channel_id: &str,
        ts: &str,
        text: &str,
    ) -> Result<bool, SlackError>;
}

/// The canonical URL for a private channel, from its id. Slack's own
/// `/archives/{id}` form works for a channel the caller is a member of,
/// public or private, so it needs no workspace subdomain.
#[must_use]
pub fn channel_url(channel_id: &str) -> String {
    format!("https://slack.com/archives/{channel_id}")
}

/// Idempotent find-then-create channel provisioning. A failed lookup never
/// creates a second channel. The returned flag distinguishes a channel this
/// call created from one it adopted: an operator reading `ensure` output has
/// to be able to tell a first provisioning from a re-run, and an unconditional
/// `true` would report every re-run as a new Firm-private channel.
pub async fn ensure_private_channel<S: SlackService + ?Sized>(
    service: &S,
    channel_name: &str,
    members: &[SlackMemberId],
) -> Result<(SlackChannel, bool), SlackError> {
    let (channel, created) = match service.find_private_channel(channel_name).await? {
        Some(channel) => (channel, false),
        None => (service.create_private_channel(channel_name).await?, true),
    };
    if !channel.is_private {
        return Err(SlackError::NotPrivate);
    }
    if channel.name != channel_name {
        return Err(SlackError::Api);
    }
    service.invite_firm_members(&channel.id, members).await?;
    Ok((channel, created))
}

/// What [`converge_recorded_channel`] found and did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelLifecycle {
    /// This call archived the channel.
    Archived,
    /// This call unarchived the channel.
    Unarchived,
    /// The channel already matched the Project's status.
    Unchanged,
    /// A dry run found an active channel of a closed Project.
    WouldArchive,
    /// A dry run found an archived channel of an open Project.
    WouldUnarchive,
    /// The recorded id no longer resolves to a channel.
    Missing,
}

/// Bring the channel a Project recorded in step with its status: archived
/// when the Project is closed or archived, active when it is open. The
/// channel is found by its recorded id, so a channel renamed by hand is still
/// found. Archiving keeps the channel's history, which is part of the
/// matter's record; Navigator never deletes it. A dry run reads the channel
/// and changes nothing.
///
/// # Errors
/// Slack's refusal or an unreachable Slack.
pub async fn converge_recorded_channel<S: SlackService + ?Sized>(
    service: &S,
    channel_id: &str,
    open: bool,
    dry_run: bool,
) -> Result<ChannelLifecycle, SlackError> {
    let Some(channel) = service.get_channel(channel_id).await? else {
        return Ok(ChannelLifecycle::Missing);
    };
    if channel.id != channel_id || !channel.is_private {
        return Err(SlackError::NotPrivate);
    }
    if channel.is_archived != open {
        return Ok(ChannelLifecycle::Unchanged);
    }
    match (open, dry_run) {
        (true, true) => Ok(ChannelLifecycle::WouldUnarchive),
        (false, true) => Ok(ChannelLifecycle::WouldArchive),
        (true, false) => {
            service.unarchive_channel(&channel.id).await?;
            Ok(ChannelLifecycle::Unarchived)
        }
        (false, false) => {
            service.archive_channel(&channel.id).await?;
            Ok(ChannelLifecycle::Archived)
        }
    }
}

/// Storage is keyed by id, not by project code: a renamed channel keeps its
/// id but no longer carries the name that would let a name search find it,
/// and an archived channel keeps its id but drops out of every name search
/// too (`conversations.list` excludes archived channels). Both are real
/// Slack behaviors this fake has to reproduce for [`SlackService::get_channel`]
/// to be worth testing against.
#[derive(Debug, Clone, Default)]
pub struct FakeSlack {
    by_id: Arc<Mutex<BTreeMap<String, SlackChannel>>>,
    members: Arc<Mutex<BTreeMap<String, BTreeSet<String>>>>,
    messages: Arc<Mutex<Vec<(String, String)>>>,
    /// Messages addressable by timestamp, with their current text.
    timestamped: Arc<Mutex<BTreeMap<String, (String, String)>>>,
    unavailable: Arc<Mutex<bool>>,
    next_id: Arc<Mutex<usize>>,
    /// Project codes whose name Slack reports as already taken by something
    /// this fake does not otherwise know about — a channel the bot cannot
    /// see (wrong workspace, or a scope the bot lacks), which is a real
    /// Slack refusal distinct from "unavailable".
    name_taken: Arc<Mutex<BTreeSet<String>>>,
    created_as: Arc<Mutex<Option<String>>>,
}

impl FakeSlack {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_unavailable(&self, unavailable: bool) {
        *self.unavailable.lock().expect("Slack fake lock poisoned") = unavailable;
    }

    #[must_use]
    pub fn invited_members(&self, channel_id: &str) -> Vec<String> {
        self.members
            .lock()
            .expect("Slack fake lock poisoned")
            .get(channel_id)
            .map(|members| members.iter().cloned().collect())
            .unwrap_or_default()
    }

    #[must_use]
    pub fn messages(&self) -> Vec<(String, String)> {
        self.messages
            .lock()
            .expect("Slack fake lock poisoned")
            .clone()
    }

    /// The current `(channel id, text)` of the message posted at `ts`.
    #[must_use]
    pub fn message_at(&self, ts: &str) -> Option<(String, String)> {
        self.timestamped
            .lock()
            .expect("Slack fake lock poisoned")
            .get(ts)
            .cloned()
    }

    /// Simulate someone deleting a posted message by hand.
    pub fn delete_message(&self, ts: &str) {
        self.timestamped
            .lock()
            .expect("Slack fake lock poisoned")
            .remove(ts);
    }

    /// Simulate a name Slack refuses on create with `name_taken` — a
    /// channel the bot cannot see, not a transport failure.
    pub fn simulate_name_taken(&self, project_code: &str) {
        self.name_taken
            .lock()
            .expect("Slack fake lock poisoned")
            .insert(project_code.to_string());
    }

    /// Simulate Slack creating the next channel as `name` instead of the name it was asked for.
    pub fn simulate_created_as(&self, name: &str) {
        *self.created_as.lock().expect("Slack fake lock poisoned") = Some(name.to_string());
    }

    /// Simulate someone archiving the channel by hand in Slack. It keeps its
    /// id (so [`SlackService::get_channel`] still finds it) but stops
    /// appearing in any name search, exactly like a real archived channel.
    pub fn archive(&self, channel_id: &str) {
        if let Some(channel) = self
            .by_id
            .lock()
            .expect("Slack fake lock poisoned")
            .get_mut(channel_id)
        {
            channel.is_archived = true;
        }
    }

    /// Simulate someone renaming the channel away from the Project code by
    /// hand. It keeps its id, so `get_channel` still finds it under its new
    /// name, but a name search for the old code no longer will.
    pub fn rename(&self, channel_id: &str, new_name: &str) {
        if let Some(channel) = self
            .by_id
            .lock()
            .expect("Slack fake lock poisoned")
            .get_mut(channel_id)
        {
            channel.name = new_name.to_string();
        }
    }

    /// Simulate a provider-side privacy change while the Project still
    /// records the channel id.
    pub fn set_public(&self, channel_id: &str) {
        if let Some(channel) = self
            .by_id
            .lock()
            .expect("Slack fake lock poisoned")
            .get_mut(channel_id)
        {
            channel.is_private = false;
        }
    }

    /// Simulate the provider deleting the channel while its id remains on the
    /// Project row.
    pub fn remove(&self, channel_id: &str) {
        self.by_id
            .lock()
            .expect("Slack fake lock poisoned")
            .remove(channel_id);
    }

    /// The current channel findable under `project_code` — `None` once that
    /// channel has been renamed or archived, matching what a name search
    /// would see.
    #[must_use]
    pub fn channel(&self, project_code: &str) -> Option<SlackChannel> {
        self.by_id
            .lock()
            .expect("Slack fake lock poisoned")
            .values()
            .find(|channel| !channel.is_archived && channel.name == project_code)
            .cloned()
    }

    fn check_available(&self) -> Result<(), SlackError> {
        if *self.unavailable.lock().expect("Slack fake lock poisoned") {
            Err(SlackError::Transport)
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl SlackService for FakeSlack {
    async fn post_private_note(
        &self,
        _channel_id: &str,
        _key: &str,
        _text: &str,
    ) -> Result<NoteReceipt, SlackError> {
        Err(SlackError::MissingCredential)
    }

    async fn find_private_channel(
        &self,
        project_code: &str,
    ) -> Result<Option<SlackChannel>, SlackError> {
        self.check_available()?;
        Ok(self.channel(project_code))
    }

    async fn create_private_channel(&self, project_code: &str) -> Result<SlackChannel, SlackError> {
        self.check_available()?;
        if let Some(channel) = self.channel(project_code) {
            return Ok(channel);
        }
        if self
            .name_taken
            .lock()
            .expect("Slack fake lock poisoned")
            .contains(project_code)
        {
            return Err(SlackError::NameTaken);
        }
        let mut next_id = self.next_id.lock().expect("Slack fake lock poisoned");
        *next_id += 1;
        let created_as = self
            .created_as
            .lock()
            .expect("Slack fake lock poisoned")
            .take();
        let channel = SlackChannel {
            id: format!("C{:016X}", *next_id),
            name: created_as.unwrap_or(project_code.to_string()),
            is_archived: false,
            is_private: true,
        };
        self.by_id
            .lock()
            .expect("Slack fake lock poisoned")
            .insert(channel.id.clone(), channel.clone());
        Ok(channel)
    }

    async fn invite_firm_members(
        &self,
        channel_id: &str,
        members: &[SlackMemberId],
    ) -> Result<(), SlackError> {
        self.check_available()?;
        let mut invited = self.members.lock().expect("Slack fake lock poisoned");
        let ids = invited.entry(channel_id.to_string()).or_default();
        ids.extend(members.iter().map(|member| member.0.clone()));
        Ok(())
    }

    async fn post_message(&self, channel_id: &str, text: &str) -> Result<(), SlackError> {
        self.check_available()?;
        self.messages
            .lock()
            .expect("Slack fake lock poisoned")
            .push((channel_id.to_string(), text.to_string()));
        Ok(())
    }

    async fn get_channel(&self, channel_id: &str) -> Result<Option<SlackChannel>, SlackError> {
        self.check_available()?;
        Ok(self
            .by_id
            .lock()
            .expect("Slack fake lock poisoned")
            .get(channel_id)
            .cloned())
    }

    async fn rename_channel(
        &self,
        channel_id: &str,
        channel_name: &str,
    ) -> Result<SlackChannel, SlackError> {
        self.check_available()?;
        if self.channel(channel_name).is_some()
            || self
                .name_taken
                .lock()
                .expect("Slack fake lock poisoned")
                .contains(channel_name)
        {
            return Err(SlackError::NameTaken);
        }
        let mut by_id = self.by_id.lock().expect("Slack fake lock poisoned");
        let channel = by_id.get_mut(channel_id).ok_or(SlackError::Api)?;
        channel.name = channel_name.to_string();
        Ok(channel.clone())
    }

    async fn archive_channel(&self, channel_id: &str) -> Result<bool, SlackError> {
        self.set_archived(channel_id, true)
    }

    async fn unarchive_channel(&self, channel_id: &str) -> Result<bool, SlackError> {
        self.set_archived(channel_id, false)
    }

    async fn post_message_ts(&self, channel_id: &str, text: &str) -> Result<String, SlackError> {
        self.post_message(channel_id, text).await?;
        let ts = format!("{}.000100", self.messages().len());
        self.timestamped
            .lock()
            .expect("Slack fake lock poisoned")
            .insert(ts.clone(), (channel_id.to_string(), text.to_string()));
        Ok(ts)
    }

    async fn update_message(
        &self,
        channel_id: &str,
        ts: &str,
        text: &str,
    ) -> Result<bool, SlackError> {
        self.check_available()?;
        let mut timestamped = self.timestamped.lock().expect("Slack fake lock poisoned");
        match timestamped.get_mut(ts) {
            Some((channel, current)) if channel == channel_id => {
                *current = text.to_string();
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

impl FakeSlack {
    /// Slack answers an archive of an archived channel, and an unarchive of
    /// an active one, with a refusal the adapter reads as "already so".
    fn set_archived(&self, channel_id: &str, archived: bool) -> Result<bool, SlackError> {
        self.check_available()?;
        let mut by_id = self.by_id.lock().expect("Slack fake lock poisoned");
        let channel = by_id.get_mut(channel_id).ok_or(SlackError::Api)?;
        if channel.is_archived == archived {
            return Ok(false);
        }
        channel.is_archived = archived;
        Ok(true)
    }
}

#[derive(Debug, Deserialize)]
struct ChannelResponse {
    ok: bool,
    #[serde(default)]
    channel: Option<SlackChannelBody>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
#[allow(clippy::struct_excessive_bools)] // Flags come directly from Slack's conversation object.
struct SlackChannelBody {
    id: String,
    name: String,
    #[serde(default)]
    is_archived: bool,
    #[serde(default)]
    is_private: bool,
    #[serde(default)]
    is_shared: bool,
    #[serde(default)]
    is_ext_shared: bool,
    #[serde(default)]
    is_pending_ext_shared: bool,
}

#[derive(Debug, Deserialize)]
struct BasicResponse {
    ok: bool,
    /// Slack's machine-readable error slug. Carried so a refusal can be told
    /// apart rather than reported as whatever the last caller assumed.
    #[serde(default)]
    error: Option<String>,
}

/// Slack Web API adapter. The bot token is injected by the Firm-secret
/// resolver; no deployment-wide token exists.
pub struct SlackClient {
    http: reqwest::Client,
    base_url: String,
    token: String,
    from_staging: bool,
}

impl std::fmt::Debug for SlackClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SlackClient")
            .field("base_url", &self.base_url)
            .finish_non_exhaustive()
    }
}

impl SlackClient {
    /// The production client. The bot token is the Firm's resolved provider
    /// credential. Staging labeling follows [`labels_slack_from_staging_env`].
    #[must_use]
    pub fn new(token: impl Into<String>) -> Self {
        Self::from_parts(token, SLACK_BASE_URL, labels_slack_from_staging_env())
    }

    /// Build a client against an explicit origin. Transport tests use this
    /// and do not inherit process staging labels, so a local
    /// `NAVIGATOR_SIMULATED_MATTERS=true` shell cannot rewrite their bodies.
    #[must_use]
    pub fn with_base_url(token: impl Into<String>, base_url: impl Into<String>) -> Self {
        Self::from_parts(token, base_url, false)
    }

    #[cfg(test)]
    fn with_staging_origin(
        token: impl Into<String>,
        base_url: impl Into<String>,
        from_staging: bool,
    ) -> Self {
        Self::from_parts(token, base_url, from_staging)
    }

    fn from_parts(
        token: impl Into<String>,
        base_url: impl Into<String>,
        from_staging: bool,
    ) -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: base_url.into().trim_end_matches('/').to_string(),
            token: token.into(),
            from_staging,
        }
    }

    /// Slack's read methods are `GET` with query parameters, and they do not
    /// accept a JSON body — a JSON `POST` to `conversations.list` comes back
    /// as `invalid_form_data` rather than a channel list. The write methods
    /// below do accept JSON, so the two transports are separate here.
    async fn get(
        &self,
        method: &str,
        query: &[(&str, String)],
    ) -> Result<serde_json::Value, SlackError> {
        let response = self
            .http
            .get(format!("{}/{method}", self.base_url))
            .bearer_auth(&self.token)
            .query(query)
            .send()
            .await
            .map_err(|_| SlackError::Transport)?;
        if !response.status().is_success() {
            return Err(SlackError::HttpStatus(response.status().as_u16()));
        }
        response.json().await.map_err(|_| SlackError::Transport)
    }

    async fn post(
        &self,
        method: &str,
        body: serde_json::Value,
    ) -> Result<serde_json::Value, SlackError> {
        self.send_post(
            self.http
                .post(format!("{}/{method}", self.base_url))
                .json(&body),
        )
        .await
    }

    async fn send_post(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<serde_json::Value, SlackError> {
        let response = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|_| SlackError::Transport)?;
        if !response.status().is_success() {
            return Err(SlackError::HttpStatus(response.status().as_u16()));
        }
        response.json().await.map_err(|_| SlackError::Transport)
    }
}

impl SlackClient {
    /// `chat.postMessage` carrying a Block Kit payload. The top-level `text`
    /// is the fallback derived from the blocks themselves, so notifications
    /// and screen readers preview the same words the blocks render.
    pub async fn post_blocks(
        &self,
        channel_id: &str,
        blocks: &[serde_json::Value],
    ) -> Result<(), SlackError> {
        let body = self
            .post(
                "chat.postMessage",
                json!({
                    "channel": channel_id,
                    "text": blocks_to_fallback_text(blocks),
                    "blocks": blocks,
                    "unfurl_links": false,
                    "unfurl_media": false,
                }),
            )
            .await?;
        let response: BasicResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if response.ok {
            Ok(())
        } else {
            Err(SlackError::Api)
        }
    }

    /// The private file-upload flow (Slack's v2 external upload): request a
    /// one-use upload URL, post the raw bytes to it, then complete the
    /// upload and return the file id an image block references through
    /// `slack_file`. The bytes never touch a publicly fetchable URL —
    /// confidential content stays inside Slack, per the jj build-out's
    /// locked image decision.
    ///
    /// The upload step is an HTTP `POST` of raw bytes to the returned
    /// `upload_url` (`application/octet-stream`), per Slack's documented
    /// v2 contract; no bearer header is sent to that pre-issued URL.
    pub async fn upload_file(&self, filename: &str, bytes: &[u8]) -> Result<String, SlackError> {
        let file = self.stage_file(filename, bytes.to_vec()).await?;
        let file_id = file.id.clone();
        self.complete_upload(json!({ "files": [file] })).await?;
        Ok(file_id)
    }

    /// Verify that the recorded Project conversation can receive confidential files.
    ///
    /// # Errors
    /// Slack refuses the lookup or the channel is absent, archived, public, or shared.
    pub async fn verify_private_file_channel(&self, channel_id: &str) -> Result<(), SlackError> {
        let body = self
            .get("conversations.info", &[("channel", channel_id.to_owned())])
            .await?;
        let response: ChannelResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if response.ok
            && response.channel.is_some_and(|channel| {
                channel.id == channel_id
                    && channel.is_private
                    && !channel.is_archived
                    && !channel.is_shared
                    && !channel.is_ext_shared
                    && !channel.is_pending_ext_shared
            })
        {
            Ok(())
        } else {
            Err(SlackError::NotPrivate)
        }
    }

    /// Upload bytes to Slack's temporary file store without posting to a conversation.
    ///
    /// # Errors
    /// Slack refuses the upload or the transport fails.
    pub async fn stage_file(
        &self,
        filename: &str,
        bytes: Vec<u8>,
    ) -> Result<StagedFile, SlackError> {
        let request = self
            .http
            .post(format!("{}/files.getUploadURLExternal", self.base_url))
            .form(&[("filename", filename), ("length", &bytes.len().to_string())]);
        let body = self.send_post(request).await?;
        let requested: UploadUrlResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if !requested.ok {
            return Err(SlackError::Api);
        }
        let upload_url = requested.upload_url.ok_or(SlackError::IncompleteResponse)?;
        let file_id = requested.file_id.ok_or(SlackError::IncompleteResponse)?;

        let uploaded = self
            .http
            .post(&upload_url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes)
            .send()
            .await
            .map_err(|_| SlackError::Transport)?;
        if !uploaded.status().is_success() {
            return Err(SlackError::HttpStatus(uploaded.status().as_u16()));
        }

        Ok(StagedFile {
            id: file_id,
            title: filename.to_owned(),
        })
    }

    /// Share staged files together in one channel message with its introductory text.
    ///
    /// # Errors
    /// Slack refuses to share the files or the transport fails.
    pub async fn share_files(
        &self,
        channel_id: &str,
        comment: &str,
        files: Vec<StagedFile>,
    ) -> Result<(), SlackError> {
        self.complete_upload(json!({
            "channel_id": channel_id,
            "initial_comment": outbound_slack_text(comment, self.from_staging),
            "files": files,
        }))
        .await
    }

    async fn complete_upload(&self, body: serde_json::Value) -> Result<(), SlackError> {
        let body = self.post("files.completeUploadExternal", body).await?;
        let response: BasicResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if response.ok {
            Ok(())
        } else {
            Err(SlackError::Api)
        }
    }
}

/// A temporary Slack upload that has not been shared.
#[derive(serde::Serialize)]
pub struct StagedFile {
    id: String,
    title: String,
}

#[derive(Debug, Deserialize)]
struct UploadUrlResponse {
    ok: bool,
    #[serde(default)]
    upload_url: Option<String>,
    #[serde(default)]
    file_id: Option<String>,
}

#[async_trait]
impl SlackService for SlackClient {
    async fn post_private_note(
        &self,
        channel_id: &str,
        key: &str,
        text: &str,
    ) -> Result<NoteReceipt, SlackError> {
        self.deliver_note(channel_id, key, text).await
    }

    async fn find_private_channel(
        &self,
        project_code: &str,
    ) -> Result<Option<SlackChannel>, SlackError> {
        let mut cursor = String::new();
        for _ in 0..MAX_CHANNEL_PAGES {
            let mut query = vec![
                ("types", "private_channel".to_string()),
                ("limit", CHANNEL_PAGE_SIZE.to_string()),
                ("exclude_archived", "true".to_string()),
            ];
            if !cursor.is_empty() {
                query.push(("cursor", cursor.clone()));
            }
            let body = self.get("conversations.list", &query).await?;
            let response: ChannelListResponse =
                serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
            if !response.ok {
                return Err(SlackError::Api);
            }
            if let Some(channel) = response
                .channels
                .into_iter()
                .find(|channel| channel.name == project_code)
            {
                return Ok(Some(SlackChannel {
                    id: channel.id,
                    name: channel.name,
                    is_archived: channel.is_archived,
                    is_private: channel.is_private,
                }));
            }
            // An empty `next_cursor` is how Slack says "last page"; it is
            // present and empty rather than absent, so both are the end.
            match response.response_metadata.and_then(|meta| meta.next_cursor) {
                Some(next) if !next.is_empty() => cursor = next,
                _ => return Ok(None),
            }
        }
        Ok(None)
    }

    async fn create_private_channel(&self, project_code: &str) -> Result<SlackChannel, SlackError> {
        let body = self
            .post(
                "conversations.create",
                json!({ "name": project_code, "is_private": true }),
            )
            .await?;
        let response: ChannelResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if !response.ok {
            // Only `name_taken` means the name is taken. Reporting every
            // refusal as a name collision sends an operator to rename a
            // channel when the real answer is a missing scope or a revoked
            // token.
            return Err(if response.error.as_deref() == Some("name_taken") {
                SlackError::NameTaken
            } else {
                SlackError::Api
            });
        }
        let channel = response.channel.ok_or(SlackError::IncompleteResponse)?;
        if !channel.is_private {
            return Err(SlackError::NotPrivate);
        }
        if channel.name != project_code {
            return Err(SlackError::Api);
        }
        Ok(SlackChannel {
            id: channel.id,
            name: channel.name,
            is_archived: channel.is_archived,
            is_private: channel.is_private,
        })
    }

    async fn invite_firm_members(
        &self,
        channel_id: &str,
        members: &[SlackMemberId],
    ) -> Result<(), SlackError> {
        if members.is_empty() {
            return Ok(());
        }
        let body = self
            .post(
                "conversations.invite",
                json!({
                    "channel": channel_id,
                    "users": members.iter().map(SlackMemberId::as_str).collect::<Vec<_>>().join(",")
                }),
            )
            .await?;
        let response: BasicResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        // `already_in_channel` is what Slack answers when the member this
        // call names is already there, which is the steady state of an
        // idempotent ensure — treating it as a failure would make every
        // re-run of a provisioned channel report an error.
        if response.ok || response.error.as_deref() == Some("already_in_channel") {
            Ok(())
        } else {
            Err(SlackError::Api)
        }
    }

    async fn post_message(&self, channel_id: &str, text: &str) -> Result<(), SlackError> {
        let text = outbound_slack_text(text, self.from_staging);
        let body = self
            .post(
                "chat.postMessage",
                json!({ "channel": channel_id, "text": text }),
            )
            .await?;
        let response: BasicResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if response.ok {
            Ok(())
        } else {
            Err(SlackError::Api)
        }
    }

    /// `conversations.info` — the direct lookup [`SlackService::get_channel`]
    /// promises. Slack answers a dead id with `ok: false, error:
    /// "channel_not_found"`, which maps to `Ok(None)` rather than an error
    /// since "gone" is an answer this call is specifically meant to give;
    /// every other refusal is a real transport/API failure.
    async fn get_channel(&self, channel_id: &str) -> Result<Option<SlackChannel>, SlackError> {
        let body = self
            .get("conversations.info", &[("channel", channel_id.to_string())])
            .await?;
        let response: ChannelResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if !response.ok {
            // Only a dead id means "gone". Every other refusal (a revoked
            // scope, a bad token) is a real failure and must not be reported
            // as if the channel had simply disappeared.
            return if response.error.as_deref() == Some("channel_not_found") {
                Ok(None)
            } else {
                Err(SlackError::Api)
            };
        }
        let channel = response.channel.ok_or(SlackError::IncompleteResponse)?;
        Ok(Some(SlackChannel {
            id: channel.id,
            name: channel.name,
            is_archived: channel.is_archived,
            is_private: channel.is_private
                && !channel.is_shared
                && !channel.is_ext_shared
                && !channel.is_pending_ext_shared,
        }))
    }

    /// `conversations.rename` — the id survives, so the recorded coordinate
    /// and the channel's history do too.
    async fn rename_channel(
        &self,
        channel_id: &str,
        channel_name: &str,
    ) -> Result<SlackChannel, SlackError> {
        let body = self
            .post(
                "conversations.rename",
                json!({ "channel": channel_id, "name": channel_name }),
            )
            .await?;
        let response: ChannelResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if !response.ok {
            return Err(if response.error.as_deref() == Some("name_taken") {
                SlackError::NameTaken
            } else {
                SlackError::Api
            });
        }
        let channel = response.channel.ok_or(SlackError::IncompleteResponse)?;
        Ok(SlackChannel {
            id: channel.id,
            name: channel.name,
            is_archived: channel.is_archived,
            is_private: channel.is_private,
        })
    }

    /// `conversations.archive`. Slack's `already_archived` is the steady
    /// state of a re-run, not a failure.
    async fn archive_channel(&self, channel_id: &str) -> Result<bool, SlackError> {
        self.toggle_archive("conversations.archive", channel_id, "already_archived")
            .await
    }

    /// `conversations.unarchive`. Slack's `not_archived` is the steady state
    /// of a re-run, not a failure.
    async fn unarchive_channel(&self, channel_id: &str) -> Result<bool, SlackError> {
        self.toggle_archive("conversations.unarchive", channel_id, "not_archived")
            .await
    }

    async fn post_message_ts(&self, channel_id: &str, text: &str) -> Result<String, SlackError> {
        let text = outbound_slack_text(text, self.from_staging);
        let body = self
            .post(
                "chat.postMessage",
                json!({
                    "channel": channel_id,
                    "text": text,
                    "unfurl_links": false,
                    "unfurl_media": false,
                }),
            )
            .await?;
        let response: MessageResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        if !response.ok {
            return Err(SlackError::Api);
        }
        response
            .ts
            .filter(|ts| !ts.is_empty())
            .ok_or(SlackError::IncompleteResponse)
    }

    /// `chat.update`. A message deleted in Slack answers `message_not_found`,
    /// which is reported as `Ok(false)` so the caller posts a fresh one.
    async fn update_message(
        &self,
        channel_id: &str,
        ts: &str,
        text: &str,
    ) -> Result<bool, SlackError> {
        let text = outbound_slack_text(text, self.from_staging);
        let body = self
            .post(
                "chat.update",
                json!({ "channel": channel_id, "ts": ts, "text": text }),
            )
            .await?;
        let response: BasicResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        match (response.ok, response.error.as_deref()) {
            (true, _) => Ok(true),
            (false, Some("message_not_found")) => Ok(false),
            (false, _) => Err(SlackError::Api),
        }
    }
}

impl SlackClient {
    async fn toggle_archive(
        &self,
        method: &str,
        channel_id: &str,
        already: &str,
    ) -> Result<bool, SlackError> {
        let body = self.post(method, json!({ "channel": channel_id })).await?;
        let response: BasicResponse =
            serde_json::from_value(body).map_err(|_| SlackError::IncompleteResponse)?;
        match (response.ok, response.error.as_deref()) {
            (true, _) => Ok(true),
            (false, Some(error)) if error == already => Ok(false),
            (false, _) => Err(SlackError::Api),
        }
    }
}

#[derive(Debug, Deserialize)]
struct MessageResponse {
    ok: bool,
    #[serde(default)]
    ts: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ChannelListResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    channels: Vec<SlackChannelBody>,
    #[serde(default)]
    response_metadata: Option<ResponseMetadata>,
}

#[derive(Debug, Deserialize)]
struct ResponseMetadata {
    #[serde(default)]
    next_cursor: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{
        blocks_to_fallback_text, converge_recorded_channel, labels_slack_from_staging_from,
        outbound_slack_text, ChannelLifecycle, FakeSlack, SlackChannel, SlackClient, SlackError,
        SlackMemberId, SlackService, SLACK_STAGING_MARK,
    };
    use wiremock::matchers::{body_partial_json, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// Every service goes through the same trait object, as the portal calls it.
    async fn ensure(
        service: &dyn SlackService,
        channel_name: &str,
        members: &[SlackMemberId],
    ) -> Result<(SlackChannel, bool), SlackError> {
        super::ensure_private_channel(service, channel_name, members).await
    }

    #[tokio::test]
    async fn http_refusals_and_unacknowledged_uploads_surface_as_errors() {
        let refusing = MockServer::start().await;
        Mock::given(wiremock::matchers::any())
            .respond_with(ResponseTemplate::new(500))
            .mount(&refusing)
            .await;
        let client = SlackClient::with_base_url("xoxb-synthetic", refusing.uri());
        assert!(matches!(
            client.verify_private_file_channel("C1").await,
            Err(SlackError::HttpStatus(500))
        ));
        assert!(matches!(
            client.post_blocks("C1", &[]).await,
            Err(SlackError::HttpStatus(500))
        ));

        let slack = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/files.getUploadURLExternal"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "upload_url": format!("{}/upload", slack.uri()),
                "file_id": "F1"
            })))
            .mount(&slack)
            .await;
        Mock::given(method("POST"))
            .and(path("/upload"))
            .respond_with(ResponseTemplate::new(200))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&slack)
            .await;
        Mock::given(method("POST"))
            .and(path("/upload"))
            .respond_with(ResponseTemplate::new(413))
            .mount(&slack)
            .await;
        Mock::given(method("POST"))
            .and(path("/files.completeUploadExternal"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": false})),
            )
            .mount(&slack)
            .await;
        let client = SlackClient::with_base_url("xoxb-synthetic", slack.uri());
        assert!(matches!(
            client.upload_file("chart.png", b"png").await,
            Err(SlackError::Api)
        ));
        assert!(matches!(
            client.stage_file("chart.png", b"png".to_vec()).await,
            Err(SlackError::HttpStatus(413))
        ));
        let debug = format!("{:?}", SlackClient::new("xoxb-synthetic"));
        assert!(
            debug.contains("slack.com") && !debug.contains("xoxb"),
            "{debug}"
        );
    }

    #[tokio::test]
    async fn the_fake_refuses_a_taken_name_and_has_no_note_credential() {
        let slack = FakeSlack::default();
        slack.simulate_name_taken("sample-project");
        assert!(matches!(
            ensure(&slack, "sample-project", &[]).await,
            Err(SlackError::NameTaken)
        ));
        assert!(matches!(
            slack.post_private_note("C1", "key", "text").await,
            Err(SlackError::MissingCredential)
        ));
    }

    /// Slack's read methods are `GET` with query parameters. This asserts the
    /// transport and the cursor: the channel lives on the second page, so a
    /// client that read one page and stopped would report it missing — and
    /// `ensure` would then create a duplicate of a channel that exists.
    #[tokio::test]
    async fn channel_lookup_is_a_get_that_follows_the_cursor() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/conversations.list"))
            .and(query_param("cursor", "page-2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "channels": [{ "id": "C2", "name": "sample-project", "is_private": true }],
                "response_metadata": { "next_cursor": "" }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/conversations.list"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "channels": [{ "id": "C1", "name": "another-matter", "is_private": true }],
                "response_metadata": { "next_cursor": "page-2" }
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = SlackClient::with_base_url("test-token", server.uri());
        let found = client
            .find_private_channel("sample-project")
            .await
            .unwrap()
            .expect("the channel on the second page is found");
        assert_eq!(found.id, "C2");
    }

    /// A channel under another name is not the one the caller asked for.
    #[tokio::test]
    async fn a_channel_created_under_another_name_is_refused() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/conversations.list"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true, "channels": [], "response_metadata": { "next_cursor": "" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/conversations.create"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "channel": { "id": "C3", "name": "sample-project-2", "is_private": true }
            })))
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        assert!(matches!(
            ensure(&client, "sample-project", &[]).await,
            Err(SlackError::Api)
        ));
    }

    /// Only `name_taken` means the name is taken. A missing scope reported as
    /// a name collision sends an operator to rename a channel that is fine.
    #[tokio::test]
    async fn a_refusal_is_reported_as_itself_not_as_a_name_collision() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/conversations.create"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": false, "error": "missing_scope" })),
            )
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        assert!(matches!(
            client.create_private_channel("sample-project").await,
            Err(SlackError::Api)
        ));
    }

    /// A member already in the channel is the steady state of an idempotent
    /// ensure, so the re-run must succeed rather than report a failure.
    #[tokio::test]
    async fn an_invite_for_an_existing_member_is_not_a_failure() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/conversations.invite"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({ "ok": false, "error": "already_in_channel" }),
                ),
            )
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        client
            .invite_firm_members("C1", &[SlackMemberId::new("U123").unwrap()])
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn private_channel_invites_only_external_firm_ids_and_is_idempotent() {
        let slack = FakeSlack::new();
        let members = vec![
            SlackMemberId::new("U123").unwrap(),
            SlackMemberId::new("U456").unwrap(),
        ];
        let (first, created) = ensure(&slack, "sample-project", &members).await.unwrap();
        let (second, created_again) = ensure(&slack, "sample-project", &members).await.unwrap();
        assert_eq!(first, second);
        assert!(created, "the first ensure creates the Firm-private channel");
        assert!(
            !created_again,
            "a re-run adopts the existing channel and must not report a creation"
        );
        assert_eq!(slack.invited_members(&first.id), vec!["U123", "U456"]);
    }

    #[tokio::test]
    async fn a_public_channel_with_the_project_name_is_refused() {
        let slack = FakeSlack::new();
        let (channel, _) = ensure(&slack, "sample-project", &[]).await.unwrap();
        slack.set_public(&channel.id);
        assert!(matches!(
            ensure(&slack, "sample-project", &[]).await,
            Err(SlackError::NotPrivate)
        ));
    }

    #[tokio::test]
    async fn a_channel_created_under_another_name_receives_no_members() {
        let slack = FakeSlack::new();
        slack.simulate_created_as("another-project");
        let members = [SlackMemberId::new("U123").unwrap()];
        let refused = ensure(&slack, "sample-project", &members).await;
        assert!(matches!(refused, Err(SlackError::Api)));
        let created = slack.channel("another-project").unwrap();
        assert!(slack.invited_members(&created.id).is_empty());
    }

    #[tokio::test]
    async fn unavailable_lookup_does_not_create_or_invite() {
        let slack = FakeSlack::new();
        slack.set_unavailable(true);
        let member = SlackMemberId::new("U123").unwrap();
        assert!(matches!(
            ensure(&slack, "sample-project", &[member]).await,
            Err(SlackError::Transport)
        ));
        assert!(slack.messages().is_empty());
    }

    #[test]
    fn member_ids_reject_email_shaped_values() {
        assert!(SlackMemberId::new("person@example.com").is_err());
    }

    /// Persistent staging is production-profile plus an explicit simulated
    /// matters flag. Local KIND (`dev`) and real production do not label.
    #[test]
    fn staging_slack_label_follows_simulated_matters_on_production_profile() {
        let lookup = |pairs: &[(&str, &str)]| {
            let owned: Vec<(String, String)> = pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect();
            move |key: &str| owned.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
        };
        assert!(
            labels_slack_from_staging_from(lookup(&[("NAVIGATOR_SIMULATED_MATTERS", "true")])),
            "unset NAVIGATOR_ENVIRONMENT is production"
        );
        assert!(labels_slack_from_staging_from(lookup(&[
            ("NAVIGATOR_ENVIRONMENT", "production"),
            ("NAVIGATOR_SIMULATED_MATTERS", "true"),
        ])));
        assert!(!labels_slack_from_staging_from(lookup(&[
            ("NAVIGATOR_ENVIRONMENT", "dev"),
            ("NAVIGATOR_SIMULATED_MATTERS", "true"),
        ])));
        assert!(!labels_slack_from_staging_from(lookup(&[(
            "NAVIGATOR_ENVIRONMENT",
            "production"
        )])));
        assert!(!labels_slack_from_staging_from(lookup(&[
            ("NAVIGATOR_ENVIRONMENT", "production"),
            ("NAVIGATOR_SIMULATED_MATTERS", "false"),
        ])));
    }

    #[test]
    fn outbound_slack_text_appends_from_staging_once() {
        assert_eq!(outbound_slack_text("hello", false), "hello");
        assert_eq!(
            outbound_slack_text("hello", true),
            format!("hello\n{SLACK_STAGING_MARK}")
        );
        assert_eq!(
            outbound_slack_text("hello\nfrom Staging", true),
            "hello\nfrom Staging"
        );
        assert_eq!(outbound_slack_text("", true), SLACK_STAGING_MARK);
        assert_eq!(
            outbound_slack_text("*Heartbeat*\n```\nok\n```", true),
            format!("*Heartbeat*\n```\nok\n```\n{SLACK_STAGING_MARK}")
        );
    }

    #[tokio::test]
    async fn staging_post_message_appends_from_staging() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat.postMessage"))
            .and(body_partial_json(serde_json::json!({
                "channel": "C1",
                "text": "A client viewed this Project in the portal.\nfrom Staging"
            })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "ok": true })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let client = SlackClient::with_staging_origin("test-token", server.uri(), true);
        client
            .post_message("C1", "A client viewed this Project in the portal.")
            .await
            .unwrap();
    }

    /// A name search can never see an archived or renamed channel —
    /// `conversations.list` is called with `exclude_archived: true`, and a
    /// rename means the name no longer matches the query. `get_channel` is
    /// the only lookup that still finds either, by going straight to the
    /// recorded id.
    #[tokio::test]
    async fn get_channel_sees_an_archived_or_renamed_channel_a_search_would_miss() {
        let slack = FakeSlack::new();
        let (channel, _) = ensure(&slack, "sample-project", &[]).await.unwrap();

        slack.archive(&channel.id);
        assert_eq!(
            slack.find_private_channel("sample-project").await.unwrap(),
            None
        );
        let looked_up = slack
            .get_channel(&channel.id)
            .await
            .unwrap()
            .expect("still resolves by id");
        assert!(looked_up.is_archived);
        assert_eq!(looked_up.name, "sample-project");

        let slack = FakeSlack::new();
        let (channel, _) = ensure(&slack, "renamed-project", &[]).await.unwrap();
        slack.rename(&channel.id, "someone-renamed-this");
        assert_eq!(
            slack.find_private_channel("renamed-project").await.unwrap(),
            None
        );
        let looked_up = slack
            .get_channel(&channel.id)
            .await
            .unwrap()
            .expect("still resolves by id");
        assert!(!looked_up.is_archived);
        assert_eq!(looked_up.name, "someone-renamed-this");
    }

    /// ENG-1286: a rename keeps the id, so a recorded coordinate survives it,
    /// and a name another channel already holds is refused as `name_taken`.
    #[tokio::test]
    async fn rename_keeps_the_id_and_refuses_a_taken_name() {
        let slack = FakeSlack::new();
        let (channel, _) = ensure(&slack, "project-sample", &[]).await.unwrap();
        let renamed = slack
            .rename_channel(&channel.id, "navigator-sample")
            .await
            .unwrap();
        assert_eq!(renamed.id, channel.id);
        assert_eq!(renamed.name, "navigator-sample");
        assert_eq!(
            slack.find_private_channel("project-sample").await.unwrap(),
            None
        );
        let (other, _) = ensure(&slack, "navigator-other", &[]).await.unwrap();
        assert!(matches!(
            slack.rename_channel(&other.id, "navigator-sample").await,
            Err(SlackError::NameTaken)
        ));
        assert!(matches!(
            slack.rename_channel("never-created", "navigator-x").await,
            Err(SlackError::Api)
        ));
    }

    #[tokio::test]
    async fn rename_posts_the_channel_and_name_and_reports_a_taken_name() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/conversations.rename"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "channel": "C1",
                "name": "navigator-sample"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "channel": { "id": "C1", "name": "navigator-sample", "is_private": true, "is_archived": false }
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/conversations.rename"))
            .and(wiremock::matchers::body_json(serde_json::json!({
                "channel": "C2",
                "name": "navigator-taken"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": false,
                "error": "name_taken"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        let renamed = client
            .rename_channel("C1", "navigator-sample")
            .await
            .unwrap();
        assert_eq!(
            (renamed.id.as_str(), renamed.name.as_str()),
            ("C1", "navigator-sample")
        );
        assert!(matches!(
            client.rename_channel("C2", "navigator-taken").await,
            Err(SlackError::NameTaken)
        ));
    }

    /// `chat.update` addresses the message by channel and timestamp, and a
    /// message deleted in Slack is "gone", not a failure, so the caller can
    /// post a fresh one.
    #[tokio::test]
    async fn a_message_is_posted_with_its_ts_and_updated_in_place() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat.postMessage"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                serde_json::json!({ "ok": true, "channel": "C1", "ts": "1700000000.000100" }),
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/chat.update"))
            .and(body_partial_json(
                serde_json::json!({ "channel": "C1", "ts": "1700000000.000100" }),
            ))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "ok": true })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/chat.update"))
            .and(body_partial_json(serde_json::json!({ "ts": "1.2" })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({ "ok": false, "error": "message_not_found" }),
                ),
            )
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        let ts = client.post_message_ts("C1", "first").await.unwrap();
        assert_eq!(ts, "1700000000.000100");
        assert!(client.update_message("C1", &ts, "second").await.unwrap());
        assert!(!client.update_message("C1", "1.2", "third").await.unwrap());
    }

    /// Slack answers an archive of an archived channel with `already_archived`,
    /// the steady state of a re-run, so it reads as "nothing to do".
    #[tokio::test]
    async fn a_public_recorded_channel_is_never_archived() {
        let slack = FakeSlack::default();
        let channel = slack.create_private_channel("example").await.unwrap();
        slack.set_public(&channel.id);
        assert!(matches!(
            converge_recorded_channel(&slack, &channel.id, false, false).await,
            Err(SlackError::NotPrivate)
        ));
        assert!(
            !slack
                .get_channel(&channel.id)
                .await
                .unwrap()
                .unwrap()
                .is_archived
        );
    }

    #[tokio::test]
    async fn archiving_posts_the_channel_and_reads_already_archived_as_no_change() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/conversations.archive"))
            .and(body_partial_json(serde_json::json!({ "channel": "C1" })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "ok": true })),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/conversations.archive"))
            .and(body_partial_json(serde_json::json!({ "channel": "C2" })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": false, "error": "already_archived" })),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/conversations.archive"))
            .and(body_partial_json(serde_json::json!({ "channel": "C3" })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": false, "error": "missing_scope" })),
            )
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        assert!(client.archive_channel("C1").await.unwrap());
        assert!(!client.archive_channel("C2").await.unwrap());
        assert!(matches!(
            client.archive_channel("C3").await,
            Err(SlackError::Api)
        ));
    }

    /// Slack answers an unarchive of an active channel with `not_archived`,
    /// the steady state of a re-run, so it reads as "nothing to do".
    #[tokio::test]
    async fn unarchiving_posts_the_channel_and_reads_not_archived_as_no_change() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/conversations.unarchive"))
            .and(body_partial_json(serde_json::json!({ "channel": "C1" })))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({ "ok": true })),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/conversations.unarchive"))
            .and(body_partial_json(serde_json::json!({ "channel": "C2" })))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": false, "error": "not_archived" })),
            )
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        assert!(client.unarchive_channel("C1").await.unwrap());
        assert!(!client.unarchive_channel("C2").await.unwrap());
    }

    /// The Project records the channel's id, so a channel renamed by hand is
    /// still converged. A closed Project's channel is archived once, an open
    /// Project's archived channel is unarchived once, a deleted channel is
    /// reported missing rather than failing, and a dry run changes nothing.
    #[tokio::test]
    async fn a_recorded_channel_follows_the_projects_status_whatever_its_name() {
        let slack = FakeSlack::new();
        let (channel, _) = ensure(&slack, "navigator-sample", &[]).await.unwrap();
        slack.rename(&channel.id, "renamed-by-hand");
        let is_archived = || async {
            slack
                .get_channel(&channel.id)
                .await
                .unwrap()
                .unwrap()
                .is_archived
        };

        // Closed: dry run reports, then archive, then steady state.
        assert_eq!(
            converge_recorded_channel(&slack, &channel.id, false, true)
                .await
                .unwrap(),
            ChannelLifecycle::WouldArchive
        );
        assert!(!is_archived().await, "a dry run archives nothing");
        assert_eq!(
            converge_recorded_channel(&slack, &channel.id, false, false)
                .await
                .unwrap(),
            ChannelLifecycle::Archived
        );
        assert!(is_archived().await);
        assert_eq!(
            converge_recorded_channel(&slack, &channel.id, false, false)
                .await
                .unwrap(),
            ChannelLifecycle::Unchanged
        );

        // Reopened: dry run reports, then unarchive, then steady state.
        assert_eq!(
            converge_recorded_channel(&slack, &channel.id, true, true)
                .await
                .unwrap(),
            ChannelLifecycle::WouldUnarchive
        );
        assert!(is_archived().await, "a dry run unarchives nothing");
        assert_eq!(
            converge_recorded_channel(&slack, &channel.id, true, false)
                .await
                .unwrap(),
            ChannelLifecycle::Unarchived
        );
        assert!(!is_archived().await);
        assert_eq!(
            converge_recorded_channel(&slack, &channel.id, true, false)
                .await
                .unwrap(),
            ChannelLifecycle::Unchanged
        );

        slack.remove(&channel.id);
        assert_eq!(
            converge_recorded_channel(&slack, &channel.id, false, false)
                .await
                .unwrap(),
            ChannelLifecycle::Missing
        );
        slack.set_unavailable(true);
        assert!(converge_recorded_channel(&slack, "C1", true, false)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn get_channel_returns_none_for_an_id_that_was_never_created() {
        let slack = FakeSlack::new();
        assert_eq!(slack.get_channel("never-created").await.unwrap(), None);
    }

    #[test]
    fn channel_url_is_the_archives_form() {
        assert_eq!(
            super::channel_url("C0123456789"),
            "https://slack.com/archives/C0123456789"
        );
    }

    #[test]
    fn blocks_to_fallback_text_carries_the_blocks_own_words() {
        let blocks = serde_json::json!([
            {
                "type": "header",
                "text": { "type": "plain_text", "text": "Push to sample-project" }
            },
            {
                "type": "section",
                "text": { "type": "mrkdwn", "text": "*qvrpxyq* — amend the filing" },
                "fields": [
                    { "type": "mrkdwn", "text": "*Author:* T-bot" },
                    { "type": "plain_text", "text": "+12 −3" }
                ]
            },
            {
                "type": "context",
                "elements": [{ "type": "mrkdwn", "text": "by Navigator" }]
            },
            { "type": "image", "image_url": "irrelevant", "alt_text": "chart" }
        ]);
        assert_eq!(
            blocks_to_fallback_text(blocks.as_array().unwrap()),
            "Push to sample-project\n*qvrpxyq* — amend the filing\n*Author:* T-bot\n+12 −3\nby Navigator"
        );
    }

    #[test]
    fn blocks_without_text_degrade_to_an_empty_fallback() {
        let blocks = serde_json::json!([
            { "type": "image", "image_url": "internal", "alt_text": "diff chart" },
            { "type": "divider" }
        ]);
        assert_eq!(blocks_to_fallback_text(blocks.as_array().unwrap()), "");
        assert_eq!(blocks_to_fallback_text(&[]), "");
    }

    /// `chat.postMessage` must carry the blocks themselves plus the derived
    /// fallback text — Slack renders blocks only when a top-level `text`
    /// accompanies them.
    #[tokio::test]
    async fn post_blocks_posts_the_block_kit_payload() {
        use wiremock::matchers::{body_partial_json, method, path};

        let blocks = serde_json::json!([
            { "type": "header", "text": { "type": "plain_text", "text": "Push to sample-project" } },
            { "type": "section", "text": { "type": "mrkdwn", "text": "*qvrpxyq* — amend the filing" } }
        ]);
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat.postMessage"))
            .and(body_partial_json(serde_json::json!({
                "channel": "C1",
                "text": "Push to sample-project\n*qvrpxyq* — amend the filing",
                "blocks": blocks
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true, "channel": "C1", "ts": "1773000000.000100"
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = SlackClient::with_base_url("test-token", server.uri());
        client
            .post_blocks("C1", blocks.as_array().unwrap())
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_blocks_refusal_is_an_api_error() {
        use wiremock::matchers::{method, path};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/chat.postMessage"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": false, "error": "invalid_blocks" })),
            )
            .mount(&server)
            .await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        assert!(matches!(
            client.post_blocks("C1", &[]).await,
            Err(SlackError::Api)
        ));
    }

    /// The private upload flow: request the one-use URL, post the raw bytes
    /// to it, complete the upload, and keep the file id an image block
    /// references through `slack_file` — no publicly fetchable URL anywhere.
    #[tokio::test]
    async fn the_upload_flow_completes_and_yields_the_file_id() {
        use wiremock::matchers::{body_partial_json, body_string, header, method, path};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/files.getUploadURLExternal"))
            .and(header("content-type", "application/x-www-form-urlencoded"))
            .and(body_string("filename=diff-chart.png&length=12"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "upload_url": format!("{}/files-upload/one-use", server.uri()),
                "file_id": "F012AB3CDE4"
            })))
            .expect(1)
            .mount(&server)
            .await;
        // The byte upload goes to Slack's file-upload service, not the Web
        // API origin: no bearer header, raw octet-stream body.
        Mock::given(method("POST"))
            .and(path("/files-upload/one-use"))
            .and(header("content-type", "application/octet-stream"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/files.completeUploadExternal"))
            .and(body_partial_json(serde_json::json!({
                "files": [{ "id": "F012AB3CDE4", "title": "diff-chart.png" }]
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true,
                "files": [{ "id": "F012AB3CDE4" }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let client = SlackClient::with_base_url("test-token", server.uri());
        let file_id = client
            .upload_file("diff-chart.png", b"PNG-DATA-12\n")
            .await
            .unwrap();
        assert_eq!(file_id, "F012AB3CDE4");
    }

    #[tokio::test]
    async fn file_ready_delivery_shares_the_document_bytes_with_its_channel_update() {
        use wiremock::matchers::{
            body_bytes, body_json, body_string, header, method, path, query_param,
        };

        let server = MockServer::start().await;
        let client = SlackClient::with_base_url("test-token", server.uri());
        for (channel, shared) in [("G-good", false), ("G-shared", true)] {
            Mock::given(method("GET"))
                .and(path("/conversations.info"))
                .and(query_param("channel", channel))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "ok": true, "channel": {
                        "id": channel, "name": "synthetic-project", "is_private": true,
                        "is_ext_shared": shared
                    }
                })))
                .expect(1)
                .mount(&server)
                .await;
        }
        assert!(matches!(
            client.verify_private_file_channel("G-shared").await,
            Err(SlackError::NotPrivate)
        ));
        client.verify_private_file_channel("G-good").await.unwrap();

        let bytes = b"%PDF-synthetic";
        Mock::given(method("POST"))
            .and(path("/files.getUploadURLExternal"))
            .and(header("content-type", "application/x-www-form-urlencoded"))
            .and(body_string(format!(
                "filename=motion.pdf&length={}",
                bytes.len()
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "ok": true, "file_id": "F1", "upload_url": format!("{}/upload", server.uri())
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/upload"))
            .and(body_bytes(bytes.to_vec()))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/files.completeUploadExternal"))
            .and(body_json(serde_json::json!({
                "files": [{"id": "F1", "title": "motion.pdf"}],
                "channel_id": "G-good", "initial_comment": "File-Ready documents from Forgejo"
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"ok": true})))
            .expect(1)
            .mount(&server)
            .await;
        let file = client
            .stage_file("motion.pdf", bytes.to_vec())
            .await
            .unwrap();
        client
            .share_files("G-good", "File-Ready documents from Forgejo", vec![file])
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_upload_url_refusal_fails_before_any_bytes_move() {
        use wiremock::matchers::{method, path};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/files.getUploadURLExternal"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "ok": false, "error": "not_allowed" })),
            )
            .expect(1)
            .mount(&server)
            .await;

        let client = SlackClient::with_base_url("test-token", server.uri());
        assert!(matches!(
            client.upload_file("diff-chart.png", b"PNG-DATA").await,
            Err(SlackError::Api)
        ));
    }

    #[tokio::test]
    async fn only_a_changed_archive_state_is_reported_as_a_change() {
        let slack = FakeSlack::new();
        let (channel, _) = ensure(&slack, "navigator-sample", &[]).await.unwrap();
        assert!(!slack.set_archived(&channel.id, false).unwrap());
        assert!(slack.set_archived(&channel.id, true).unwrap());
        assert!(!slack.set_archived(&channel.id, true).unwrap());
    }

    #[test]
    fn a_malformed_block_adds_no_words_to_the_fallback() {
        let blocks = [
            serde_json::json!("not a block"),
            serde_json::json!({"type": "context"}),
            serde_json::json!({"type": "header", "text": {"type": "plain_text", "text": "Filed"}}),
        ];
        assert_eq!(blocks_to_fallback_text(&blocks), "Filed");
    }
}
