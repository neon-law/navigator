//! Outlook mailbox reads over Microsoft Graph's delegated /me endpoints.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{anyhow, ensure, Context, Result};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

use super::outlook_auth::{self, Binding, GRAPH_API};
use super::{
    DraftMessage, DraftResponse, InboxPreviewMessage, InboxPreviewThread, MailAction, MailMessage,
    MailProfile, MailThread, MessageBody, MessageHeader, MessagePart, Provider, ThreadSummary,
};

const API_PREFIX: &str = "/v1.0/me/";
const IMMUTABLE: &str = "IdType=\"ImmutableId\"";
const MAX_MIME_BYTES: usize = 150 * 1024 * 1024;
const MAX_PAGES: usize = 500;

mod drafts;

struct Client {
    http: reqwest::Client,
    base: Url,
    access: String,
    binding: Binding,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Message {
    id: String,
    conversation_id: String,
    received_date_time: Option<DateTime<Utc>>,
    parent_folder_id: Option<String>,
    internet_message_id: Option<String>,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    has_attachments: bool,
    subject: Option<String>,
    body_preview: Option<String>,
    body: Option<Body>,
    unique_body: Option<Body>,
    from: Option<Recipient>,
    #[serde(default)]
    reply_to: Vec<Recipient>,
    #[serde(default)]
    to_recipients: Vec<Recipient>,
    #[serde(default)]
    cc_recipients: Vec<Recipient>,
    #[serde(default)]
    bcc_recipients: Vec<Recipient>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Body {
    content_type: Option<String>,
    content: String,
}

impl Body {
    fn text(&self) -> Cow<'_, str> {
        if self
            .content_type
            .as_deref()
            .is_some_and(|kind| kind.eq_ignore_ascii_case("html"))
        {
            Cow::Owned(mail_parser::decoders::html::html_to_text(&self.content))
        } else {
            Cow::Borrowed(&self.content)
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Recipient {
    email_address: Address,
}

#[derive(Deserialize)]
struct Address {
    address: String,
}

#[derive(Deserialize)]
struct Page {
    value: Vec<Message>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<Url>,
}

impl Message {
    fn normalized(self) -> MailMessage {
        let join = |addresses: Vec<Recipient>| {
            addresses
                .into_iter()
                .map(|entry| entry.email_address.address)
                .collect::<Vec<_>>()
                .join(", ")
        };
        let subject = self.subject.unwrap_or_default();
        let from = self
            .from
            .map_or_else(String::new, |entry| entry.email_address.address);
        let headers = [
            ("Subject", subject),
            ("From", from),
            ("To", join(self.to_recipients)),
            ("Cc", join(self.cc_recipients)),
        ]
        .into_iter()
        .map(|(name, value)| MessageHeader {
            name: name.into(),
            value,
        })
        .collect();
        MailMessage {
            id: self.id,
            label_ids: self
                .is_draft
                .then(|| "DRAFT".to_string())
                .into_iter()
                .collect(),
            internal_date: self
                .received_date_time
                .map(|time| time.timestamp_millis().to_string()),
            payload: Some(MessagePart {
                mime_type: Some("text/plain".into()),
                headers: Some(headers),
                body: self.body.map(|body| MessageBody {
                    data: Some(
                        base64::engine::general_purpose::URL_SAFE_NO_PAD
                            .encode(body.text().as_bytes()),
                    ),
                }),
                parts: self.has_attachments.then(|| {
                    vec![MessagePart {
                        mime_type: None,
                        headers: None,
                        body: None,
                        parts: None,
                        filename: Some("see original message for attachments".into()),
                    }]
                }),
                filename: None,
            }),
        }
    }
}

impl Client {
    fn draft_receipt_mailbox(&self) -> String {
        format!(
            "outlook:{}:{}:{}",
            self.binding.firm_id, self.binding.tenant_id, self.binding.mailbox
        )
    }

    async fn connect(binding: Binding) -> Result<Self> {
        let http = outlook_auth::http_client()?;
        let access = binding.access(&http).await;
        Self::authorized(binding, http, access)
    }

    fn authorized(binding: Binding, http: reqwest::Client, access: Result<String>) -> Result<Self> {
        Ok(Self {
            http,
            base: Url::parse(GRAPH_API)?,
            access: access?,
            binding,
        })
    }

    fn url(&self, segments: &[&str]) -> Result<Url> {
        let segments = std::iter::once("me").chain(segments.iter().copied());
        let url = crate::remote::url_below(&self.base, segments)?;
        Ok(url)
    }

    fn get(&self, url: Url) -> reqwest::RequestBuilder {
        self.http.get(url).bearer_auth(&self.access).header(
            "Prefer",
            format!("{IMMUTABLE}, outlook.body-content-type=\"text\""),
        )
    }

    async fn response(request: reqwest::RequestBuilder) -> Result<reqwest::Response> {
        let response = request
            .send()
            .await
            .map_err(|_| anyhow!("could not reach Microsoft Graph"))?;
        ensure!(
            response.status().is_success(),
            "Microsoft Graph refused the request ({})",
            response.status()
        );
        Ok(response)
    }

    async fn json<T: serde::de::DeserializeOwned>(request: reqwest::RequestBuilder) -> Result<T> {
        Self::response(request)
            .await?
            .json()
            .await
            .map_err(|_| anyhow!("Microsoft Graph returned an invalid mailbox response"))
    }

    async fn messages(&self, mut url: Url, all: bool) -> Result<Vec<Message>> {
        let mut messages = Vec::new();
        let mut visited = HashSet::new();
        let mut ids = HashSet::new();
        let path = url.path().to_owned();
        for _ in 0..MAX_PAGES {
            ensure!(
                url.origin() == self.base.origin()
                    && url.path() == path
                    && path.starts_with(API_PREFIX)
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none()
                    && visited.insert(url.clone()),
                "Microsoft Graph returned an invalid mailbox page link"
            );
            let page: Page = Self::json(self.get(url)).await?;
            messages.extend(
                page.value
                    .into_iter()
                    .filter(|message| ids.insert(message.id.clone())),
            );
            match page.next {
                Some(next) if all => url = next,
                _ => return Ok(messages),
            }
        }
        Err(anyhow!(
            "Microsoft Graph mailbox query exceeded the page limit"
        ))
    }

    async fn search_messages(&self, query: &str, all: bool) -> Result<Vec<Message>> {
        ensure!(
            !query.trim().is_empty() && !query.chars().any(char::is_control),
            "invalid Outlook search query"
        );
        let mut url = self.url(&["messages"])?;
        url.query_pairs_mut()
            .append_pair("$search", &format!("\"{query}\""))
            .append_pair(
                "$select",
                "id,conversationId,subject,bodyPreview,from,toRecipients,ccRecipients,isDraft",
            );
        self.messages(url, all).await
    }

    async fn folder(&self, folder: &str, all: bool) -> Result<Vec<Message>> {
        let mut url = self.url(&["mailFolders", folder, "messages"])?;
        url.query_pairs_mut()
            .append_pair("$orderby", "receivedDateTime asc")
            .append_pair("$top", "100")
            .append_pair(
                "$select",
                "id,conversationId,receivedDateTime,subject,from,toRecipients,ccRecipients,isDraft",
            );
        self.messages(url, all).await
    }

    async fn metadata(&self, reference: &str) -> Result<Message> {
        let id = message_id(reference)?;
        Self::json(self.get(self.url(&["messages", &id])?)).await
    }

    async fn reply(&self, reference: &str, body: &str) -> Result<Message> {
        ensure!(!body.trim().is_empty(), "the reply body is empty");
        let source = self.metadata(reference).await?;
        ensure!(
            !source.is_draft,
            "choose a received Outlook message as the reply source"
        );
        ensure!(
            valid_id(&source.id) && !source.conversation_id.is_empty(),
            "Outlook returned an invalid reply source"
        );
        let expected = if source.reply_to.is_empty() {
            source
                .from
                .iter()
                .map(|recipient| recipient.email_address.address.as_str())
                .collect::<Vec<_>>()
        } else {
            addresses(&source.reply_to)
        };
        ensure!(
            !expected.is_empty()
                && expected.iter().all(|address| {
                    address.contains('@')
                        && !address.chars().any(char::is_whitespace)
                        && !address.eq_ignore_ascii_case(&self.binding.mailbox)
                }),
            "Outlook did not provide valid reply recipients for this source message"
        );
        let created: DraftResponse = Self::json(
            self.http
                .post(self.url(&["messages", &source.id, "createReply"])?)
                .bearer_auth(&self.access)
                .header("Prefer", IMMUTABLE)
                .json(&serde_json::json!({
                    "message": {"body": {"contentType":"Text", "content":body}}
                })),
        )
        .await
        .context("Outlook could not confirm draft creation; check Drafts before retrying")?;
        ensure!(
            valid_id(&created.id),
            "Outlook returned an invalid draft ID; check Drafts before retrying"
        );
        let check = self.metadata(&created.id).await.and_then(|draft| {
            ensure!(
                draft.id == created.id
                    && draft.is_draft
                    && draft.conversation_id == source.conversation_id,
                "the returned message did not match the new unsent reply"
            );
            let actual = addresses(&draft.to_recipients);
            ensure!(
                actual.len() == expected.len()
                    && expected.iter().all(|expected| {
                        actual
                            .iter()
                            .any(|actual| actual.eq_ignore_ascii_case(expected))
                    })
                    && draft.cc_recipients.is_empty()
                    && draft.bcc_recipients.is_empty(),
                "the draft recipients differ from the source reply address"
            );
            let actual_body = draft
                .body
                .as_ref()
                .context("Outlook returned no draft body")?
                .text()
                .replace("\r\n", "\n");
            let supplied = body.replace("\r\n", "\n");
            ensure!(
                actual_body
                    .trim_start()
                    .strip_prefix(supplied.trim())
                    .is_some_and(|suffix| {
                        suffix.is_empty() || suffix.starts_with(char::is_whitespace)
                    }),
                "the draft body differs from the requested reply"
            );
            Ok(draft)
        });
        check.with_context(|| {
            format!(
                "Outlook draft {} could not be verified; review it in Drafts before retrying",
                created.id
            )
        })
    }

    async fn conversation(&self, reference: &str) -> Result<Vec<Message>> {
        self.conversation_from(self.metadata(reference).await?)
            .await
    }

    async fn conversation_from(&self, seed: Message) -> Result<Vec<Message>> {
        ensure!(
            !seed.conversation_id.is_empty(),
            "Microsoft Graph returned no Outlook conversation reference"
        );
        let mut url = self.url(&["messages"])?;
        url.query_pairs_mut().append_pair(
            "$filter",
            &format!(
                "conversationId eq '{}'",
                seed.conversation_id.replace('\'', "''")
            ),
        );
        let mut found = self.messages(url, true).await?;
        ensure!(
            found
                .iter()
                .all(|message| message.conversation_id == seed.conversation_id),
            "Microsoft Graph returned a message from a different conversation"
        );
        ensure!(
            found.iter().any(|message| message.id == seed.id),
            "Microsoft Graph did not return the source message in its conversation"
        );
        found.sort_by(|left, right| {
            left.received_date_time
                .cmp(&right.received_date_time)
                .then(left.id.cmp(&right.id))
        });
        Ok(found)
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 1024
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_+=/".contains(&byte))
        && id.bytes().any(|byte| byte.is_ascii_alphanumeric())
}

fn message_id(reference: &str) -> Result<String> {
    if valid_id(reference) {
        return Ok(reference.to_owned());
    }
    let url = Url::parse(reference)
        .map_err(|_| anyhow!("use an Outlook message link or a Graph message ID"))?;
    ensure!(
        url.scheme() == "https"
            && matches!(
                url.host_str(),
                Some("outlook.office.com" | "outlook.office365.com")
            )
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "use a Microsoft 365 Outlook message link"
    );
    if matches!(url.path(), "/owa" | "/owa/") {
        let mut items = url
            .query_pairs()
            .filter(|(key, _)| key.eq_ignore_ascii_case("ItemID"));
        let id = items
            .next()
            .map(|(_, value)| value)
            .context("the Outlook link does not name a message")?;
        ensure!(
            valid_id(&id) && items.next().is_none(),
            "invalid Outlook message ID"
        );
        return Ok(id.into_owned());
    }
    let segments: Vec<_> = url.path_segments().into_iter().flatten().collect();
    let (["mail", "inbox", "id", encoded]
    | ["mail", "deeplink", "read", encoded]
    | ["mail", "0", "inbox", "id", encoded]) = segments.as_slice()
    else {
        return Err(anyhow!("the Outlook link does not name a message"));
    };
    // Outlook encodes padding and other Base64 characters into one path segment.
    ensure!(!encoded.contains('&'), "invalid Outlook message ID");
    let encoded = format!("id={}", encoded.replace('+', "%2B"));
    let decoded = url::form_urlencoded::parse(encoded.as_bytes())
        .next()
        .context("invalid Outlook reference encoding")?
        .1;
    ensure!(valid_id(&decoded), "invalid Outlook message ID");
    Ok(decoded.into_owned())
}

fn addresses(recipients: &[Recipient]) -> Vec<&str> {
    recipients
        .iter()
        .map(|recipient| recipient.email_address.address.as_str())
        .collect()
}

#[derive(Serialize)]
struct Headers<'a> {
    mailbox: &'a str,
    message_id: &'a str,
    conversation_id: &'a str,
    from: Option<&'a str>,
    to: Vec<&'a str>,
    cc: Vec<&'a str>,
    subject: Option<&'a str>,
    is_draft: bool,
}

impl Message {
    fn headers<'a>(&'a self, mailbox: &'a str) -> Headers<'a> {
        Headers {
            mailbox,
            message_id: &self.id,
            conversation_id: &self.conversation_id,
            from: self
                .from
                .as_ref()
                .map(|recipient| recipient.email_address.address.as_str()),
            to: addresses(&self.to_recipients),
            cc: addresses(&self.cc_recipients),
            subject: self.subject.as_deref(),
            is_draft: self.is_draft,
        }
    }
}

fn print_message(client: &Client, message: &Message) -> Result<()> {
    println!(
        "{}",
        serde_json::to_string(&message.headers(&client.binding.mailbox))?
    );
    if let Some(body) = &message.body {
        println!("{}\n", body.text());
    }
    Ok(())
}

#[async_trait::async_trait]
impl Provider for Client {
    async fn search(&self, query: &str, all: bool) -> Result<Vec<ThreadSummary>> {
        let mut conversations = HashSet::new();
        Ok(self
            .search_messages(query, all)
            .await?
            .into_iter()
            .filter(|message| conversations.insert(message.conversation_id.clone()))
            .map(|message| ThreadSummary {
                id: message.id,
                snippet: message.subject.or(message.body_preview),
            })
            .collect())
    }

    async fn inbox_preview(&self, limit: usize) -> Result<Vec<InboxPreviewThread>> {
        let mut items: BTreeMap<String, Vec<InboxPreviewMessage>> = BTreeMap::new();
        for message in self
            .folder("inbox", true)
            .await?
            .into_iter()
            .filter(|message| !message.is_draft)
        {
            items
                .entry(message.conversation_id)
                .or_default()
                .push(InboxPreviewMessage {
                    id: message.id,
                    received_at: message
                        .received_date_time
                        .context("Outlook Inbox message has no timestamp")?,
                });
        }
        let mut threads: Vec<_> = items
            .into_values()
            .filter_map(|mut messages| {
                messages.sort_by(|left, right| {
                    left.received_at
                        .cmp(&right.received_at)
                        .then(left.id.cmp(&right.id))
                });
                Some(InboxPreviewThread {
                    id: messages.first()?.id.clone(),
                    messages,
                })
            })
            .collect();
        threads.sort_by(|left, right| {
            left.messages[0]
                .received_at
                .cmp(&right.messages[0].received_at)
                .then(left.id.cmp(&right.id))
        });
        threads.truncate(limit);
        Ok(threads)
    }

    async fn thread(&self, id: &str) -> Result<MailThread> {
        Ok(MailThread {
            id: message_id(id)?,
            messages: self
                .conversation(id)
                .await?
                .into_iter()
                .map(Message::normalized)
                .collect(),
        })
    }

    async fn message(&self, id: &str) -> Result<MailMessage> {
        Ok(self.metadata(id).await?.normalized())
    }

    async fn raw_message_bytes(&self, id: &str) -> Result<Vec<u8>> {
        let id = message_id(id)?;
        let mut response =
            Self::response(self.get(self.url(&["messages", &id, "$value"])?)).await?;
        ensure!(
            response
                .content_length()
                .is_none_or(|length| length <= MAX_MIME_BYTES as u64),
            "Outlook MIME copy exceeds the download limit"
        );
        let mut raw = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| anyhow!("could not read the Outlook MIME copy"))?
        {
            ensure!(
                raw.len() + chunk.len() <= MAX_MIME_BYTES,
                "Outlook MIME copy exceeds the download limit"
            );
            raw.extend_from_slice(&chunk);
        }
        ensure!(
            !raw.is_empty(),
            "Microsoft Graph returned an empty Outlook MIME copy"
        );
        Ok(raw)
    }

    async fn profile(&self) -> Result<MailProfile> {
        Ok(MailProfile {
            email_address: self.binding.mailbox.clone(),
        })
    }

    async fn save_draft(&self, _: &DraftMessage) -> Result<DraftResponse> {
        Err(anyhow!("Outlook draft creation is unavailable"))
    }
}

impl Client {
    async fn archive_message(&self, reference: &str, recorded_id: &str) -> Result<()> {
        #[derive(Deserialize)]
        struct Folder {
            id: String,
        }

        let message = self.metadata(reference).await?;
        let normalized = |id: &str| id.trim().trim_matches(['<', '>']).to_owned();
        ensure!(
            message.internet_message_id.as_deref().map(normalized) == Some(normalized(recorded_id)),
            "the Outlook message does not match the recorded Inbox message"
        );
        ensure!(!message.is_draft, "the Outlook message is still a draft");
        let folder: Folder = Self::json(self.get(self.url(&["mailFolders", "archive"])?)).await?;
        if message.parent_folder_id.as_deref() == Some(folder.id.as_str()) {
            return Ok(());
        }
        let moved: Message = Self::json(
            self.http
                .post(self.url(&["messages", &message.id, "move"])?)
                .bearer_auth(&self.access)
                .header("Prefer", IMMUTABLE)
                .json(&serde_json::json!({ "destinationId": "archive" })),
        )
        .await?;
        ensure!(
            moved.id == message.id && moved.parent_folder_id.as_deref() == Some(folder.id.as_str()),
            "Outlook did not confirm the message in Archive; check the mailbox before retrying"
        );
        Ok(())
    }
}

pub(super) async fn archive_for_project(
    base: &str,
    token: &str,
    project_id: uuid::Uuid,
    reference: &str,
    recorded_id: &str,
) -> Result<()> {
    archive_through(
        Client::connect,
        (base, token, project_id),
        reference,
        recorded_id,
    )
    .await
}

async fn archive_through<Fut: std::future::Future<Output = Result<Client>>>(
    connect: impl FnOnce(Binding) -> Fut,
    (base, token, project_id): (&str, &str, uuid::Uuid),
    reference: &str,
    recorded_id: &str,
) -> Result<()> {
    let settings = super::provider_settings::read_for(base, token, Some(project_id)).await?;
    super::provider_settings::check_reference(settings.mail, reference)?;
    let binding = Binding::from_site(Some(&settings))?
        .context("the Project's Firm Mail Provider is not Outlook")?;
    let client = connect(binding).await?;
    client.archive_message(reference, recorded_id).await
}

pub(super) async fn run(action: MailAction, binding: Binding, host: Option<&str>) -> Result<()> {
    dispatch(action, binding, host, Client::connect).await
}

/// Run one mailbox command, opening the Graph session through `connect` once
/// the command's local checks pass.
#[allow(clippy::too_many_lines)] // Each arm handles one mailbox command.
async fn dispatch<F, Fut>(
    action: MailAction,
    binding: Binding,
    host: Option<&str>,
    connect: F,
) -> Result<()>
where
    F: FnOnce(Binding) -> Fut,
    Fut: std::future::Future<Output = Result<Client>>,
{
    match action {
        MailAction::File {
            thread,
            project,
            kind,
            land,
            ..
        } => {
            ensure!(!land, "mail file --land is available for Gmail threads");
            let project = filing_project(project.as_deref(), host, binding.firm_id).await?;
            let client = connect(binding).await?;
            let messages = client.conversation(&thread).await?;
            ensure!(messages.iter().all(|message| message.is_draft || !message.has_attachments),
                "This Outlook thread contains attachments; use mail parse with a single message reference");
            let mut prepared = Vec::new();
            for message in messages.into_iter().filter(|message| !message.is_draft) {
                let item = prepared_message(&client, &message).await?;
                ensure!(super::attachments::extract(&item.raw, &super::attachments::Selection { only: None, include_inline: true })?.is_empty(),
                    "This Outlook thread contains MIME attachments; use mail parse with a single message reference");
                prepared.push(item);
            }
            let doc_client = project.document_client()?;
            let length = prepared.len();
            for item in prepared {
                file_message(
                    &client,
                    &project,
                    &doc_client,
                    &item,
                    kind.as_deref(),
                    super::receipt_body::Request::Skip,
                    false,
                )
                .await?;
            }
            println!("Filed {length} Outlook message(s) as Communications");
        }
        MailAction::Parse {
            reference,
            project,
            kind,
            land,
            visibility,
            gmail_thread_id,
            mailbox,
            body_as,
            receipt,
            no_attachments,
            ..
        } => {
            ensure!(
                visibility.is_none() && gmail_thread_id.is_none() && mailbox.is_none(),
                "--visibility, --gmail-thread-id, and --mailbox apply only to a local .eml"
            );
            let project = filing_project(project.as_deref(), host, binding.firm_id).await?;
            if land {
                ensure!(
                    checkout(&project).is_some(),
                    "--land requires this Project's checkout"
                );
                crate::projects::pointer_land::require_checkout(Path::new("."))?;
            }
            let client = connect(binding).await?;
            let message = client.metadata(&reference).await?;
            let mut item = prepared_message(&client, &message).await?;
            if no_attachments {
                item.parsed.leave_attachments()?;
            }
            let body = if body_as.is_some() {
                super::receipt_body::Request::File(receipt.as_ref())
            } else {
                super::receipt_body::Request::Skip
            };
            file_message(
                &client,
                &project,
                &project.document_client()?,
                &item,
                kind.as_deref(),
                body,
                land,
            )
            .await?;
        }
        MailAction::Search { query, all, .. } => {
            let client = connect(binding).await?;
            for thread in super::provider::search(&client, &query, all).await? {
                println!("{}\t{}", thread.id, thread.snippet.unwrap_or_default());
            }
        }
        MailAction::InboxPreview { limit } => {
            let client = connect(binding).await?;
            for thread in client
                .inbox_preview(limit.map_or(usize::MAX, std::num::NonZeroUsize::get))
                .await?
            {
                println!("{}", serde_json::to_string(&thread)?);
            }
        }
        MailAction::Read { thread } => {
            let client = connect(binding).await?;
            let source = client.metadata(&thread).await?;
            if source.is_draft {
                print_message(&client, &source)?;
            } else {
                for message in client.conversation_from(source).await? {
                    print_message(&client, &message)?;
                }
            }
        }
        MailAction::Headers { query, all, .. } => {
            let client = connect(binding).await?;
            for message in client.search_messages(&query, all).await? {
                println!(
                    "{}",
                    serde_json::to_string(&message.headers(&client.binding.mailbox))?
                );
            }
        }
        MailAction::Drafts { project } => {
            let client = connect(binding).await?;
            let mailbox = client.draft_receipt_mailbox();
            for message in client
                .folder("drafts", true)
                .await?
                .into_iter()
                .filter(|message| message.is_draft)
            {
                if let Some(project) = &project {
                    if super::drafts::receipt(&mailbox, &message.id)?
                        .project
                        .as_ref()
                        != Some(project)
                    {
                        continue;
                    }
                }
                println!(
                    "{}",
                    serde_json::to_string(&message.headers(&client.binding.mailbox))?
                );
            }
        }
        MailAction::Draft {
            thread,
            body_file,
            html_body_file,
            to,
            cc,
            bcc,
            subject,
            draft_id,
            delete,
            dry_run,
            attach,
            attach_notation,
            project,
            eml,
            in_reply_to,
            signature,
        } => {
            ensure!(
                html_body_file.is_none()
                    && delete.is_none()
                    && !dry_run
                    && attach_notation.is_empty()
                    && eml.is_none()
                    && in_reply_to.is_none()
                    && !signature.gmail_signature,
                "Outlook draft changes use plain text and local file attachments"
            );
            ensure!(
                thread.is_none() || draft_id.is_none(),
                "use --thread to create a reply or --draft-id to edit an unsent Outlook draft"
            );
            let signed_body = drafts::signed_body(
                body_file.as_deref(),
                &binding.mailbox,
                host,
                signature.no_signature,
            )
            .await?;
            let (attach, _, _) = super::drafts::prepare_paths(attach, &[])?;
            let mut changes = drafts::DraftChanges::prepare(
                signed_body,
                subject.as_deref(),
                &to,
                &cc,
                &bcc,
                &attach,
            )?;
            let client = connect(binding).await?;
            let mailbox = client.draft_receipt_mailbox();
            if let (Some(id), Some(project)) = (draft_id.as_deref(), project.as_deref()) {
                let receipt = super::drafts::receipt(&mailbox, id)?;
                ensure!(
                    receipt
                        .project
                        .as_deref()
                        .is_none_or(|recorded| recorded == project),
                    "this Outlook draft is recorded against a different Project"
                );
            }
            let draft = match (draft_id, thread) {
                (Some(id), _) => client.update_draft(&id, changes).await?,
                (_, Some(reference)) => {
                    let body = changes
                        .body
                        .take()
                        .context("an Outlook reply needs --body-file")?;
                    let initial = client.reply(&reference, &body).await?;
                    if changes.is_empty() {
                        initial
                    } else {
                        client.update_draft(&initial.id, changes).await?
                    }
                }
                _ => client.create_draft(changes).await?,
            };
            if let Some(project) = project {
                super::drafts::write_receipt(
                    &mailbox,
                    &draft.id,
                    &super::drafts::DraftProvenance {
                        project: Some(project),
                        notations: Vec::new(),
                    },
                )
                .with_context(|| {
                    format!(
                        "Outlook saved draft {}, but its local Project receipt failed",
                        draft.id
                    )
                })?;
            }
            println!("Outlook saved an unsent draft. Review it in Drafts.");
            print_message(&client, &draft)?;
        }
        MailAction::Save {
            reference,
            dir,
            name,
        } => {
            let client = connect(binding).await?;
            save(&client, &reference, dir.as_deref(), name.as_deref()).await?;
        }
        MailAction::Attachments {
            reference,
            dir,
            only,
            include_inline,
        } => {
            let client = connect(binding).await?;
            let raw = client.raw_message_bytes(&reference).await?;
            let found = super::attachments::extract(
                &raw,
                &super::attachments::Selection {
                    only: only.as_deref(),
                    include_inline,
                },
            )?;
            let reports = super::attachments::write_reports(&dir, &found)?;
            if reports.is_empty() {
                println!("No attachments matched; nothing was written");
            }
            for report in &reports {
                println!("{}", super::attachments::format_report(report));
            }
        }
        _ => {
            return Err(anyhow!(
                "this mail command is unavailable for the Firm's Outlook provider"
            ))
        }
    }
    Ok(())
}

async fn save(
    client: &Client,
    reference: &str,
    dir: Option<&Path>,
    name: Option<&str>,
) -> Result<()> {
    if let Some(name) = name {
        super::check_mail_save_name(name)?;
    }
    let canonical = client.metadata(reference).await?.id;
    let raw = client.raw_message_bytes(&canonical).await?;
    let message = mail_parser::MessageParser::default()
        .parse(&raw)
        .context("Graph returned invalid MIME")?;
    let filename = if let Some(name) = name {
        name.to_owned()
    } else {
        let date = message
            .date()
            .context("the message has no Date header; pass --name")?;
        super::conventional_mail_name(
            &format!("{:04}.{:02}.{:02}", date.year, date.month, date.day),
            message.subject().unwrap_or(""),
        )
    };
    let mut path = dir
        .unwrap_or(Path::new(super::MAIL_DIRECTORY))
        .join(&filename);
    let saved = match super::write_saved_mail(&path, &raw) {
        Err(error) if name.is_none() && error.is::<super::SavedMailCollision>() => {
            let source = source_ref(&client.binding, &canonical);
            let suffix = source
                .get(source.len() - 16..)
                .context("invalid Outlook source reference")?;
            path.set_file_name(format!(
                "{}_{suffix}.eml",
                filename.trim_end_matches(".eml")
            ));
            super::write_saved_mail(&path, &raw)?
        }
        result => result?,
    };
    let status = match saved {
        super::SavedMail::Written => "Saved",
        super::SavedMail::AlreadySaved => "Already saved",
    };
    println!("{status} {}", path.display());
    Ok(())
}

async fn filing_project(
    project: Option<&str>,
    host: Option<&str>,
    firm: uuid::Uuid,
) -> Result<super::FilingProject> {
    let target = super::FilingProject::resolve((project, host)).await?;
    let visible =
        crate::projects::surfaces::list_visible_projects(&target.base, &target.token).await?;
    ensure!(
        visible
            .iter()
            .any(|row| row.id == target.id && row.firm_id == Some(firm)),
        "the Project does not belong to the selected Outlook Firm"
    );
    if let Some(declared) = target
        .local
        .as_ref()
        .filter(|manifest| manifest.project.as_deref() == Some(target.code.as_str()))
        .and_then(|manifest| manifest.host.as_deref())
    {
        ensure!(
            crate::credentials::base_url(declared) == target.base,
            "the selected host differs from the Project checkout"
        );
    }
    Ok(target)
}

fn checkout(project: &super::FilingProject) -> Option<&Path> {
    project
        .local
        .as_ref()
        .filter(|manifest| manifest.project.as_deref() == Some(project.code.as_str()))
        .map(|_| Path::new("."))
}

struct PreparedMessage {
    raw: Vec<u8>,
    parsed: super::ParsedEmlFile,
}

async fn prepared_message(client: &Client, message: &Message) -> Result<PreparedMessage> {
    ensure!(
        !message.is_draft,
        "drafts are not filed; wait until the lawyer sends the message"
    );
    let raw = client.raw_message_bytes(&message.id).await?;
    let mut parsed =
        super::parse_eml_for_filing(&raw).context("Graph returned an unfileable MIME message")?;
    parsed.source_ref = source_ref(&client.binding, &message.id);
    Ok(PreparedMessage { raw, parsed })
}

fn source_ref(binding: &Binding, canonical: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(binding.firm_id.as_bytes());
    digest.update(binding.tenant_id.as_bytes());
    digest.update(binding.mailbox.as_bytes());
    digest.update(b"\0");
    digest.update(canonical.as_bytes());
    let key = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest.finalize());
    format!("eml:outlook:{key}")
}

async fn file_message(
    client: &Client,
    project: &super::FilingProject,
    document_client: &crate::remote::DocumentClient,
    item: &PreparedMessage,
    kind: Option<&str>,
    body_receipt: super::receipt_body::Request<'_>,
    land: bool,
) -> Result<()> {
    let parsed = &item.parsed;
    let name = super::conventional_mail_name(
        &parsed.dated_at.format("%Y.%m.%d").to_string(),
        parsed.subject.as_deref().unwrap_or(""),
    );
    let source = super::source::SourceFile {
        path: Path::new(&name),
        saved: false,
        checkout: checkout(project),
        visibility: "internal",
        thread_id: None,
    };
    let (filed, _) = super::upload_and_file_eml(
        document_client,
        &source,
        parsed,
        &item.raw,
        super::EmlFiling {
            land,
            kind: kind.unwrap_or(super::DEFAULT_PARSE_UPLOAD_KIND),
            mailbox: Some(&client.binding.mailbox),
            gmail_message_id: None,
            sent: None,
            body_receipt,
        },
    )
    .await?;
    super::print_parse_summary(&filed, parsed.attachments.len());
    Ok(())
}

#[cfg(test)]
mod tests;
