//! Durable internal Slack notices for one Project.
//!
//! The store, Slack, and validation helpers below are shared with the DBOS
//! adapter ([`crate::dbos_project_slack`]): one [`LaneError`] classification
//! feeds both engines, so a failure means the same thing wherever the lane
//! runs.

use std::{fmt::Write, sync::Arc};

use serde::{Deserialize, Serialize};

use workflows::{project_channel_name, SlackBot, SlackBotError, SlackChannel};

/// Why a lane step failed, shared by the workflow's lanes.
///
/// The variant is the classification: [`LaneError::terminal`] answers whether
/// retrying the same work can ever succeed, and the DBOS
/// step renders the outcome from that answer and declines its remaining
/// attempts. The classification follows the rules this module uses: a database that is merely unavailable is
/// retriable; every refusal (`CodeTaken`, an invalid update, a vanished
/// Project) is terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum LaneError {
    /// The Project row is gone; the notice has nowhere to go.
    #[error("{0}")]
    ProjectGone(String),
    /// The store refused in a way no retry can fix (the code is taken, the
    /// update was invalid). Carries the typed store error's own message.
    #[error("{0}")]
    Refused(String),
    /// The expected channel name is held by a channel this bot cannot see.
    #[error(
        "Slack channel name is taken by a channel this bot cannot see; \
         invite the bot to that private channel or archive it"
    )]
    ChannelNameInvisible,
    /// The lane's workflow identity is not a valid lane key.
    #[error("the Project Slack lane identity is not valid: {0}")]
    InvalidIdentity(String),
    /// The main-push event failed validation.
    #[error("{0}")]
    InvalidEvent(String),
    /// The store could not complete this attempt (database unavailable).
    #[error("{0}")]
    Store(String),
    /// The Project update could not complete this attempt (database
    /// unavailable).
    #[error("{0}")]
    Command(String),
    /// Slack did not complete the call this attempt.
    #[error("{0}")]
    Slack(String),
}

impl LaneError {
    /// Whether retrying the same work can ever succeed.
    #[must_use]
    pub const fn terminal(&self) -> bool {
        match self {
            Self::Store(_) | Self::Command(_) | Self::Slack(_) => false,
            Self::ProjectGone(_)
            | Self::Refused(_)
            | Self::ChannelNameInvisible
            | Self::InvalidIdentity(_)
            | Self::InvalidEvent(_) => true,
        }
    }
}

impl LaneError {}

/// The outcome of one half of a Project repository's CD run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CiOutcome {
    Pass,
    Fail,
    Skipped,
}

impl CiOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Skipped => "skipped",
        }
    }
}

/// One push to a Project repository's `main`, as `POST
/// /app/api/projects/{id}/events/main-push` relays it from the shared
/// `project-gate.yml` or `navigator project notify-main-push`. The
/// mechanism fields — a short SHA, the run, the pusher's login, and the two
/// outcomes — plus the commit's subject line (ENG-1285), the one free-text
/// field, which [`render_main_push`] shows as escaped plain text. `publish`
/// is absent when the gate reports before the publish half has run;
/// `subject` is absent from callers on an older release.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MainPushRequest {
    pub short_sha: String,
    pub run_url: String,
    pub author_login: String,
    pub gate: CiOutcome,
    #[serde(default)]
    pub publish: Option<CiOutcome>,
    pub run_attempt: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request_number: Option<u64>,
}

/// The longest subject the portal door accepts; the lane refuses the same.
const MAIN_PUSH_SUBJECT_LIMIT: usize = 512;
/// How much of the subject the notice shows.
const MAIN_PUSH_SUBJECT_SHOWN: usize = 120;

impl MainPushRequest {
    /// The idempotency key: one notice per `(sha, run attempt)`.
    #[must_use]
    pub fn event_key(&self) -> String {
        format!("{}:{}", self.short_sha, self.run_attempt)
    }

    /// The worker's own refusal of an event the portal door would have
    /// refused. The portal relay validates first (`MainPushEvent::validate`);
    /// these are the same rules, so a caller that skips the door cannot
    /// smuggle a malformed event into the lane.
    pub fn validate(&self) -> Result<(), LaneError> {
        let sha_wellformed = (7..=40).contains(&self.short_sha.len())
            && self
                .short_sha
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
        if !sha_wellformed {
            return Err(LaneError::InvalidEvent(
                "short_sha must be 7 to 40 lowercase hex characters".to_string(),
            ));
        }
        if !self.run_url.starts_with("https://") || self.run_url.len() > 2048 {
            return Err(LaneError::InvalidEvent(
                "run_url must be an https URL of at most 2048 characters".to_string(),
            ));
        }
        let login_wellformed = (1..=40).contains(&self.author_login.len())
            && self
                .author_login
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'));
        if !login_wellformed {
            return Err(LaneError::InvalidEvent(
                "author_login must be a GitHub or Forgejo login".to_string(),
            ));
        }
        if self.run_attempt == 0 {
            return Err(LaneError::InvalidEvent(
                "run_attempt must be at least 1".to_string(),
            ));
        }
        if self.pull_request_number == Some(0) {
            return Err(LaneError::InvalidEvent(
                "pull_request_number must be positive".into(),
            ));
        }
        if let Some(subject) = &self.subject {
            if subject.chars().count() > MAIN_PUSH_SUBJECT_LIMIT
                || subject.chars().any(char::is_control)
            {
                return Err(LaneError::InvalidEvent(
                    "subject must be one line of at most 512 characters".to_string(),
                ));
            }
        }
        Ok(())
    }
}

/// What `main_push` did with one event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MainPushOutcome {
    Posted,
    /// The same `(sha, run attempt)` was already posted; nothing new.
    Duplicate,
}

/// How many posted keys one Project remembers. A rerun of a run attempt
/// arrives within hours; a thousand pushes later the key is new again.
const MAIN_PUSH_SEEN_LIMIT: usize = 200;

/// Empty request for the client-view event. The server derives the event from
/// its authenticated session and authorization result; callers cannot choose
/// an arbitrary Slack message or recipient.
#[derive(Debug, Default, Clone, Deserialize, Serialize)]
pub struct ClientProjectViewRequest {}

/// The only message currently emitted by this service. It deliberately carries
/// no client name, email, matter name, or portal content; the private channel
/// itself is the Project-specific destination.
pub const CLIENT_PROJECT_VIEW_MESSAGE: &str = "A client viewed this Project in the portal.";

#[cfg(test)]
fn project_id(key: &str) -> Result<uuid::Uuid, LaneError> {
    key.parse::<uuid::Uuid>().map_err(|error| {
        LaneError::InvalidIdentity(format!(
            "Project Slack object key `{key}` is not a valid project id: {error}"
        ))
    })
}

#[cfg(test)]
fn project_store_error(error: &store::projects::ProjectStoreError) -> LaneError {
    use store::projects::ProjectStoreError as Error;
    if matches!(error, Error::Postgres(_) | Error::Tenancy(_)) {
        LaneError::Store(error.to_string())
    } else {
        LaneError::Refused(error.to_string())
    }
}

fn project_command_error(error: &store::projects::ProjectCommandError) -> LaneError {
    if matches!(error, store::projects::ProjectCommandError::Db(_)) {
        LaneError::Command(error.to_string())
    } else {
        LaneError::Refused(error.to_string())
    }
}

/// How [`ensure_channel`] resolved a Project's channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelOutcome {
    /// The channel recorded on the Project row was kept.
    Existing(String),
    /// A private channel of the expected name already existed and was recorded.
    Adopted(String),
    /// A new private channel was created and recorded.
    Created(String),
}

impl ChannelOutcome {
    #[must_use]
    pub fn channel_id(&self) -> &str {
        match self {
            Self::Existing(id) | Self::Adopted(id) | Self::Created(id) => id,
        }
    }
}

/// Find or create the Project's private Slack channel. Extracted from the
/// workflow so the store/Slack work is unit-testable without an engine.
#[cfg(test)]
pub(crate) async fn ensure_internal_channel(
    application_store: &store::application_store::ApplicationStore,
    slack: &Arc<dyn SlackBot>,
    project_id: uuid::Uuid,
    simulated: bool,
) -> Result<String, LaneError> {
    let project = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| project_store_error(&error))?
        .ok_or_else(|| {
            LaneError::ProjectGone("Project no longer exists for Slack notice".to_string())
        })?;
    ensure_channel(application_store, slack, &project, simulated)
        .await
        .map(|outcome| outcome.channel_id().to_string())
}

/// Resolve the Project's channel: keep the recorded one, else adopt the
/// private channel already carrying the expected name, else create it. A
/// `name_taken` race is resolved by adopting the winner.
///
/// The channel id and its canonical URL are recorded together (LAW-282): the
/// URL is what `navigator.yaml`'s `private_slack_channel` and the gate read,
/// so a row carrying only the id reads `not provisioned` until it is filled.
/// A recorded id with no URL is backfilled; a URL already recorded is kept.
pub(crate) async fn ensure_channel(
    application_store: &store::application_store::ApplicationStore,
    slack: &Arc<dyn SlackBot>,
    project: &store::projects::Project,
    simulated: bool,
) -> Result<ChannelOutcome, LaneError> {
    ensure_channel_using(
        ChannelStore::Facade(application_store),
        slack,
        project,
        simulated,
    )
    .await
}

#[derive(Clone, Copy)]
enum ChannelStore<'a> {
    Facade(&'a store::application_store::ApplicationStore),
    Postgres(&'a store::postgres::PostgresDb),
}

async fn ensure_channel_using(
    storage: ChannelStore<'_>,
    slack: &Arc<dyn SlackBot>,
    project: &store::projects::Project,
    simulated: bool,
) -> Result<ChannelOutcome, LaneError> {
    if let Some(channel_id) = &project.internal_slack_channel_id {
        if project.internal_slack_channel_url.is_none() {
            record_channel(storage, project.id, channel_id).await?;
        }
        return Ok(ChannelOutcome::Existing(channel_id.clone()));
    }
    let name = project_channel_name(simulated, &project.code);
    let (channel, adopted): (SlackChannel, bool) = if let Some(found) = slack
        .find_private_channel_by_name(&name)
        .await
        .map_err(|error| LaneError::Slack(error.to_string()))?
    {
        (found, true)
    } else {
        match slack.create_private_channel(&name).await {
            Ok(created) => (created, false),
            Err(SlackBotError::Api(code)) if code == "name_taken" => {
                let found = slack
                    .find_private_channel_by_name(&name)
                    .await
                    .map_err(|error| LaneError::Slack(error.to_string()))?
                    .ok_or(LaneError::ChannelNameInvisible)?;
                (found, true)
            }
            Err(error) => return Err(LaneError::Slack(error.to_string())),
        }
    };
    record_channel(storage, project.id, &channel.id).await?;
    Ok(if adopted {
        ChannelOutcome::Adopted(channel.id)
    } else {
        ChannelOutcome::Created(channel.id)
    })
}

/// Write the channel id and its canonical `https://slack.com/archives/{id}`
/// URL as one Project-row update.
async fn record_channel(
    storage: ChannelStore<'_>,
    project_id: uuid::Uuid,
    channel_id: &str,
) -> Result<(), LaneError> {
    let url = cloud::slack_channel_url(channel_id);
    match storage {
        ChannelStore::Facade(application_store) => {
            store::projects::set_internal_slack_channel(
                application_store,
                project_id,
                channel_id,
                &url,
            )
            .await
        }
        ChannelStore::Postgres(pg) => {
            store::projects::set_internal_slack_channel_on(pg, project_id, channel_id, &url).await
        }
    }
    .map_err(|error| project_command_error(&error))?
    .ok_or_else(|| {
        LaneError::ProjectGone("Project disappeared while saving Slack channel".to_string())
    })?;
    Ok(())
}

#[cfg(test)]
async fn post_client_view_notice(
    slack: &Arc<dyn SlackBot>,
    channel_id: &str,
) -> Result<(), LaneError> {
    slack
        .post_message(channel_id, CLIENT_PROJECT_VIEW_MESSAGE)
        .await
        .map_err(|error| LaneError::Slack(error.to_string()))
}

/// The root span of a `client_project_view` invocation. Identifiers only.
#[cfg(test)]
fn client_project_view_span(project_id: &str) -> tracing::Span {
    tracing::info_span!(
        "project_slack.client_project_view",
        project_id = %project_id,
        navigator.keep = true,
    )
}

/// The root span of a `main_push` invocation. Identifiers only.
#[cfg(test)]
fn main_push_span(project_id: &str, event_key: &str) -> tracing::Span {
    tracing::info_span!(
        "project_slack.main_push",
        project_id = %project_id,
        event_key = %event_key,
        navigator.keep = true,
    )
}

/// Where a main-push notice goes: the Project's private channel (created or
/// adopted if missing) and the recorded repository URL the commit link is
/// built from. Resolved from the Project row only, never from the request.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct MainPushDestination {
    pub channel_id: String,
    pub repository_url: Option<String>,
}

#[cfg(test)]
pub(crate) async fn main_push_destination(
    application_store: &store::application_store::ApplicationStore,
    slack: &Arc<dyn SlackBot>,
    project_id: uuid::Uuid,
    simulated: bool,
) -> Result<MainPushDestination, LaneError> {
    let project = store::projects::find_by_id(application_store, project_id)
        .await
        .map_err(|error| project_store_error(&error))?
        .ok_or_else(|| {
            LaneError::ProjectGone("Project no longer exists for Slack notice".to_string())
        })?;
    let channel = ensure_channel(application_store, slack, &project, simulated).await?;
    Ok(MainPushDestination {
        channel_id: channel.channel_id().to_string(),
        repository_url: project.repository_url,
    })
}

/// Native execution uses its explicit pool for both lookup and channel persistence.
pub(crate) async fn main_push_destination_on(
    pg: &store::postgres::PostgresDb,
    slack: &Arc<dyn SlackBot>,
    project_id: uuid::Uuid,
    simulated: bool,
) -> Result<MainPushDestination, LaneError> {
    let project = store::postgres::projects::find_by_id_on(pg, project_id)
        .await
        .map_err(|_| LaneError::Store("Project Slack lookup unavailable".to_owned()))?
        .ok_or_else(|| {
            LaneError::ProjectGone("Project no longer exists for Slack notice".to_owned())
        })?;
    let channel =
        ensure_channel_using(ChannelStore::Postgres(pg), slack, &project, simulated).await?;
    Ok(MainPushDestination {
        channel_id: channel.channel_id().to_owned(),
        repository_url: project.repository_url,
    })
}

/// The commit subject as the notice shows it: one line of plain text that
/// cannot ping or link anyone. Slack's control characters (`<`, `>`, `&`)
/// are escaped, so `<!channel>`, `<@U…>` and `<url|text>` render literally;
/// mrkdwn markers are dropped; the line is cut to about 120 characters.
fn subject_line(subject: &str) -> Option<String> {
    let plain: String = subject
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '*' | '_' | '~' | '`'))
        .collect();
    let plain = plain.trim();
    if plain.is_empty() {
        return None;
    }
    let mut shown: String = plain.chars().take(MAIN_PUSH_SUBJECT_SHOWN).collect();
    if shown.chars().count() < plain.chars().count() {
        shown.push('…');
    }
    Some(
        shown
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;"),
    )
}

/// Extract the repository and pull-request path for a GitHub or Forgejo run.
fn run_repository(run_url: &str) -> Option<(&str, &'static str)> {
    let (repository, run_id) = run_url.rsplit_once("/actions/runs/")?;
    let run_id = if let Some((run_id, attempt)) = run_id.split_once("/attempts/") {
        if attempt.parse::<u32>().ok()? == 0 {
            return None;
        }
        run_id
    } else {
        run_id
    };
    let url = url::Url::parse(repository).ok()?;
    if url.scheme() != "https"
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url
            .path()
            .split('/')
            .filter(|part| !part.is_empty())
            .count()
            < 2
        || repository.contains(['<', '>', '|', '\\'])
        || run_id.parse::<u64>().ok()? == 0
    {
        return None;
    }
    let pulls = if url.host_str() == Some("github.com") {
        "pull"
    } else {
        "pulls"
    };
    Some((repository, pulls))
}

fn squash_review_number(subject: &str) -> Option<u64> {
    let (_, number) = subject.trim().strip_suffix(')')?.rsplit_once(" (#")?;
    let number = number.parse::<u64>().ok()?;
    (number > 0).then_some(number)
}

/// Link to the commit and known review on the forge where CI ran. The subject
/// remains escaped plain text. A numbered squash subject and the recorded
/// repository support callers with the earlier event format.
#[must_use]
pub fn render_main_push(event: &MainPushRequest, repository_url: Option<&str>) -> String {
    let run_repo = run_repository(&event.run_url);
    let repository = run_repo
        .map(|(repository, _)| repository)
        .or(repository_url);
    let sha = repository.map_or_else(
        || format!("`{}`", event.short_sha),
        |url| {
            format!(
                "<{}/commit/{}|`{}`>",
                url.trim_end_matches('/'),
                event.short_sha,
                event.short_sha
            )
        },
    );
    let publish = event.publish.map_or_else(String::new, |publish| {
        format!(", publish {}", publish.as_str())
    });
    let mut notice = format!(
        "Push to main: {sha} by {} — gate {}{publish}. <{}|CI run #{}>",
        event.author_login,
        event.gate.as_str(),
        event.run_url,
        event.run_attempt
    );
    let review = event
        .pull_request_number
        .or_else(|| event.subject.as_deref().and_then(squash_review_number));
    if let Some(((repository, pulls), number)) = run_repo.zip(review) {
        let _ = write!(notice, " · <{repository}/{pulls}/{number}|PR #{number}>");
    }
    if let Some(subject) = event.subject.as_deref().and_then(subject_line) {
        notice.push('\n');
        notice.push_str(&subject);
    }
    notice
}

/// Decide whether `event` is new for a Project that has already posted
/// `seen`, recording it when so. Pure, so the once-per-`(sha, attempt)`
/// rule is testable without a broker.
#[must_use]
pub fn admit_main_push(seen: &mut Vec<String>, event: &MainPushRequest) -> MainPushOutcome {
    let key = event.event_key();
    if seen.contains(&key) {
        return MainPushOutcome::Duplicate;
    }
    seen.push(key);
    if seen.len() > MAIN_PUSH_SEEN_LIMIT {
        let excess = seen.len() - MAIN_PUSH_SEEN_LIMIT;
        seen.drain(..excess);
    }
    MainPushOutcome::Posted
}

#[cfg(test)]
mod tests {
    use super::{
        admit_main_push, client_project_view_span, ensure_internal_channel, main_push_span,
        post_client_view_notice, project_command_error, project_id, project_store_error,
        render_main_push, CiOutcome, LaneError, MainPushOutcome, MainPushRequest,
        CLIENT_PROJECT_VIEW_MESSAGE,
    };
    use std::sync::Arc;
    use store::projects::{create, set_internal_slack_channel_id, NewProject, ProjectCommandError};
    use uuid::Uuid;
    use workflows::CapturingSlackBot;

    async fn seed_entity(db: &store::application_store::ApplicationStore) -> Uuid {
        store::test_support::seed_firm_with_new_brand(db, "neon").await;
        store::test_support::seed_entity_with_parents(db).await
    }

    #[test]
    fn a_run_url_names_its_repository_only_when_it_is_a_plain_https_forge_run() {
        use super::run_repository;
        assert_eq!(
            run_repository("https://github.com/example-org/sample/actions/runs/42"),
            Some(("https://github.com/example-org/sample", "pull"))
        );
        assert_eq!(
            run_repository(
                "https://forge.example.com/example-org/sample/actions/runs/7/attempts/2"
            ),
            Some(("https://forge.example.com/example-org/sample", "pulls"))
        );
        for refused in [
            "https://github.com/example-org/sample/pulls/42",
            "https://github.com/example-org/sample/actions/runs/7/attempts/0",
            "https://github.com/example-org/sample/actions/runs/7/attempts/latest",
            "http://github.com/example-org/sample/actions/runs/42",
            "https://user:secret@github.com/example-org/sample/actions/runs/42",
            "https://github.com/example-org/sample?tab=1/actions/runs/42",
            "https://github.com/example-org/sample#top/actions/runs/42",
            "https://github.com/sample/actions/runs/42",
            "https://github.com/example-org/sam|ple/actions/runs/42",
            "https://github.com/example-org/sample/actions/runs/0",
            "https://github.com/example-org/sample/actions/runs/next",
            "not a url/actions/runs/42",
        ] {
            assert_eq!(run_repository(refused), None, "{refused}");
        }
    }

    #[test]
    fn a_squash_subject_names_its_review_and_a_subject_line_is_escaped_plain_text() {
        use super::{squash_review_number, subject_line, MAIN_PUSH_SUBJECT_SHOWN};
        assert_eq!(squash_review_number("Fix the footer (#123)"), Some(123));
        assert_eq!(squash_review_number("  Fix the footer (#9)  "), Some(9));
        for subject in [
            "Fix the footer",
            "Fix the footer (#0)",
            "Fix the footer (#abc)",
            "Fix the footer #12",
        ] {
            assert_eq!(squash_review_number(subject), None, "{subject}");
        }
        assert_eq!(
            subject_line("*Bold* <!channel> & `code`").as_deref(),
            Some("Bold &lt;!channel&gt; &amp; code")
        );
        assert_eq!(subject_line(" \u{7} ** "), None);
        let long = "x".repeat(MAIN_PUSH_SUBJECT_SHOWN + 5);
        let shown = subject_line(&long).unwrap();
        assert_eq!(shown.chars().count(), MAIN_PUSH_SUBJECT_SHOWN + 1);
        assert!(shown.ends_with('…'));
        let exact = "y".repeat(MAIN_PUSH_SUBJECT_SHOWN);
        assert_eq!(subject_line(&exact), Some(exact));
    }

    #[test]
    fn the_client_project_view_root_span_is_kept_by_the_collector() {
        let fields = crate::span_capture::fields_of(|| client_project_view_span("p-1"));
        assert_eq!(
            fields.get("navigator.keep").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn object_key_must_be_a_project_uuid() {
        let id = Uuid::now_v7();
        assert_eq!(project_id(&id.to_string()).expect("uuid"), id);
        assert!(project_id("not-a-uuid").is_err());
    }

    #[test]
    fn store_and_command_errors_other_than_db_are_terminal() {
        let store_err = project_store_error(&store::projects::ProjectStoreError::CodeTaken);
        assert!(store_err.terminal(), "{store_err:?}");
        assert!(
            store_err.to_string().contains("already in use"),
            "{store_err:?}"
        );
        let command_err = project_command_error(&ProjectCommandError::NotFound);
        assert!(command_err.terminal(), "{command_err:?}");
        assert!(
            command_err.to_string().contains("no matter"),
            "{command_err:?}"
        );
        let invalid = project_command_error(&ProjectCommandError::Invalid("bad channel"));
        assert!(invalid.terminal(), "{invalid:?}");
        assert!(invalid.to_string().contains("bad channel"), "{invalid:?}");
    }

    #[test]
    fn database_unavailability_stays_retryable() {
        let store_err = project_store_error(&store::projects::ProjectStoreError::Postgres(
            "the store is down".to_string(),
        ));
        assert!(!store_err.terminal(), "{store_err:?}");
        let command_err = project_command_error(&store::projects::ProjectCommandError::Db(
            "the store is down".to_string(),
        ));
        assert!(!command_err.terminal(), "{command_err:?}");
        // A retriable failure surfaces as an ordinary error the engine may
        // retry; a terminal one renders its verdict as text.
    }

    #[test]
    fn lane_errors_classify_their_retry_fate() {
        for terminal in [
            LaneError::ProjectGone("gone".to_string()),
            LaneError::Refused("refused".to_string()),
            LaneError::ChannelNameInvisible,
            LaneError::InvalidIdentity("identity".to_string()),
            LaneError::InvalidEvent("event".to_string()),
        ] {
            assert!(terminal.terminal(), "{terminal:?}");
        }
        for retriable in [
            LaneError::Store("database down".to_string()),
            LaneError::Command("database down".to_string()),
            LaneError::Slack("Slack is down".to_string()),
        ] {
            assert!(!retriable.terminal(), "{retriable:?}");
        }
    }

    fn push(short_sha: &str, run_attempt: u32) -> MainPushRequest {
        MainPushRequest {
            short_sha: short_sha.to_string(),
            run_url: "https://github.com/an-organization/sample-push/actions/runs/1".to_string(),
            author_login: "octocat".to_string(),
            gate: CiOutcome::Pass,
            publish: Some(CiOutcome::Skipped),
            run_attempt,
            subject: None,
            pull_request_number: None,
        }
    }

    #[test]
    fn the_main_push_root_span_is_kept_by_the_collector() {
        let fields = crate::span_capture::fields_of(|| main_push_span("p-1", "abc1234:1"));
        assert_eq!(
            fields.get("navigator.keep").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn a_main_push_is_admitted_once_per_sha_and_run_attempt() {
        let mut seen = Vec::new();
        assert_eq!(
            admit_main_push(&mut seen, &push("abc1234", 1)),
            MainPushOutcome::Posted
        );
        assert_eq!(
            admit_main_push(&mut seen, &push("abc1234", 1)),
            MainPushOutcome::Duplicate,
            "a rerun of the same attempt posts nothing new"
        );
        assert_eq!(
            admit_main_push(&mut seen, &push("abc1234", 2)),
            MainPushOutcome::Posted,
            "a re-run attempt is a new event"
        );
        assert_eq!(
            admit_main_push(&mut seen, &push("def5678", 1)),
            MainPushOutcome::Posted
        );
        for index in 0..super::MAIN_PUSH_SEEN_LIMIT {
            let _ = admit_main_push(&mut seen, &push(&format!("{index:07x}"), 1));
        }
        assert_eq!(
            seen.len(),
            super::MAIN_PUSH_SEEN_LIMIT,
            "the memory is bounded"
        );
        assert!(
            !seen.contains(&"abc1234:1".to_string()),
            "the oldest keys age out"
        );
    }

    #[test]
    fn the_request_is_the_shape_the_portal_door_sends() {
        let event: MainPushRequest = serde_json::from_value(serde_json::json!({
            "short_sha": "abc1234",
            "run_url": "https://github.com/an-organization/sample-push/actions/runs/1",
            "author_login": "octocat",
            "gate": "pass",
            "run_attempt": 1
        }))
        .unwrap();
        assert_eq!(event.publish, None);
        assert_eq!(event.event_key(), "abc1234:1");
        let full: MainPushRequest = serde_json::from_value(serde_json::json!({
            "short_sha": "abc1234",
            "run_url": "https://github.com/an-organization/sample-push/actions/runs/1",
            "author_login": "octocat",
            "gate": "fail",
            "publish": "skipped",
            "run_attempt": 3
        }))
        .unwrap();
        assert_eq!(
            (full.gate, full.publish),
            (CiOutcome::Fail, Some(CiOutcome::Skipped))
        );
    }

    /// The content guard, mirroring `client_view_copy_names_no_client_or_matter`:
    /// the notice is built from the mechanism fields, so a client name, matter
    /// name, or Project code never reaches the channel unless the commit
    /// subject itself says it — and an event without a subject renders as it
    /// did before ENG-1285.
    #[test]
    fn the_main_push_notice_names_no_client_matter_or_project() {
        let event = push("abc1234", 2);
        let message = render_main_push(
            &event,
            Some("https://github.com/an-organization/sample-push"),
        );
        assert_eq!(
            message,
            "Push to main: <https://github.com/an-organization/sample-push/commit/abc1234|`abc1234`> by octocat — gate pass, publish skipped. <https://github.com/an-organization/sample-push/actions/runs/1|CI run #2>"
        );
        let lower = message.to_ascii_lowercase();
        assert!(!lower.contains('@'));
        assert!(!lower.contains("client"));
        assert!(!lower.contains("matter"));
        let fields: serde_json::Value = serde_json::to_value(&event).unwrap();
        let names: Vec<&str> = fields
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            names,
            [
                "author_login",
                "gate",
                "publish",
                "run_attempt",
                "run_url",
                "short_sha"
            ],
            "the subject is the only free-text field, and it is omitted when absent"
        );
        let bare = render_main_push(&push("abc1234", 1), None);
        assert_eq!(bare, message.replace("CI run #2", "CI run #1"));
    }

    #[test]
    fn main_push_links_the_reporting_forge_and_replay_adds_no_notice() {
        for (repository, pulls) in [
            ("https://github.com/acme/repo", "pull"),
            ("https://forge.example.test/forge/firm/repo", "pulls"),
        ] {
            let mut event = push("abc1234", 1);
            event.run_url = if pulls == "pull" {
                format!("{repository}/actions/runs/1/attempts/2")
            } else {
                format!("{repository}/actions/runs/1")
            };
            event.subject = Some("Use current workflow".into());
            event.pull_request_number = Some(123);
            let mut seen = Vec::new();
            let notices = (0..2)
                .filter(|_| admit_main_push(&mut seen, &event) == MainPushOutcome::Posted)
                .map(|_| render_main_push(&event, Some("https://forge.example.test/firm/mirror")))
                .collect::<Vec<_>>();
            assert_eq!(notices.len(), 1);
            assert!(notices[0].contains(&format!("<{repository}/commit/abc1234|")));
            assert!(notices[0].contains(&format!("<{repository}/{pulls}/123|PR #123>")));
            assert!(notices[0].ends_with("Use current workflow"));
            event.pull_request_number = None;
            event.subject = Some("Earlier caller (#123)".into());
            assert!(render_main_push(&event, None).contains("|PR #123>"));
            event.subject = Some("Direct commit (no review)".into());
            assert!(!render_main_push(&event, None).contains("|PR #"));
        }
    }

    /// ENG-1285: the subject renders under the SHA line, cannot ping or link
    /// anyone, drops mrkdwn, and is cut to about 120 characters.
    #[test]
    fn the_main_push_notice_shows_the_subject_as_plain_text() {
        let mut event = push("abc1234", 1);
        event.subject = Some("feat(will): add the *residuary* clause".to_string());
        let message = render_main_push(&event, None);
        assert_eq!(
            message,
            "Push to main: <https://github.com/an-organization/sample-push/commit/abc1234|`abc1234`> by octocat — gate pass, publish skipped. <https://github.com/an-organization/sample-push/actions/runs/1|CI run #1>\nfeat(will): add the residuary clause"
        );

        event.subject =
            Some("<!channel> <@U123> see <https://evil.example|this> & that".to_string());
        let message = render_main_push(&event, None);
        let subject = message.rsplit('\n').next().unwrap();
        assert_eq!(
            subject,
            "&lt;!channel&gt; &lt;@U123&gt; see &lt;https://evil.example|this&gt; &amp; that"
        );
        assert!(!subject.contains("<!"), "no mention can survive escaping");

        event.subject = Some("x".repeat(300));
        let message = render_main_push(&event, None);
        let subject = message.rsplit('\n').next().unwrap();
        assert_eq!(
            subject.chars().count(),
            121,
            "120 characters plus the ellipsis"
        );
        assert!(subject.ends_with('…'));

        event.subject = Some("  \t ".to_string());
        assert!(
            !render_main_push(&event, None).contains('\n'),
            "a blank subject adds no line"
        );

        let mut two_lines = push("abc1234", 1);
        two_lines.subject = Some("a subject\nand a body".to_string());
        assert!(two_lines.validate().is_err(), "a subject is one line");
        two_lines.subject = Some("s".repeat(513));
        assert!(two_lines.validate().is_err(), "over the door's limit");
    }

    #[tokio::test]
    async fn the_destination_is_the_project_row_channel_and_repository() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let project = create(
                &application_store,
                &NewProject {
                    code: "sample-push".to_string(),
                    name: "Sample Push".to_string(),
                    status: "open".to_string(),
                    entity_id: seed_entity(&application_store).await,
                    ..Default::default()
                },
            )
            .await
            .expect("create Project");
            store::projects::set_repository_url(
                &application_store,
                project.id,
                Some("https://github.com/an-organization/sample-push"),
            )
            .await
            .unwrap();
            set_internal_slack_channel_id(&application_store, project.id, "CPUSH")
                .await
                .unwrap()
                .unwrap();
            let slack = Arc::new(CapturingSlackBot::new());
            let bot: Arc<dyn workflows::SlackBot> = slack.clone();
            let destination =
                super::main_push_destination(&application_store, &bot, project.id, false)
                    .await
                    .expect("destination");
            assert_eq!(destination.channel_id, "CPUSH");
            assert_eq!(
                destination.repository_url.as_deref(),
                Some("https://github.com/an-organization/sample-push")
            );
            assert!(slack.created_channels().is_empty());

            let gone = Uuid::now_v7();
            let unknown = super::main_push_destination(&application_store, &bot, gone, false).await;
            assert!(
                matches!(unknown, Err(LaneError::ProjectGone(_))),
                "{unknown:?}"
            );
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let unknown = super::main_push_destination_on(&pg, &bot, gone, false).await;
            assert!(
                matches!(unknown, Err(LaneError::ProjectGone(_))),
                "{unknown:?}"
            );
        })
        .await;
    }

    #[test]
    fn client_view_copy_names_no_client_or_matter() {
        assert_eq!(
            CLIENT_PROJECT_VIEW_MESSAGE,
            "A client viewed this Project in the portal."
        );
        let lower = CLIENT_PROJECT_VIEW_MESSAGE.to_ascii_lowercase();
        assert!(!lower.contains("email"));
        assert!(!lower.contains('@'));
    }

    #[tokio::test]
    async fn ensure_creates_a_channel_once_then_reuses_it() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let project = create(
                &application_store,
                &NewProject {
                    code: "sample-slack".to_string(),
                    name: "Sample Slack".to_string(),
                    status: "open".to_string(),
                    entity_id: seed_entity(&application_store).await,
                    ..Default::default()
                },
            )
            .await
            .expect("create Project");
            let slack = Arc::new(CapturingSlackBot::new());
            let bot: Arc<dyn workflows::SlackBot> = slack.clone();

            let first = ensure_internal_channel(&application_store, &bot, project.id, false)
                .await
                .expect("create channel");
            let second = ensure_internal_channel(&application_store, &bot, project.id, false)
                .await
                .expect("reuse channel");
            assert_eq!(first, second);
            assert_eq!(slack.created_channels(), vec!["navigator-sample-slack"]);
            let stored = store::projects::find_by_id(&application_store, project.id)
                .await
                .expect("read")
                .expect("exists");
            assert_eq!(
                stored.internal_slack_channel_url.as_deref(),
                Some(cloud::slack_channel_url(&first).as_str()),
                "LAW-282: the URL the gate reads is recorded with the id"
            );

            post_client_view_notice(&bot, &first)
                .await
                .expect("post notice");
            assert_eq!(
                slack.posted_messages(),
                vec![(first, CLIENT_PROJECT_VIEW_MESSAGE.to_string())]
            );
        })
        .await;
    }

    #[tokio::test]
    async fn ensure_reuses_a_channel_id_already_on_the_project() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let project = create(
                &application_store,
                &NewProject {
                    code: "sample-existing".to_string(),
                    name: "Sample Existing".to_string(),
                    status: "open".to_string(),
                    entity_id: seed_entity(&application_store).await,
                    ..Default::default()
                },
            )
            .await
            .expect("create Project");
            set_internal_slack_channel_id(&application_store, project.id, "CEXISTING")
                .await
                .expect("persist channel")
                .expect("project exists");
            let slack = Arc::new(CapturingSlackBot::new());
            let bot: Arc<dyn workflows::SlackBot> = slack.clone();
            let channel = ensure_internal_channel(&application_store, &bot, project.id, false)
                .await
                .expect("reuse stored channel");
            assert_eq!(channel, "CEXISTING");
            assert!(slack.created_channels().is_empty());
            let stored = store::projects::find_by_id(&application_store, project.id)
                .await
                .expect("read")
                .expect("exists");
            assert_eq!(
                stored.internal_slack_channel_url.as_deref(),
                Some("https://slack.com/archives/CEXISTING"),
                "LAW-282: a row with an id and no URL is backfilled"
            );
        })
        .await;
    }

    /// A URL a lawyer recorded by hand is kept: only a null URL is filled.
    #[tokio::test]
    async fn ensure_keeps_a_url_already_recorded() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let project = create(
                &application_store,
                &NewProject {
                    code: "sample-kept".to_string(),
                    name: "Sample Kept".to_string(),
                    status: "open".to_string(),
                    entity_id: seed_entity(&application_store).await,
                    ..Default::default()
                },
            )
            .await
            .expect("create Project");
            store::projects::set_internal_slack_channel(
                &application_store,
                project.id,
                "CKEPT",
                "https://acme.slack.com/archives/CKEPT",
            )
            .await
            .expect("persist")
            .expect("project exists");
            let bot: Arc<dyn workflows::SlackBot> = Arc::new(CapturingSlackBot::new());
            ensure_internal_channel(&application_store, &bot, project.id, false)
                .await
                .expect("reuse");
            let stored = store::projects::find_by_id(&application_store, project.id)
                .await
                .expect("read")
                .expect("exists");
            assert_eq!(
                stored.internal_slack_channel_url.as_deref(),
                Some("https://acme.slack.com/archives/CKEPT")
            );
        })
        .await;
    }

    #[tokio::test]
    async fn ensure_fails_closed_when_the_project_is_gone() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let slack: Arc<dyn workflows::SlackBot> = Arc::new(CapturingSlackBot::new());
            let err = ensure_internal_channel(&application_store, &slack, Uuid::now_v7(), false)
                .await
                .expect_err("missing project");
            assert!(err.to_string().contains("no longer exists"), "{err:?}");
        })
        .await;
    }

    #[tokio::test]
    async fn simulated_deployments_create_staging_prefixed_channels() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let project = create(
                &application_store,
                &NewProject {
                    code: "sample-staging".to_string(),
                    name: "Sample Staging".to_string(),
                    status: "open".to_string(),
                    entity_id: seed_entity(&application_store).await,
                    ..Default::default()
                },
            )
            .await
            .expect("create Project");
            let slack = Arc::new(CapturingSlackBot::new());
            let bot: Arc<dyn workflows::SlackBot> = slack.clone();
            ensure_internal_channel(&application_store, &bot, project.id, true)
                .await
                .expect("create channel");
            assert_eq!(slack.created_channels(), vec!["staging-sample-staging"]);
        })
        .await;
    }

    struct ExistingChannelSlack {
        found: Option<workflows::SlackChannel>,
        create_error: Option<&'static str>,
        created: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait::async_trait]
    impl workflows::SlackBot for ExistingChannelSlack {
        async fn find_private_channel_by_name(
            &self,
            _name: &str,
        ) -> Result<Option<workflows::SlackChannel>, workflows::SlackBotError> {
            Ok(self.found.clone())
        }
        async fn create_private_channel(
            &self,
            name: &str,
        ) -> Result<workflows::SlackChannel, workflows::SlackBotError> {
            self.created.lock().expect("lock").push(name.to_string());
            match self.create_error {
                Some(code) => Err(workflows::SlackBotError::Api(code.to_string())),
                None => Err(workflows::SlackBotError::IncompleteResponse),
            }
        }
        async fn post_message(&self, _: &str, _: &str) -> Result<(), workflows::SlackBotError> {
            Ok(())
        }
        async fn user_id_by_email(
            &self,
            _: &str,
        ) -> Result<Option<String>, workflows::SlackBotError> {
            Ok(None)
        }
        async fn channel_member_ids(
            &self,
            _: &str,
        ) -> Result<Vec<String>, workflows::SlackBotError> {
            Ok(Vec::new())
        }
        async fn invite_to_channel(
            &self,
            _: &str,
            _: &[String],
        ) -> Result<(), workflows::SlackBotError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn ensure_adopts_an_existing_channel_instead_of_creating_one() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let project = create(
                &application_store,
                &NewProject {
                    code: "sample-adopt".to_string(),
                    name: "Sample Adopt".to_string(),
                    status: "open".to_string(),
                    entity_id: seed_entity(&application_store).await,
                    ..Default::default()
                },
            )
            .await
            .expect("create Project");
            let slack = Arc::new(ExistingChannelSlack {
                found: Some(workflows::SlackChannel {
                    id: "GADOPTED".to_string(),
                    name: "navigator-sample-adopt".to_string(),
                }),
                create_error: None,
                created: std::sync::Mutex::default(),
            });
            let bot: Arc<dyn workflows::SlackBot> = slack.clone();
            let outcome = super::ensure_channel(&application_store, &bot, &project, false)
                .await
                .expect("adopt");
            assert_eq!(outcome, super::ChannelOutcome::Adopted("GADOPTED".into()));
            assert!(slack.created.lock().expect("lock").is_empty());
            let stored = store::projects::find_by_id(&application_store, project.id)
                .await
                .expect("read")
                .expect("exists");
            assert_eq!(
                stored.internal_slack_channel_id.as_deref(),
                Some("GADOPTED")
            );
        })
        .await;
    }

    #[tokio::test]
    async fn ensure_fails_closed_when_the_name_is_taken_by_an_invisible_channel() {
        store::test_support::with_postgres(async {
            let application_store = store::application_store::ApplicationStore::uninitialized();
            let project = create(
                &application_store,
                &NewProject {
                    code: "sample-taken".to_string(),
                    name: "Sample Taken".to_string(),
                    status: "open".to_string(),
                    entity_id: seed_entity(&application_store).await,
                    ..Default::default()
                },
            )
            .await
            .expect("create Project");
            let slack = Arc::new(ExistingChannelSlack {
                found: None,
                create_error: Some("name_taken"),
                created: std::sync::Mutex::default(),
            });
            let bot: Arc<dyn workflows::SlackBot> = slack;
            let error = super::ensure_channel(&application_store, &bot, &project, false)
                .await
                .expect_err("name taken");
            assert!(error.to_string().contains("cannot see"), "{error:?}");
        })
        .await;
    }

    #[test]
    fn a_main_push_event_refuses_what_the_portal_door_refuses() {
        let valid = push("abc1234", 1);
        valid.validate().expect("the portal's own shape");
        let mut review = valid.clone();
        review.pull_request_number = Some(0);
        let refused = LaneError::InvalidEvent("pull_request_number must be positive".into());
        assert_eq!(review.validate(), Err(refused));
        assert!(render_main_push(&valid, None).contains("gate pass, publish skipped."));

        let mut short_sha = push("ab", 1);
        assert!(short_sha.validate().is_err(), "a sha shorter than 7");
        short_sha = push("ABC1234", 1);
        assert!(short_sha.validate().is_err(), "a sha with capitals");
        short_sha = push("abc1234xyz", 1);
        assert!(short_sha.validate().is_err(), "a sha with non-hex");

        let mut run_url = push("abc1234", 1);
        run_url.run_url = "http://github.com/an-organization/sample-push/actions/runs/1".into();
        assert!(run_url.validate().is_err(), "a non-https run URL");
        run_url.run_url = format!("https://github.com/runs/{}", "a".repeat(2024));
        assert!(run_url.validate().is_ok(), "2048 characters still fit");
        run_url.run_url.push('a');
        assert!(run_url.validate().is_err(), "over 2048 characters");

        let mut author_login = push("abc1234", 1);
        author_login.run_url = "https://forge.example.test/firm/sample/actions/runs/1".into();
        author_login.author_login = "octo cat".into();
        assert!(author_login.validate().is_err(), "a login with a space");
        author_login.author_login = format!("{}_a.b", "a".repeat(36));
        assert!(
            author_login.validate().is_ok(),
            "a 40-character Forgejo login can contain underscores and periods"
        );
        author_login.author_login.push('a');
        assert!(
            author_login.validate().is_err(),
            "a login over 40 characters"
        );

        let run_attempt = push("abc1234", 0);
        assert!(run_attempt.validate().is_err(), "attempt zero");
    }

    #[test]
    fn a_failed_gate_without_a_repository_shows_a_bare_commit() {
        let mut event = push("abc1234", 1);
        event.gate = CiOutcome::Fail;
        event.run_url = "https://ci.example.com/runs/1".into();
        let message = render_main_push(&event, None);
        assert!(message.starts_with("Push to main: `abc1234` by octocat — gate fail"));
    }

    /// Slack answers each method with its scripted body, in order.
    async fn scripted_slack(
        answers: &[(&str, serde_json::Value)],
    ) -> (wiremock::MockServer, Arc<dyn workflows::SlackBot>) {
        let server = wiremock::MockServer::start().await;
        for (method, body) in answers {
            wiremock::Mock::given(wiremock::matchers::path(format!("/{method}")))
                .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
                .up_to_n_times(1)
                .mount(&server)
                .await;
        }
        let bot = workflows::SlackBotClient::with_base_url("synthetic", server.uri());
        (server, Arc::new(bot))
    }

    #[tokio::test]
    async fn a_slack_refusal_records_no_channel_and_a_taken_name_is_adopted() {
        use serde_json::json;
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm, _) =
                store::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
            let project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Slack refusal").await;
            let none = || ("conversations.list", json!({"ok": true, "channels": []}));
            let taken = || {
                (
                    "conversations.create",
                    json!({"ok": false, "error": "name_taken"}),
                )
            };
            for answers in [
                vec![],
                vec![none()],
                vec![
                    none(),
                    (
                        "conversations.create",
                        json!({"ok": false, "error": "restricted_action"}),
                    ),
                ],
                vec![none(), taken()],
            ] {
                let (_server, slack) = scripted_slack(&answers).await;
                let refused = ensure_internal_channel(&db, &slack, project.id, false).await;
                assert!(matches!(refused, Err(LaneError::Slack(_))));
            }
            let (_server, slack) = scripted_slack(&[none(), none(), taken()]).await;
            assert!(matches!(
                ensure_internal_channel(&db, &slack, project.id, false).await,
                Err(LaneError::ChannelNameInvisible)
            ));
            assert!(post_client_view_notice(&slack, "C1").await.is_err());

            let name = workflows::project_channel_name(false, &project.code);
            let winner = json!({"ok": true, "channels": [{"id": "CWINNER", "name": name}]});
            let (_server, slack) =
                scripted_slack(&[none(), ("conversations.list", winner), taken()]).await;
            assert_eq!(
                ensure_internal_channel(&db, &slack, project.id, false)
                    .await
                    .unwrap(),
                "CWINNER"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn a_main_push_finds_no_destination_for_a_missing_project_or_an_unreadable_store() {
        use super::{main_push_destination, main_push_destination_on};
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let slack: Arc<dyn workflows::SlackBot> = Arc::new(CapturingSlackBot::new());
            let id = Uuid::now_v7();
            assert!(matches!(
                main_push_destination_on(&pg, &slack, id, false).await,
                Err(LaneError::ProjectGone(_))
            ));
            assert!(matches!(
                main_push_destination(&db, &slack, id, false).await,
                Err(LaneError::ProjectGone(_))
            ));
            store::test_support::hide_table(&pg, "project").await;
            let native = main_push_destination_on(&pg, &slack, id, false).await;
            let facade = main_push_destination(&db, &slack, id, false).await;
            let channel = ensure_internal_channel(&db, &slack, id, false).await;
            store::test_support::restore_table(&pg, "project").await;
            assert!(matches!(native, Err(LaneError::Store(_))));
            assert!(facade.is_err_and(|error| !error.terminal()));
            assert!(channel.is_err_and(|error| !error.terminal()));
        })
        .await;
    }

    #[tokio::test]
    async fn a_project_removed_or_unwritable_while_its_channel_is_made_is_an_error() {
        store::test_support::with_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (firm, _) =
                store::test_support::seed_firm_with_new_brand(&db, "sample-brand").await;
            let mut project =
                store::test_support::seed_project_on_firm(&db, Some(firm), "Slack write").await;
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let slack: Arc<dyn workflows::SlackBot> = Arc::new(CapturingSlackBot::new());
            store::test_support::refuse_writes(&pg, "project").await;
            let unwritable = super::ensure_channel(&db, &slack, &project, false).await;
            store::test_support::accept_writes(&pg, "project").await;
            assert!(unwritable.is_err());
            project.id = Uuid::now_v7();
            assert!(super::ensure_channel(&db, &slack, &project, false)
                .await
                .is_err_and(|error| error.terminal()));
        })
        .await;
    }
}
