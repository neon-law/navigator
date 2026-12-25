//! The original message and its Project repository pointer.
use std::path::{Path, PathBuf};

use anyhow::{ensure, Context, Result};
use model::document_pointers::{DocumentPointer, MatterFolder};
use model::documents::Evidence;
use model::mail_attachments::{eml_directory_segment, eml_provenance_id};
use serde::{Deserialize, Serialize};

use crate::remote::{DocumentClient, DocumentExecution};

use super::ParsedEmlFile;

/// Gmail returns its thread ID outside of the RFC 5322 bytes. Key the local
/// receipt by content so renaming a saved copy cannot misattribute a thread.
pub(super) fn thread_receipt(path: &Path, digest: &str) -> PathBuf {
    path.with_file_name(format!(".{digest}.gmail-thread"))
}

/// The presence or absence of Gmail's verified SENT label for these bytes.
pub(super) fn direction_receipt(path: &Path, digest: &str) -> PathBuf {
    path.with_file_name(format!(".{digest}.gmail-direction"))
}

#[derive(Deserialize, Serialize)]
pub(super) struct GmailReceipt {
    pub mailbox: String,
    pub message_id: String,
    pub sent: bool,
    pub draft: bool,
}

impl GmailReceipt {
    pub(super) fn write(
        &self,
        path: &Path,
        digest: &str,
        save: impl Fn(&Path, &[u8]) -> Result<super::SavedMail>,
    ) -> Result<()> {
        let direction: &[u8] = if self.sent { b"outbound" } else { b"inbound" };
        save(&direction_receipt(path, digest), direction)?;
        save(&identity_receipt(path, digest), &serde_json::to_vec(self)?)?;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct GmailEvidence {
    pub identity: Option<GmailReceipt>,
    pub sent: Option<bool>,
}

pub(super) fn identity_receipt(path: &Path, digest: &str) -> PathBuf {
    path.with_file_name(format!(".{digest}.gmail-identity"))
}

pub(super) fn saved_gmail_evidence(path: &Path, bytes: &[u8]) -> Result<GmailEvidence> {
    let digest = model::documents::sha256_hex(bytes);
    match std::fs::read(identity_receipt(path, &digest)) {
        Ok(value) => {
            let receipt: GmailReceipt =
                serde_json::from_slice(&value).context("the saved Gmail receipt is invalid")?;
            ensure!(
                !receipt.draft,
                "drafts are not filed; wait until the lawyer sends the message"
            );
            ensure!(
                super::is_gmail_id(&receipt.message_id) && receipt.mailbox.contains('@'),
                "the saved Gmail receipt has an invalid identity"
            );
            return Ok(GmailEvidence {
                sent: Some(receipt.sent),
                identity: Some(receipt),
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("read the saved Gmail identity"),
    }
    let sent = match std::fs::read(direction_receipt(path, &digest)) {
        Ok(value) if value == b"outbound" => Some(true),
        Ok(value) if value == b"inbound" => Some(false),
        Ok(_) => anyhow::bail!("the saved Gmail direction receipt is invalid"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let sent = path.with_file_name(format!(".{digest}.gmail-sent"));
            match std::fs::read(sent) {
                Ok(value) if value == b"sent" => Some(true),
                Ok(_) => anyhow::bail!("the saved Gmail direction receipt is invalid"),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error).context("read the saved Gmail direction"),
            }
        }
        Err(error) => return Err(error).context("read the saved Gmail direction"),
    };
    Ok(GmailEvidence {
        sent,
        identity: None,
    })
}

pub(super) struct SourceFile<'a> {
    pub path: &'a Path,
    pub saved: bool,
    pub checkout: Option<&'a Path>,
    pub visibility: &'a str,
    pub thread_id: Option<&'a str>,
}

impl SourceFile<'_> {
    fn evidence(&self, parsed: &ParsedEmlFile, digest: &str) -> Result<Evidence> {
        let receipt = if self.thread_id.is_none() && self.saved {
            match std::fs::read_to_string(thread_receipt(self.path, digest)) {
                Ok(id) => Some(id),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error).context("read the saved Gmail thread ID"),
            }
        } else {
            None
        };
        let thread = self
            .thread_id
            .or(receipt.as_deref())
            .or(parsed.gmail_thread.as_deref());
        let source = match thread {
            Some(id) => {
                ensure!(
                    !id.is_empty()
                        && id.len() <= 128
                        && id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
                    "invalid Gmail thread ID"
                );
                format!("Gmail thread {id}")
            }
            None => parsed.source_ref.clone(),
        };
        Ok(Evidence {
            dated_at: Some(parsed.dated_at),
            source: Some(source),
            ..Evidence::default()
        })
    }

    pub(super) async fn upload(
        &self,
        client: &DocumentClient,
        parsed: &ParsedEmlFile,
        bytes: &[u8],
        kind: &str,
        provenance: serde_json::Value,
    ) -> Result<(String, DocumentPointer, Evidence)> {
        if let Some(pin) = self
            .checkout
            .and_then(crate::projects::manifest::read)
            .and_then(|manifest| manifest.version)
        {
            ensure!(
                crate::release::parse(&pin)? >= semver::Version::new(26, 12, 5),
                "this Project pins {pin}, which cannot read the Emails folder. File with the pinned Navigator release or update the Project pin first"
            );
        }
        let digest = model::documents::sha256_hex(bytes);
        let evidence = self.evidence(parsed, &digest)?;
        let filename = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .context("missing .eml filename")?;
        let dated = dated_filename(filename, parsed.dated_at);
        let slug_ref = eml_provenance_id(&parsed.message_ref);
        let directory = eml_directory_segment(&parsed.message_ref);
        let stored_name = format!("{slug_ref}.eml");
        let target = self
            .source_slug(client, &slug_ref, &directory, &dated, &stored_name, &digest)
            .await?;
        let mut pointer = client
            .upload_bytes_with_details(
                &stored_name,
                bytes,
                kind,
                Some(self.visibility),
                None,
                Some("message/rfc822"),
                Some(&target),
                None,
                None,
                None,
                &DocumentExecution {
                    evidence: Some(evidence.clone()),
                    ..DocumentExecution::default()
                },
                Some(provenance),
            )
            .await?;
        ensure!(pointer.current_version.sha256 == digest && pointer.visibility == self.visibility,
            "the returned mail revision differs in content or visibility; review the existing document");
        // The buffered door can deduplicate across slugs. Validate the
        // published name before recording it, even on a concurrent retry.
        let revisions = client.list_revisions(&target).await?;
        ensure!(
            revisions.revisions.first().is_some_and(
                |head| head.operative && head.asset_id == pointer.current_version.asset_id
            ),
            "the source slug does not resolve to the filed message; retry filing"
        );
        let folder = if Path::new(&target).starts_with(MatterFolder::Emails.as_str()) {
            MatterFolder::Emails.into()
        } else {
            pointer
                .folder
                .clone()
                .unwrap_or_else(|| MatterFolder::MailCorrespondence.into())
        };
        if pointer.folder.as_ref() != Some(&folder) {
            client
                .set_folder(pointer.current_version.asset_id, Some(folder.as_str()))
                .await?;
            pointer.folder = Some(folder);
        }
        Ok((target, pointer, evidence))
    }

    async fn source_slug(
        &self,
        client: &DocumentClient,
        slug_ref: &str,
        directory: &str,
        dated: &str,
        stored_name: &str,
        digest: &str,
    ) -> Result<String> {
        let legacy = format!("mail/{slug_ref}/");
        let emails = format!("{}/{directory}/", MatterFolder::Emails.as_str());
        // The filename is the provenance id. A folder that still uses that id
        // resolves to the same document.
        let prior = format!("{}/{slug_ref}/", MatterFolder::Emails.as_str());
        let in_message = |slug: &str| {
            slug.starts_with(&emails) || slug.starts_with(&prior) || slug.starts_with(&legacy)
        };
        // Reuse the filed asset so a Communication created on an earlier
        // filing continues to resolve to the same original bytes.
        let documents = client.list_documents().await?;
        ensure!(!documents.iter().any(|row| {
            row.filename.as_deref() == Some(stored_name)
                && row.slug.as_deref().is_some_and(in_message)
                && row.sha256_hex != digest
        }), "this message reference already has different original bytes; review the existing filing");
        let existing = documents
            .iter()
            .find(|row| row.sha256_hex == digest && row.filename.as_deref() == Some(stored_name));

        if let Some(row) = existing {
            let held = row
                .slug
                .as_deref()
                .context("filed message has no document slug")?;
            ensure!(in_message(held), "the same bytes and filename are already filed under a different document identity; review the existing filing");
            ensure!(row.visibility == self.visibility, "the filed message has different visibility; review the existing document before filing");
            if matches!(held.strip_prefix(&legacy), Some("source.eml" | "source")) {
                let slug = format!("{legacy}{dated}");
                if let Some(root) = self.checkout {
                    crate::remote::reslug_with_local(client, row.id, &slug, root, false).await?;
                } else {
                    client.reslug(row.id, &slug, false).await?;
                }
                return Ok(slug);
            }
            return Ok(held.to_owned());
        }
        Ok(format!("{emails}{dated}"))
    }
}

fn dated_filename(filename: &str, message_date: chrono::NaiveDate) -> String {
    if rules::c004::is_conventional_filename(filename) {
        return filename.to_owned();
    }
    let (date, name) = filename
        .split_once('_')
        .and_then(|(date, name)| {
            chrono::NaiveDate::parse_from_str(date, "%Y.%m.%d")
                .ok()
                .map(|date| (date, name))
        })
        .unwrap_or((message_date, filename));
    let stem = Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(name);
    let slug = rules::c004::name_slug(stem).unwrap_or_else(|| "message".into());
    format!("{}_{slug}.eml", date.format("%Y.%m.%d"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn a_refiled_message_keeps_its_document_identity() {
        let server = MockServer::start().await;
        let project = uuid::Uuid::now_v7();
        let asset = uuid::Uuid::now_v7();
        let old = "mail/ref/source.eml";
        let dated = "mail/ref/2025.10.09_saved.eml";
        let row = |slug: &str| {
            json!({
                "id": asset, "byte_size": 5, "sha256_hex": "digest", "filename": "ref.eml",
                "visibility": "internal", "slug": slug, "inserted_at": "2025-10-09T00:00:00Z"
            })
        };
        let list = format!("/app/api/projects/{project}/documents");
        Mock::given(method("GET"))
            .and(path(&list))
            .respond_with(ResponseTemplate::new(200).set_body_json([row(old)]))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(&list))
            .respond_with(ResponseTemplate::new(200).set_body_json([row(dated)]))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("{list}/{asset}")))
            .and(wiremock::matchers::body_partial_json(
                json!({"slug":dated,"reslug":true}),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"slug":dated})))
            .expect(2)
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project);
        let source = SourceFile {
            path: Path::new("saved.eml"),
            saved: true,
            checkout: None,
            visibility: "internal",
            thread_id: None,
        };
        // A checkout whose documents folder is a link stops before the rename.
        let checkout = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink("elsewhere", checkout.path().join("blobs")).unwrap();
        let checked_out = SourceFile {
            path: source.path,
            saved: true,
            checkout: Some(checkout.path()),
            visibility: source.visibility,
            thread_id: None,
        };
        assert!(checked_out
            .source_slug(
                &client,
                "ref",
                "ref",
                "2025.10.09_saved.eml",
                "ref.eml",
                "digest"
            )
            .await
            .is_err());
        for filename in ["2025.10.09_saved.eml", "2025.10.09_renamed.eml"] {
            assert_eq!(
                source
                    .source_slug(&client, "ref", "ref", filename, "ref.eml", "digest")
                    .await
                    .unwrap(),
                dated
            );
        }
        let client_visible = SourceFile {
            visibility: "client",
            ..source
        };
        assert!(client_visible
            .source_slug(&client, "ref", "ref", "saved.eml", "ref.eml", "digest")
            .await
            .is_err());
    }

    /// A message filed before the Emails folder keeps its slug, and only a
    /// document no folder holds yet is given one.
    #[tokio::test]
    async fn a_message_under_an_earlier_slug_keeps_the_folder_it_has() {
        const RAW: &[u8] = b"From: sender@example.test\r\nTo: owner@example.test\r\nSubject: Example\r\nDate: Thu, 09 Oct 2025 00:03:00 +0100\r\nMessage-ID: <synthetic@example.test>\r\n\r\nExample\r\n";
        let parsed = super::super::parse_eml_for_filing(RAW).unwrap();
        let slug_ref = eml_provenance_id(&parsed.message_ref);
        let slug = format!("mail/{slug_ref}/2025.10.09_example.eml");
        let digest = model::documents::sha256_hex(RAW);
        let asset = uuid::Uuid::now_v7();
        for (held, folder_edits) in [(None, 1), (Some("Motions"), 0)] {
            let server = MockServer::start().await;
            let project = uuid::Uuid::now_v7();
            let list = format!("/app/api/projects/{project}/documents");
            let version = json!({
                "asset_id": asset, "version": 1, "created_at": "2025-10-09T00:00:00Z",
                "sha256": digest, "size_bytes": RAW.len()
            });
            let mut revision = version.clone();
            revision["filename"] = json!("2025.10.09_example.eml");
            revision["operative"] = json!(true);
            let row = json!([{
                "id": asset, "byte_size": RAW.len(), "sha256_hex": digest,
                "filename": format!("{slug_ref}.eml"), "visibility": "internal", "slug": slug,
                "inserted_at": "2025-10-09T00:00:00Z"
            }]);
            let pointer = json!({
                "kind": "letter", "visibility": "internal", "current_version": version,
                "folder": held
            });
            let revisions = json!({"kind": "letter", "revisions": [revision]});
            let answer = crate::projects::test_login::answer;
            answer(&server, "GET", &format!("{list}/revisions"), 200, revisions).await;
            answer(&server, "GET", &list, 200, row).await;
            answer(&server, "POST", &list, 201, pointer).await;
            answer(&server, "PATCH", &format!("{list}/{asset}"), 200, json!({})).await;
            let source = SourceFile {
                path: Path::new("2025.10.09_example.eml"),
                saved: true,
                checkout: None,
                visibility: "internal",
                thread_id: None,
            };
            let client = DocumentClient::for_check_tests(server.uri(), project);
            let (filed, pointer, _) = source
                .upload(&client, &parsed, RAW, "letter", json!({}))
                .await
                .unwrap();
            assert_eq!(filed, slug);
            let folder = held.unwrap_or(MatterFolder::MailCorrespondence.as_str());
            assert_eq!(pointer.folder.as_ref().unwrap().as_str(), folder);
            let requests = server.received_requests().await.unwrap();
            let edits = requests.iter().filter(|r| r.method.as_str() == "PATCH");
            assert_eq!(edits.count(), folder_edits);
        }
    }

    #[tokio::test]
    async fn a_new_message_whose_host_git_would_hide_files_under_a_trackable_folder() {
        let server = MockServer::start().await;
        let project = uuid::Uuid::now_v7();
        let list = format!("/app/api/projects/{project}/documents");
        Mock::given(method("GET"))
            .and(path(&list))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project);
        let source = SourceFile {
            path: Path::new("saved.eml"),
            saved: true,
            checkout: None,
            visibility: "internal",
            thread_id: None,
        };
        let message_ref = "server.root.local";
        let slug_ref = model::mail_attachments::eml_provenance_id(message_ref);
        let directory = model::mail_attachments::eml_directory_segment(message_ref);
        let slug = source
            .source_slug(
                &client,
                &slug_ref,
                &directory,
                "2026.01.02_notice.eml",
                &format!("{slug_ref}.eml"),
                "digest",
            )
            .await
            .unwrap();
        assert_eq!(slug, format!("Emails/{directory}/2026.01.02_notice.eml"));
        assert!(!directory.to_ascii_lowercase().ends_with(".local"));
    }

    #[tokio::test]
    async fn a_refile_keeps_the_folder_the_provenance_id_already_uses() {
        let server = MockServer::start().await;
        let project = uuid::Uuid::now_v7();
        let asset = uuid::Uuid::now_v7();
        let message_ref = "server.root.local";
        let slug_ref = model::mail_attachments::eml_provenance_id(message_ref);
        let held = format!("Emails/{slug_ref}/2026.01.02_notice.eml");
        let list = format!("/app/api/projects/{project}/documents");
        Mock::given(method("GET"))
            .and(path(&list))
            .respond_with(ResponseTemplate::new(200).set_body_json([json!({
                "id": asset,
                "byte_size": 5,
                "sha256_hex": "digest",
                "filename": format!("{slug_ref}.eml"),
                "visibility": "internal",
                "slug": held,
                "inserted_at": "2026-01-02T00:00:00Z"
            })]))
            .mount(&server)
            .await;
        let client = DocumentClient::for_check_tests(server.uri(), project);
        let source = SourceFile {
            path: Path::new("saved.eml"),
            saved: true,
            checkout: None,
            visibility: "internal",
            thread_id: None,
        };
        let found = source
            .source_slug(
                &client,
                &slug_ref,
                &model::mail_attachments::eml_directory_segment(message_ref),
                "2026.01.02_notice.eml",
                &format!("{slug_ref}.eml"),
                "digest",
            )
            .await
            .unwrap();
        assert_eq!(found, held);
    }

    #[test]
    fn every_unanchored_scaffold_ignore_suffix_gets_a_trackable_folder() {
        for line in crate::projects::repository::ROOT_GITIGNORE.lines() {
            let Some(suffix) = line.strip_prefix("*.") else {
                continue;
            };
            let segment = model::mail_attachments::eml_directory_segment(&format!("host.{suffix}"));
            assert!(
                !segment
                    .to_ascii_lowercase()
                    .ends_with(&format!(".{suffix}")),
                "{line} -> {segment}"
            );
            let upper = model::mail_attachments::eml_directory_segment(&format!(
                "host.{}",
                suffix.to_ascii_uppercase()
            ));
            assert!(
                !upper.to_ascii_lowercase().ends_with(&format!(".{suffix}")),
                "{line} -> {upper}"
            );
        }
    }
}

#[cfg(test)]
mod direction_tests {
    use super::*;

    #[test]
    fn saved_gmail_drafts_remain_unfileable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("draft.eml");
        let bytes = b"synthetic original";
        let digest = model::documents::sha256_hex(bytes);
        let receipt = GmailReceipt {
            mailbox: "lawyer@example.test".into(),
            message_id: "message-01".into(),
            sent: false,
            draft: true,
        };
        std::fs::write(
            identity_receipt(&path, &digest),
            serde_json::to_vec(&receipt).unwrap(),
        )
        .unwrap();
        assert!(matches!(
            saved_gmail_evidence(&path, bytes),
            Err(error) if error.to_string().contains("drafts are not filed")
        ));
        assert_eq!(
            saved_gmail_evidence(&path, b"another original")
                .unwrap()
                .sent,
            None
        );
    }

    #[test]
    fn a_saved_message_preserves_both_gmail_directions_and_allows_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.eml");
        let bytes = b"synthetic original";
        let digest = model::documents::sha256_hex(bytes);
        assert_eq!(saved_gmail_evidence(&path, bytes).unwrap().sent, None);
        let receipt = direction_receipt(&path, &digest);
        std::fs::write(&receipt, b"inbound").unwrap();
        assert_eq!(
            saved_gmail_evidence(&path, bytes).unwrap().sent,
            Some(false)
        );
        std::fs::write(&receipt, b"outbound").unwrap();
        assert_eq!(saved_gmail_evidence(&path, bytes).unwrap().sent, Some(true));
        assert_eq!(
            saved_gmail_evidence(&path, b"another original")
                .unwrap()
                .sent,
            None
        );
    }

    #[test]
    fn legacy_sent_markers_count_and_unreadable_or_invalid_receipts_refuse() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("example.eml");
        let bytes = b"synthetic original";
        let digest = model::documents::sha256_hex(bytes);
        let legacy = path.with_file_name(format!(".{digest}.gmail-sent"));
        std::fs::write(&legacy, b"sent").unwrap();
        assert_eq!(saved_gmail_evidence(&path, bytes).unwrap().sent, Some(true));
        std::fs::write(&legacy, b"maybe").unwrap();
        let invalid = |path: &Path| {
            saved_gmail_evidence(path, bytes)
                .err()
                .map(|error| format!("{error:#}"))
                .unwrap_or_default()
        };
        assert!(invalid(&path).contains("direction receipt is invalid"));
        std::fs::remove_file(&legacy).unwrap();
        std::fs::create_dir(&legacy).unwrap();
        assert!(invalid(&path).contains("read the saved Gmail direction"));

        let direction = direction_receipt(&path, &digest);
        std::fs::write(&direction, b"sideways").unwrap();
        assert!(invalid(&path).contains("direction receipt is invalid"));
        std::fs::remove_file(&direction).unwrap();
        std::fs::create_dir(&direction).unwrap();
        assert!(invalid(&path).contains("read the saved Gmail direction"));

        let identity = identity_receipt(&path, &digest);
        std::fs::write(&identity, b"{not json").unwrap();
        assert!(invalid(&path).contains("saved Gmail receipt is invalid"));
        let receipt = GmailReceipt {
            mailbox: "no-at-sign".into(),
            message_id: "message-01".into(),
            sent: true,
            draft: false,
        };
        std::fs::write(&identity, serde_json::to_vec(&receipt).unwrap()).unwrap();
        assert!(invalid(&path).contains("invalid identity"));
        std::fs::remove_file(&identity).unwrap();
        std::fs::create_dir(&identity).unwrap();
        assert!(invalid(&path).contains("read the saved Gmail identity"));
    }

    #[test]
    fn a_saved_receipt_that_cannot_be_read_stops_the_filing() {
        let dir = tempfile::tempdir().unwrap();
        let raw = b"From: pat@example.test\r\nDate: Thu, 09 Oct 2025 12:00:00 +0000\r\n\
                    Message-ID: <note@example.test>\r\nSubject: Note\r\n\r\nHello.\r\n";
        let parsed = super::super::parse_eml_for_filing(raw).unwrap();
        let path = dir.path().join("note.eml");
        std::fs::create_dir(thread_receipt(&path, "digest")).unwrap();
        let source = SourceFile {
            path: &path,
            saved: true,
            checkout: None,
            visibility: "internal",
            thread_id: None,
        };
        let error = source.evidence(&parsed, "digest").err().unwrap();
        assert_eq!(error.to_string(), "read the saved Gmail thread ID");
        let date = parsed.dated_at;
        let kept = "2025.10.09_note.eml";
        assert_eq!(dated_filename(kept, date), kept);
        assert_eq!(dated_filename("!!!.eml", date), "2025.10.09_message.eml");
    }
}
