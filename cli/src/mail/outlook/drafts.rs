use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use super::{addresses, valid_id, Body, Client, Message, IMMUTABLE};
use crate::mail::{self, Attachment};

// Graph's small attachment door accepts files strictly smaller than 3 MB.
const ATTACHMENT_LIMIT: u64 = 3_000_000;

#[derive(Default)]
pub(super) struct DraftChanges {
    pub(super) body: Option<String>,
    fields: Map<String, Value>,
    attachments: Vec<Attachment>,
}

impl DraftChanges {
    pub(super) fn prepare(
        body: Option<String>,
        subject: Option<&str>,
        to: &[String],
        cc: &[String],
        bcc: &[String],
        paths: &[PathBuf],
    ) -> Result<Self> {
        let mut fields = Map::new();
        if let Some(subject) = subject {
            fields.insert(
                "subject".into(),
                json!(mail::safe_header(subject, "Subject")?),
            );
        }
        for (key, recipients) in [
            ("toRecipients", to),
            ("ccRecipients", cc),
            ("bccRecipients", bcc),
        ] {
            if !recipients.is_empty() {
                let values = recipients
                    .iter()
                    .map(|recipient| {
                        let address = mail::safe_header(recipient, "Recipient")?;
                        ensure!(
                            address.contains('@') && !address.chars().any(char::is_whitespace),
                            "Outlook draft recipients must be mailbox addresses"
                        );
                        Ok(json!({"emailAddress":{"address":address}}))
                    })
                    .collect::<Result<Vec<_>>>()?;
                fields.insert(key.into(), json!(values));
            }
        }
        let mut filenames = std::collections::HashSet::new();
        for path in paths {
            let name = mail::attachment_filename(path)?;
            let metadata = std::fs::metadata(path).context("inspect Outlook draft attachment")?;
            ensure!(
                metadata.is_file() && metadata.len() < ATTACHMENT_LIMIT,
                "Outlook accepts local files smaller than 3 MB as draft attachments"
            );
            ensure!(
                filenames.insert(name),
                "use distinct Outlook attachment filenames"
            );
        }
        let attachments = mail::load_attachments(paths, body.as_deref().unwrap_or_default())?;
        ensure!(
            attachments
                .iter()
                .all(|attachment| u64::try_from(attachment.bytes.len())
                    .is_ok_and(|size| size < ATTACHMENT_LIMIT)),
            "an Outlook draft attachment changed size while reading it"
        );
        Ok(Self {
            body,
            fields,
            attachments,
        })
    }

    pub(super) fn is_empty(&self) -> bool {
        self.fields.is_empty() && self.body.is_none() && self.attachments.is_empty()
    }
}

pub(super) async fn signed_body(
    path: Option<&Path>,
    mailbox: &str,
    host: Option<&str>,
    unsigned: bool,
) -> Result<Option<String>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let (text, _) = mail::draft_body(path, false, host).await?;
    if unsigned {
        return Ok(Some(text));
    }
    let budget = std::time::Duration::from_secs(3);
    let signature = if let Ok(Ok(signature)) =
        tokio::time::timeout(budget, mail::runtime_signature(Some(mailbox), host)).await
    {
        eprintln!(
            "signature: source=runtime person={} revision={}",
            signature.person_id,
            signature.updated_at.as_deref().unwrap_or("n/a")
        );
        signature.body
    } else {
        let fallback = std::env::var("NAVIGATOR_OUTLOOK_SIGNATURE").ok()
            .filter(|signature| !signature.trim().is_empty())
            .context("configure an attorney signature, set NAVIGATOR_OUTLOOK_SIGNATURE, or use --no-signature")?;
        eprintln!("signature: source=NAVIGATOR_OUTLOOK_SIGNATURE person=n/a revision=n/a");
        fallback
    };
    Ok(Some(mail::signature::with_signature(
        &text,
        Some(&signature),
    )?))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FileAttachment {
    id: String,
    name: String,
    content_type: Option<String>,
    content_bytes: Option<String>,
    #[serde(default)]
    is_inline: bool,
}

impl FileAttachment {
    fn matches(&self, file: &Attachment) -> bool {
        self.name == file.filename
            && self.content_type.as_deref() == Some(file.mime_type)
            && self
                .content_bytes
                .as_deref()
                .is_some_and(|bytes| STANDARD.encode(&file.bytes) == bytes)
    }
}

#[derive(Deserialize)]
struct AttachmentList {
    value: Vec<FileAttachment>,
    #[serde(rename = "@odata.nextLink")]
    next: Option<String>,
}

impl Client {
    async fn draft_metadata(&self, id: &str) -> Result<Message> {
        let mut url = self.url(&["messages", id])?;
        url.query_pairs_mut().append_pair("$select",
            "id,isDraft,conversationId,subject,body,uniqueBody,hasAttachments,toRecipients,ccRecipients,bccRecipients"
        );
        Self::json(self.get(url)).await
    }

    pub(super) async fn create_draft(&self, mut changes: DraftChanges) -> Result<Message> {
        let body = changes
            .body
            .take()
            .context("a new Outlook draft needs --body-file")?;
        changes
            .fields
            .insert("body".into(), json!({"contentType":"Text","content":body}));
        let result: mail::DraftResponse = Self::json(
            self.http
                .post(self.url(&["messages"])?)
                .bearer_auth(&self.access)
                .header("Prefer", IMMUTABLE)
                .json(&changes.fields),
        )
        .await
        .context("Outlook could not confirm the new draft; check Drafts before retrying")?;
        self.verify_draft(&result.id, None, &changes)
            .await
            .with_context(|| {
                format!(
                    "Outlook draft {} could not be confirmed; review it in Drafts",
                    result.id
                )
            })
    }

    pub(super) async fn update_draft(
        &self,
        id: &str,
        mut changes: DraftChanges,
    ) -> Result<Message> {
        ensure!(valid_id(id), "use a valid Outlook draft ID");
        let before = self.draft_metadata(id).await?;
        ensure!(
            before.id == id && before.is_draft,
            "the selected Outlook message is not an unsent draft"
        );
        if let Some(body) = changes.body.take() {
            let original = normalized_body(before.body.as_ref())
                .context("Outlook returned no current draft body")?;
            let unique = normalized_body(before.unique_body.as_ref())
                .context("Outlook did not identify the draft's own text; edit it in Drafts")?;
            let suffix = original
                .strip_prefix(unique.trim_end())
                .context("Outlook did not identify the quoted history; edit it in Drafts")?;
            ensure!(
                suffix.is_empty() || suffix.starts_with(char::is_whitespace),
                "Outlook did not identify the quoted history; edit it in Drafts"
            );
            changes.fields.insert(
                "body".into(),
                json!({"contentType":"Text","content":format!("{body}{suffix}")}),
            );
        }
        let request_fields = changes.fields.clone();
        if let Some(body) = normalized_body(before.body.as_ref()) {
            changes
                .fields
                .entry("body")
                .or_insert_with(|| json!({"contentType":"Text","content":body}));
        }
        if let Some(subject) = &before.subject {
            changes
                .fields
                .entry("subject")
                .or_insert_with(|| json!(subject));
        }
        for (key, entries) in [
            ("toRecipients", &before.to_recipients),
            ("ccRecipients", &before.cc_recipients),
            ("bccRecipients", &before.bcc_recipients),
        ] {
            if !changes.fields.contains_key(key) {
                changes.fields.insert(
                    key.into(),
                    json!(addresses(entries)
                        .into_iter()
                        .map(|address| json!({"emailAddress":{"address":address}}))
                        .collect::<Vec<_>>()),
                );
            }
        }
        let result = async {
            if !request_fields.is_empty() {
                Self::response(
                    self.http
                        .patch(self.url(&["messages", id])?)
                        .bearer_auth(&self.access)
                        .header("Prefer", IMMUTABLE)
                        .json(&request_fields),
                )
                .await?;
            }
            self.verify_draft(id, Some(&before.conversation_id), &changes)
                .await
        }
        .await;
        result.with_context(|| {
            format!(
                "Outlook draft {id} could not be confirmed; reopen the same draft before retrying"
            )
        })
    }

    async fn verify_draft(
        &self,
        id: &str,
        conversation: Option<&str>,
        changes: &DraftChanges,
    ) -> Result<Message> {
        ensure!(valid_id(id), "Outlook returned an invalid draft ID");
        let current = self.draft_metadata(id).await?;
        ensure!(
            current.id == id
                && current.is_draft
                && conversation.is_none_or(|conversation| conversation == current.conversation_id),
            "the reopened message differs from the requested unsent draft"
        );
        if let Some(body) = changes
            .fields
            .get("body")
            .and_then(|body| body["content"].as_str())
        {
            ensure!(
                normalized_body(current.body.as_ref()).is_some_and(
                    |actual| actual.trim_end() == body.replace("\r\n", "\n").trim_end()
                ),
                "the reopened draft body differs from the requested text"
            );
        }
        if let Some(subject) = changes.fields.get("subject").and_then(Value::as_str) {
            ensure!(
                current.subject.as_deref() == Some(subject),
                "the reopened draft subject differs"
            );
        }
        for (key, entries) in [
            ("toRecipients", &current.to_recipients),
            ("ccRecipients", &current.cc_recipients),
            ("bccRecipients", &current.bcc_recipients),
        ] {
            if let Some(expected) = changes.fields.get(key) {
                ensure!(
                    recipients_match(entries, expected),
                    "the reopened draft recipients differ"
                );
            }
        }
        if !changes.attachments.is_empty() {
            self.replace_attachments(id, &changes.attachments).await?;
            let final_state = self.draft_metadata(id).await?;
            ensure!(
                final_state.id == id
                    && final_state.is_draft
                    && final_state.conversation_id == current.conversation_id,
                "the message changed while Outlook saved attachments; reopen the draft"
            );
            return Ok(final_state);
        }
        Ok(current)
    }

    async fn file_attachments(&self, id: &str) -> Result<Vec<FileAttachment>> {
        let mut url = self.url(&["messages", id, "attachments"])?;
        url.query_pairs_mut().append_pair("$top", "100");
        let list: AttachmentList = Self::json(self.get(url)).await?;
        ensure!(
            list.next.is_none(),
            "the draft has more attachments than this update can verify"
        );
        let files: Vec<_> = list
            .value
            .into_iter()
            .filter(|file| !file.is_inline)
            .collect();
        ensure!(
            files
                .iter()
                .all(|file| valid_id(&file.id) && file.content_bytes.is_some()),
            "the Outlook draft has an attachment that cannot be verified"
        );
        Ok(files)
    }

    async fn replace_attachments(&self, id: &str, expected: &[Attachment]) -> Result<()> {
        let before = self.file_attachments(id).await?;
        let mut retained = std::collections::HashSet::new();
        for file in expected {
            if let Some(held) = before.iter().find(|held| held.matches(file)) {
                retained.insert(held.id.as_str());
            } else {
                Self::response(
                    self.http
                        .post(self.url(&["messages", id, "attachments"])?)
                        .bearer_auth(&self.access)
                        .header("Prefer", IMMUTABLE)
                        .json(&json!({"@odata.type":"#microsoft.graph.fileAttachment",
                        "name":file.filename, "contentType":file.mime_type,
                        "contentBytes":STANDARD.encode(&file.bytes)})),
                )
                .await?;
            }
        }
        for held in before
            .iter()
            .filter(|held| !retained.contains(held.id.as_str()))
        {
            Self::response(
                self.http
                    .delete(self.url(&["messages", id, "attachments", &held.id])?)
                    .bearer_auth(&self.access)
                    .header("Prefer", IMMUTABLE),
            )
            .await?;
        }
        let after = self.file_attachments(id).await?;
        ensure!(
            after.len() == expected.len()
                && expected
                    .iter()
                    .all(|file| after.iter().any(|held| held.matches(file))),
            "the reopened draft attachment bytes differ from the requested files"
        );
        Ok(())
    }
}

fn normalized_body(body: Option<&Body>) -> Option<String> {
    body.map(|body| body.text().replace("\r\n", "\n"))
}

fn recipients_match(actual: &[super::Recipient], expected: &Value) -> bool {
    let Some(expected) = expected.as_array() else {
        return false;
    };
    let mut actual = addresses(actual)
        .into_iter()
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    let mut expected = expected
        .iter()
        .filter_map(|recipient| recipient["emailAddress"]["address"].as_str())
        .map(str::to_ascii_lowercase)
        .collect::<Vec<_>>();
    actual.sort_unstable();
    expected.sort_unstable();
    actual == expected
}
