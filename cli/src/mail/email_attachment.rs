//! File the attachments of a saved message alongside its source document.
//!
//! Bytes the Project already holds under another name are linked, never filed
//! as a second document.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{ensure, Context, Result};
use model::document_pointers::DocumentPointer;
use model::documents::Evidence;
use uuid::Uuid;

use crate::remote::{DocumentClient, DocumentExecution};

use super::{ParsedEmlAttachment, ParsedEmlFile};

/// The documents one message's attachments resolve to.
#[derive(Default)]
pub(super) struct Filed {
    /// Every attachment's document, once each, in message order.
    pub documents: Vec<Uuid>,
    /// The documents this filing uploaded, with the pointers to commit.
    pub pointers: Vec<(String, DocumentPointer)>,
    /// How many attachments matched a document the Project already held.
    pub linked: usize,
}

impl Filed {
    fn record(&mut self, document: Uuid) {
        if !self.documents.contains(&document) {
            self.documents.push(document);
        }
    }

    pub(super) fn push(&mut self, slug: String, pointer: DocumentPointer) {
        self.record(pointer.current_version.asset_id);
        self.pointers.push((slug, pointer));
    }
}

pub(super) async fn upload_all(
    client: &DocumentClient,
    parsed: &ParsedEmlFile,
    source_slug: &str,
    checkout: Option<&Path>,
    kind: &str,
    mut provenance: serde_json::Value,
    evidence: &Evidence,
) -> Result<Filed> {
    if parsed.attachments.is_empty() {
        return Ok(Filed::default());
    }

    let (directory, source_name) = source_slug
        .rsplit_once('/')
        .context("a filed message slug must have a parent directory")?;
    let mut used = HashSet::from([source_name.to_ascii_lowercase()]);
    let mut untyped_used = used.clone();
    let inventory = client.list_documents().await?;
    provenance["attachment"] = serde_json::Value::Bool(true);
    let mut filed = Filed::default();
    let mut held: HashMap<String, Uuid> = HashMap::new();
    let received_on = parsed
        .occurred_at
        .parse::<chrono::DateTime<chrono::Utc>>()?
        .date_naive();
    for (index, attachment) in parsed.attachments.iter().enumerate() {
        let filename = dated_name(&attachment.filename, parsed.dated_at, &mut used);
        let slug = format!("{directory}/{filename}");

        let untyped = dated_name(untyped_name(attachment), parsed.dated_at, &mut untyped_used);
        let mut earlier = earlier_slugs(attachment, index, directory, parsed, received_on);
        earlier.push(format!("{directory}/{untyped}"));
        let digest = model::documents::sha256_hex(&attachment.bytes);
        let current = inventory
            .iter()
            .any(|row| row.slug.as_deref() == Some(slug.as_str()));
        let prior = inventory.iter().find(|row| {
            !current
                && row.sha256_hex == digest
                && row
                    .slug
                    .as_deref()
                    .is_some_and(|held| earlier.iter().any(|name| name == held))
        });
        if !current && prior.is_none() {
            let elsewhere = held.get(&digest).copied().or_else(|| {
                inventory
                    .iter()
                    .find(|row| row.slug.is_some() && row.sha256_hex == digest)
                    .map(|row| row.id)
            });
            if let Some(document) = elsewhere {
                filed.record(document);
                filed.linked += 1;
                continue;
            }
        }
        if let Some(existing) = prior {
            if let Some(root) = checkout {
                crate::remote::reslug_with_local(client, existing.id, &slug, root, false).await?;
            } else {
                client.reslug(existing.id, &slug, false).await?;
            }
        }

        let execution = DocumentExecution {
            evidence: Some(Evidence {
                attachment: Some(attachment.filename.clone()),
                ..evidence.clone()
            }),
            ..DocumentExecution::default()
        };
        let mut pointer = client
            .upload_bytes_with_details(
                &filename,
                &attachment.bytes,
                kind,
                None,
                None,
                Some(&attachment.content_type),
                Some(&slug),
                None,
                None,
                None,
                &execution,
                Some(provenance.clone()),
            )
            .await?;
        let revisions = client.list_revisions(&slug).await?;
        ensure!(
            pointer.current_version.sha256 == digest
                && revisions.revisions.first().is_some_and(|head| {
                    head.operative && head.asset_id == pointer.current_version.asset_id
                }),
            "the filed attachment does not resolve to its expected bytes at {slug}"
        );
        // An upload of bytes already filed here answers with the stored block.
        pointer
            .evidence
            .get_or_insert_with(Evidence::default)
            .attachment = Some(attachment.filename.clone());
        held.insert(digest, pointer.current_version.asset_id);
        filed.push(slug, pointer);
    }
    Ok(filed)
}

/// The filename an earlier filing used. An unnamed part was once filed as
/// `attachment.bin` whatever its media type.
fn untyped_name(attachment: &ParsedEmlAttachment) -> &str {
    let unnamed = attachment.filename
        == model::mail_attachments::unnamed_part_filename(&attachment.content_type);
    if unnamed {
        ""
    } else {
        &attachment.filename
    }
}

/// The other slugs an earlier filing may hold these bytes under.
fn earlier_slugs(
    attachment: &ParsedEmlAttachment,
    index: usize,
    directory: &str,
    parsed: &ParsedEmlFile,
    received_on: chrono::NaiveDate,
) -> Vec<String> {
    [attachment.filename.as_str(), untyped_name(attachment)]
        .into_iter()
        .flat_map(|name| {
            [
                format!("{directory}/{index}.{}", extension_or_bin(name)),
                model::mail_attachments::slug(
                    &model::mail_attachments::eml_provenance_id(&parsed.message_ref),
                    index,
                    name,
                    received_on,
                ),
            ]
        })
        .collect()
}

fn extension_or_bin(filename: &str) -> &str {
    Path::new(filename)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| !extension.is_empty())
        .unwrap_or("bin")
}

fn dated_name(filename: &str, date: chrono::NaiveDate, used: &mut HashSet<String>) -> String {
    let leaf = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim();
    let stem = Path::new(leaf)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let stem = stem
        .split_once('_')
        .filter(|(prefix, _)| chrono::NaiveDate::parse_from_str(prefix, "%Y.%m.%d").is_ok())
        .map_or(stem, |(_, stem)| stem);
    let name = rules::c004::name_slug(stem).unwrap_or_else(|| "attachment".to_owned());
    let extension = extension_or_bin(leaf);
    let prefix = format!("{}_{name}", date.format("%Y.%m.%d"));
    let mut candidate = format!("{prefix}.{extension}");
    let mut suffix = 2;
    while !used.insert(candidate.to_ascii_lowercase()) {
        candidate = format!("{prefix}-{suffix}.{extension}");
        suffix += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_date_and_normalized_names_distinguish_duplicate_attachments() {
        let date = chrono::NaiveDate::from_ymd_opt(2025, 10, 9).unwrap();
        let mut used = HashSet::from(["2025.10.09_message.eml".to_owned()]);
        for (name, expected) in [
            (
                "2020.01.01_sample-notebook.docx",
                "2025.10.09_sample-notebook.docx",
            ),
            ("sample_notebook.DOCX", "2025.10.09_sample-notebook-2.DOCX"),
            ("message.eml", "2025.10.09_message-2.eml"),
            ("", "2025.10.09_attachment.bin"),
        ] {
            assert_eq!(dated_name(name, date, &mut used), expected);
        }
    }

    /// The inbound door files an attachment by position. Filing the message
    /// gives that same document its dated name instead of a second copy.
    #[tokio::test]
    async fn an_attachment_the_inbound_door_filed_takes_its_dated_name() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let raw = b"From: pat@example.test\r\nDate: Thu, 09 Oct 2025 12:00:00 +0000\r\n\
                    Message-ID: <note@example.test>\r\nSubject: Note\r\nMIME-Version: 1.0\r\n\
                    Content-Type: text/plain\r\nContent-Disposition: attachment; filename=\"list.txt\"\r\n\
                    \r\nHello.\r\n";
        let parsed = super::super::parse_eml_for_filing(raw).unwrap();
        let bytes = &parsed.attachments[0].bytes;
        let (project, asset) = (uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2));
        let server = MockServer::start().await;
        let documents = format!("/app/api/projects/{project}/documents");
        Mock::given(method("GET"))
            .and(path(&documents))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                    "id": asset, "byte_size": bytes.len(), "filename": "list.txt",
                    "sha256_hex": model::documents::sha256_hex(bytes), "visibility": "internal",
                    "slug": "mail/ref/0.txt", "inserted_at": "2025-10-09T12:00:00Z"
                }])),
            )
            .mount(&server)
            .await;
        let dated = "mail/ref/2025.10.09_list.txt";
        Mock::given(method("PATCH"))
            .and(path(format!("{documents}/{asset}")))
            .and(body_partial_json(serde_json::json!({"slug": dated})))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"slug": dated})),
            )
            .expect(2)
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project);
        let checkout = tempfile::tempdir().unwrap();
        for root in [None, Some(checkout.path())] {
            let evidence = Evidence::default();
            let provenance = serde_json::json!({});
            let source = "mail/ref/2025.10.09_note.eml";
            let filed = upload_all(
                &client, &parsed, source, root, "exhibit", provenance, &evidence,
            );
            assert!(filed.await.is_err(), "no upload door is mounted");
        }
    }
}
