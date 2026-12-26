use super::*;
use mail_parser::MessageParser;

/// Gmail only permits the DRAFT label on an unsent message. Keep Project and
/// attachment provenance in the local CLI state, never in outgoing mail headers.
#[derive(Default, Deserialize, Serialize)]
pub(super) struct DraftProvenance {
    pub(super) project: Option<String>,
    pub(super) notations: Vec<NotationProvenance>,
}

#[derive(Deserialize, Serialize)]
pub(super) struct NotationProvenance {
    pub(super) source: String,
    pub(super) commit: String,
    pub(super) sha256: String,
}

pub(super) fn receipt_path(account: &str, id: &str) -> PathBuf {
    let identity = format!("{}\n{id}", account.to_ascii_lowercase());
    super::setup_path()
        .with_extension("mail-drafts")
        .join(model::documents::sha256_hex(identity.as_bytes()))
}

pub(super) fn receipt(account: &str, id: &str) -> Result<DraftProvenance> {
    let path = receipt_path(account, id);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).context("parse draft provenance"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(DraftProvenance::default())
        }
        Err(error) => Err(error).context("read draft provenance"),
    }
}

pub(super) fn write_receipt(account: &str, id: &str, receipt: &DraftProvenance) -> Result<()> {
    if receipt.project.is_none() && receipt.notations.is_empty() {
        return Ok(());
    }
    let path = receipt_path(account, id);
    let parent = path
        .parent()
        .context("draft provenance needs a directory")?;
    std::fs::create_dir_all(parent).context("create draft provenance directory")?;
    let mut file = tempfile::NamedTempFile::new_in(parent).context("create draft provenance")?;
    serde_json::to_writer(file.as_file_mut(), receipt).context("write draft provenance")?;
    file.as_file_mut()
        .sync_all()
        .context("sync draft provenance")?;
    file.persist(path).context("save draft provenance")?;
    Ok(())
}

fn git_output(directory: &Path, arguments: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(arguments)
        .output()
        .context("read the draft source's Git repository")?;
    anyhow::ensure!(
        output.status.success(),
        "draft source is outside a Git checkout"
    );
    Ok(String::from_utf8(output.stdout)?.trim_end().to_owned())
}

pub(super) fn allowed_path(
    path: &Path,
    checkout: Option<&Path>,
    scratch: &Path,
) -> Result<PathBuf> {
    let resolved = path
        .canonicalize()
        .with_context(|| format!("resolve {}", path.display()))?;
    anyhow::ensure!(
        checkout.is_some_and(|root| resolved.starts_with(root)) || resolved.starts_with(scratch),
        "attachment {} is outside the repository and session scratch directory",
        path.display()
    );
    Ok(resolved)
}

pub(super) fn prepare_paths(
    paths: Vec<PathBuf>,
    notations: &[PathBuf],
) -> Result<(
    Vec<PathBuf>,
    Vec<NotationProvenance>,
    Option<tempfile::TempDir>,
)> {
    if paths.is_empty() && notations.is_empty() {
        return Ok((paths, Vec::new(), None));
    }
    let here = std::env::current_dir()?;
    let checkout = git_output(&here, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(PathBuf::from)
        .map(|path| path.canonicalize())
        .transpose()?;
    let scratch = std::env::temp_dir().canonicalize()?;
    let paths = paths
        .iter()
        .map(|path| allowed_path(path, checkout.as_deref(), &scratch))
        .collect::<Result<Vec<_>>>()?;
    if notations.is_empty() {
        return Ok((paths, Vec::new(), None));
    }
    let root = checkout
        .as_deref()
        .context("--attach-notation requires a Git checkout")?;
    let tmp = tempfile::tempdir_in(&scratch)?;
    let mut attached = paths;
    let mut provenance = Vec::new();
    for (index, path) in notations.iter().enumerate() {
        let source = allowed_path(path, Some(root), &scratch)?;
        let commit = git_output(root, &["rev-parse", "HEAD"])?;
        let stem = path.file_stem().context("notation file needs a name")?;
        let directory = tmp.path().join(index.to_string());
        std::fs::create_dir(&directory)?;
        let output = directory.join(stem).with_extension("pdf");
        anyhow::ensure!(
            crate::notation_render::run_render(&source, &output, &[], "pdf", false, false)
                == ExitCode::SUCCESS,
            "cannot render notation {}",
            path.display()
        );
        let digest = model::documents::sha256_hex(&std::fs::read(&output)?);
        let source_name = source.strip_prefix(root).unwrap_or(&source);
        provenance.push(NotationProvenance {
            source: source_name.display().to_string(),
            commit,
            sha256: digest,
        });
        attached.push(output);
    }
    Ok((attached, provenance, Some(tmp)))
}

#[derive(Deserialize)]
pub(super) struct RawDraft {
    pub(super) id: String,
    pub(super) message: RawGmailMessage,
}

pub(super) async fn read(gmail: &GmailClient, id: &str) -> Result<RawDraft> {
    anyhow::ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "pass a Gmail API draft ID"
    );
    let draft: RawDraft = gmail
        .call(Operation::ReadDraft, Some(id), &[("format", "raw")], None)
        .await
        .with_context(|| format!("read unsent Gmail draft {id}"))?;
    anyhow::ensure!(
        draft.id == id && draft.message.label_ids.as_slice() == ["DRAFT"],
        "Gmail did not return the requested unsent draft"
    );
    Ok(draft)
}

pub(super) fn raw(draft: &RawDraft) -> Result<Vec<u8>> {
    decode_gmail_raw(
        draft
            .message
            .raw
            .as_deref()
            .context("Gmail draft has no raw MIME")?,
    )
}

pub(super) fn project_copy(id: &str, raw: &[u8]) -> Result<Option<PathBuf>> {
    let checkout = Path::new(".");
    if current_project_context().0.is_none() {
        return Ok(None);
    }
    let path = write_project_copy(checkout, id, raw).with_context(|| {
        format!("Gmail draft {id} was saved unsent, but its Project copy failed")
    })?;
    Ok(Some(path))
}

fn write_project_copy(checkout: &Path, id: &str, raw: &[u8]) -> Result<PathBuf> {
    let message = MessageParser::default()
        .parse(raw)
        .context("read the unsent draft MIME")?;
    let date = chrono::Local::now().format("%Y.%m.%d").to_string();
    let name = conventional_mail_name(&date, message.subject().unwrap_or("Draft"));
    let digest = model::documents::sha256_hex(&[id.as_bytes(), b"\0", raw].concat());
    let stem = name.trim_end_matches(".eml");
    let path = checkout
        .join(MAIL_DIRECTORY)
        .join(format!("{stem}_draft-{}.eml", &digest[..12]));
    ensure_project_mail_path(checkout, &path)?;
    write_saved_mail(&path, &[b"X-Unsent: 1\r\n", raw].concat())?;
    Ok(path)
}

fn replacement_headers(request: &DraftRequest) -> Result<Vec<(&'static str, String)>> {
    let mut headers = Vec::new();
    for (name, values) in [
        ("To", &request.to),
        ("Cc", &request.cc),
        ("Bcc", &request.bcc),
    ] {
        if !values.is_empty() {
            let value = address_list(values, name)?;
            anyhow::ensure!(!value.is_empty(), "{name} requires an address");
            headers.push((name, value));
        }
    }
    if let Some(sender) = &request.sender {
        headers.push(("From", safe_header(sender, "sender")?.to_owned()));
    }
    if let Some(subject) = &request.subject {
        let value = safe_header(subject, "subject")?;
        anyhow::ensure!(!value.is_empty(), "subject is required");
        headers.push((
            "Subject",
            if value.is_ascii() {
                value.to_owned()
            } else {
                encoded_word(value)
            },
        ));
    }
    Ok(headers)
}

fn append_line(bytes: &mut Vec<u8>, line: &[u8]) {
    bytes.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        bytes.extend_from_slice(b"\r\n");
    }
}

fn copy_root_headers(
    raw: &[u8],
    header_end: usize,
    replaced: &[(&str, String)],
    replace_entity: bool,
) -> Vec<u8> {
    let mut result = Vec::new();
    let mut omit = false;
    for line in raw[..header_end].split_inclusive(|byte| *byte == b'\n') {
        if line == b"\r\n" || line == b"\n" {
            break;
        }
        if !line.starts_with(b" ") && !line.starts_with(b"\t") {
            let name_end = line
                .iter()
                .position(|byte| *byte == b':')
                .unwrap_or(line.len());
            let name = &line[..name_end];
            omit = replaced
                .iter()
                .any(|(header, _)| name.eq_ignore_ascii_case(header.as_bytes()))
                || (replace_entity
                    && (name
                        .get(..8)
                        .is_some_and(|head| head.eq_ignore_ascii_case(b"content-"))
                        || name.eq_ignore_ascii_case(b"mime-version")));
        }
        if !omit {
            append_line(&mut result, line);
        }
    }
    for (name, value) in replaced {
        append_line(&mut result, format!("{name}: {value}").as_bytes());
    }
    result
}

pub(super) async fn update(
    gmail: &GmailClient,
    account: &str,
    request: &DraftRequest,
    body: Option<SignedDraftBody>,
    html: Option<&str>,
    replacements: &[Attachment],
) -> Result<SavedDraft> {
    let id = request
        .draft_id
        .as_deref()
        .context("draft update requires an ID")?;
    let headers = replacement_headers(request)?;
    let draft = read(gmail, id).await?;
    if let Some(thread) = &request.thread {
        anyhow::ensure!(
            draft.message.thread_id.as_ref() == Some(thread),
            "the draft is in a different Gmail thread"
        );
    }
    let quoted = if let Some(thread) = request.thread.as_deref().filter(|_| body.is_some()) {
        let (project, contact) = current_project_context();
        let original =
            read_project_thread(gmail, thread, project.as_deref(), contact.as_deref()).await?;
        quoted_history(latest_reply_message(&original)?)
    } else {
        None
    };
    let raw = raw(&draft)?;
    let message = MessageParser::default()
        .parse(&raw)
        .context("parse existing draft MIME")?;
    let replace_entity = body.is_some() || !replacements.is_empty();
    let mut result = copy_root_headers(
        &raw,
        message.root_part().offset_body() as usize,
        &headers,
        replace_entity,
    );
    let count = if replace_entity {
        let existing_text = message.body_text(0).unwrap_or_default();
        let existing_html = message.body_html(0);
        let (text, html) = body.as_ref().map_or_else(
            || {
                (
                    existing_text.into_owned(),
                    existing_html.map(std::borrow::Cow::into_owned),
                )
            },
            |body| {
                with_history(
                    body,
                    html,
                    quoted.as_ref(),
                    !matches!(request.signature, ResolvedSignature::Omit),
                )
            },
        );
        let entity = body_entity(&text, html.as_deref())?;
        let retained: Vec<&[u8]> = if replacements.is_empty() {
            message.attachments().map(|part| part.raw()).collect()
        } else {
            Vec::new()
        };
        result.extend_from_slice(b"MIME-Version: 1.0\r\n");
        result.extend_from_slice(&super::attachment_entity(&entity, replacements, &retained)?);
        retained.len() + replacements.len()
    } else {
        result.extend_from_slice(b"\r\n");
        result.extend_from_slice(message.root_part().raw_body());
        message.attachments().len()
    };
    anyhow::ensure!(
        (result.len() as u64) <= MAX_MESSAGE_BYTES,
        "the updated draft exceeds Gmail's message limit"
    );
    let saved = gmail
        .save_draft_bytes(Some(&draft.id), draft.message.thread_id.as_deref(), &result)
        .await?;
    let local_copy = project_copy(&saved.id, &result)?;
    Ok(SavedDraft {
        id: saved.id,
        local_copy,
        account: account.to_owned(),
        attachments: count,
        signature_source: if body.is_some() {
            request.signature.provenance().to_owned()
        } else {
            "signature: source=existing".to_owned()
        },
    })
}

#[derive(Serialize)]
pub(super) struct DraftSummary {
    draft_id: String,
    thread_id: Option<String>,
    to: Vec<String>,
    cc: Vec<String>,
    subject: Option<String>,
    updated_at: Option<chrono::DateTime<chrono::Utc>>,
    attachments: Vec<DraftAttachment>,
    project: Option<String>,
}

#[derive(Serialize)]
struct DraftAttachment {
    name: Option<String>,
    bytes: usize,
}

fn summary(draft: RawDraft, provenance: DraftProvenance) -> Result<DraftSummary> {
    let raw = raw(&draft)?;
    let message = MessageParser::default()
        .parse(&raw)
        .context("parse Gmail draft MIME")?;
    let recipients = |part: Option<mail_parser::AddressList<'_>>| {
        part.into_iter()
            .flat_map(|list| list.mailboxes())
            .filter_map(|address| address.address().map(str::to_owned))
            .collect()
    };
    let to: Vec<String> = recipients(message.to());
    let cc: Vec<String> = recipients(message.cc());
    let attachments = message
        .attachments()
        .map(|part| DraftAttachment {
            name: part.attachment_name().map(str::to_owned),
            bytes: part.decoded_len(),
        })
        .collect();
    let project = provenance.project.or_else(|| {
        let (project, contact) = current_project_context();
        let contact = contact?;
        to.iter()
            .chain(&cc)
            .any(|address| address.eq_ignore_ascii_case(&contact))
            .then_some(project)
            .flatten()
    });
    let updated_at = draft
        .message
        .internal_date
        .as_deref()
        .map(|value| {
            let millis = value.parse().context("parse Gmail draft timestamp")?;
            chrono::DateTime::from_timestamp_millis(millis)
                .context("Gmail draft timestamp is out of range")
        })
        .transpose()?;
    Ok(DraftSummary {
        draft_id: draft.id,
        thread_id: draft.message.thread_id,
        to,
        cc,
        subject: message.subject().map(str::to_owned),
        updated_at,
        attachments,
        project,
    })
}

pub(super) async fn list(gmail: &GmailClient, project: Option<&str>) -> Result<Vec<DraftSummary>> {
    let account = gmail.profile().await?.email_address;
    let mut page_token: Option<String> = None;
    let mut seen_pages = HashSet::new();
    let mut seen_drafts = HashSet::new();
    let mut results = Vec::new();
    loop {
        let mut parameters = vec![("maxResults", "100")];
        if let Some(token) = &page_token {
            parameters.push(("pageToken", token.as_str()));
        }
        let page: DraftSearch = gmail
            .call(Operation::SearchDrafts, None, &parameters, None)
            .await?;
        for item in page.drafts {
            if !seen_drafts.insert(item.id.clone()) {
                continue;
            }
            let provenance = receipt(&account, &item.id)?;
            let draft = match read(gmail, &item.id).await {
                Ok(draft) => draft,
                Err(error) if GmailResponseStatus::not_found(&error) => continue,
                Err(error) => return Err(error),
            };
            let row = summary(draft, provenance)?;
            if project.is_none_or(|code| row.project.as_deref() == Some(code)) {
                results.push(row);
            }
        }
        let Some(token) = page.next_page_token else {
            break;
        };
        anyhow::ensure!(
            seen_pages.insert(token.clone()),
            "Gmail repeated a draft listing page"
        );
        page_token = Some(token);
    }
    results.sort_unstable_by(|a, b| {
        b.updated_at
            .cmp(&a.updated_at)
            .then(a.draft_id.cmp(&b.draft_id))
    });
    Ok(results)
}

pub(super) async fn delete(gmail: &GmailClient, id: &str, dry_run: bool) -> Result<()> {
    let draft = read(gmail, id).await?;
    if dry_run {
        println!("Would delete unsent Gmail draft {}", draft.id);
        return Ok(());
    }
    let response = gmail
        .send_request(Operation::DeleteDraft, Some(&draft.id), &[], None)
        .await?;
    if !response.status().is_success() {
        return Err(GmailResponseStatus(response.status()).into());
    }
    println!("Deleted unsent Gmail draft {}", draft.id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attachments_are_scoped_to_the_checkout_and_session_scratch() {
        let tmp = tempfile::tempdir().unwrap();
        let canonical = tmp.path().canonicalize().unwrap();
        let checkout = canonical.join("checkout");
        let scratch = canonical.join("scratch");
        std::fs::create_dir(&checkout).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        let outside = tmp.path().join("outside.pdf");
        let inside = scratch.join("inside.pdf");
        let escaped = checkout.join("link.pdf");
        std::fs::write(&outside, b"outside").unwrap();
        std::fs::write(&inside, b"inside").unwrap();
        std::os::unix::fs::symlink(&outside, &escaped).unwrap();

        assert!(allowed_path(&inside, Some(&checkout), &scratch).is_ok());
        for forbidden in [&outside, &escaped] {
            let error = allowed_path(forbidden, Some(&checkout), &scratch).unwrap_err();
            assert!(error.to_string().contains(&forbidden.display().to_string()));
        }
    }

    #[test]
    fn attached_notation_uses_the_standard_pdf_renderer_and_reports_its_digest() {
        let temporary = tempfile::tempdir().unwrap();
        let notation = temporary.path().join("sample-declaration.md");
        std::fs::write(&notation, "# Sample declaration\n\nA synthetic fixture.\n").unwrap();
        let direct = temporary.path().join("direct.pdf");
        assert_eq!(
            crate::notation_render::run_render(&notation, &direct, &[], "pdf", false, false),
            ExitCode::SUCCESS
        );
        let (paths, provenance, _staging) = prepare_paths(vec![], &[notation]).unwrap();
        assert_eq!(paths[0].file_name().unwrap(), "sample-declaration.pdf");
        let bytes = std::fs::read(&paths[0]).unwrap();
        assert_eq!(bytes, std::fs::read(direct).unwrap());
        assert_eq!(provenance[0].sha256, model::documents::sha256_hex(&bytes));
        assert!(!provenance[0].commit.is_empty());

        // A letter names its Firm, which a notation outside a Project cannot.
        let letter = temporary.path().join("sample-letter.md");
        std::fs::write(&letter, "---\nkind: letter\n---\n\nSynthetic.\n").unwrap();
        let error = prepare_paths(vec![], &[letter]).err().unwrap();
        assert!(error.to_string().contains("cannot render notation"));
    }

    /// A replaced header goes with its folded lines, and the other headers
    /// keep theirs.
    #[test]
    fn a_replaced_header_takes_its_folded_lines_with_it() {
        let raw = b"Subject: Old\r\n subject\r\nX-Note: One\r\n two\r\n\r\nBody";
        let headers = copy_root_headers(raw, raw.len(), &[("Subject", "New".into())], false);
        assert_eq!(
            String::from_utf8(headers).unwrap(),
            "X-Note: One\r\n two\r\nSubject: New\r\n"
        );
    }
}

#[cfg(test)]
mod project_copy_tests {
    use super::*;

    #[test]
    fn private_project_draft_copy_is_idempotent_and_cannot_be_filed() {
        let checkout = tempfile::tempdir().unwrap();
        let root = checkout.path();
        assert!(std::process::Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(root)
            .status()
            .unwrap()
            .success());
        let raw = b"From: lawyer@example.test\r\nDate: Fri, 30 Oct 2026 14:03:00 +0000\r\nSubject: Follow-up\r\n\r\nDraft.";
        assert!(write_project_copy(root, "draft-01", raw).is_err());
        std::fs::write(root.join(".gitignore"), "/mail/\n").unwrap();

        let path = write_project_copy(root, "draft-01", raw).unwrap();
        assert_eq!(write_project_copy(root, "draft-01", raw).unwrap(), path);
        assert_eq!(path.parent().unwrap(), root.join("mail"));
        assert!(parse_eml_for_filing(raw).is_some());
        let saved = std::fs::read(path).unwrap();
        assert!(saved.starts_with(b"X-Unsent: 1\r\n"));
        assert!(parse_eml_for_filing(&saved).is_none());
    }
}

#[cfg(test)]
mod listing_tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param, query_param_is_missing};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    async fn answer(server: &MockServer, route: &str, status: u16, body: serde_json::Value) {
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(server)
            .await;
    }

    fn draft(id: &str, millis: &str) -> serde_json::Value {
        let mime = format!(
            "To: client@example.test\r\nSubject: Draft {id}\r\n\r\nUnsent body for {id}.\r\n"
        );
        json!({"id": id, "message": {
            "id": format!("message-{id}"), "threadId": "thread-1", "labelIds": ["DRAFT"],
            "internalDate": millis,
            "raw": base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mime)
        }})
    }

    fn listed(ids: &[&str]) -> Vec<serde_json::Value> {
        ids.iter()
            .map(|id| json!({"id": id, "message": {"threadId": "thread-1"}}))
            .collect()
    }

    async fn mailbox(second_page: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        answer(
            &server,
            "/users/me/profile",
            200,
            json!({"emailAddress": "lawyer@example.test"}),
        )
        .await;
        Mock::given(method("GET"))
            .and(path("/users/me/drafts"))
            .and(query_param_is_missing("pageToken"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "drafts": listed(&["draft-a", "draft-gone"]), "nextPageToken": "page-2"
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/users/me/drafts"))
            .and(query_param("pageToken", "page-2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(second_page))
            .mount(&server)
            .await;
        answer(
            &server,
            "/users/me/drafts/draft-a",
            200,
            draft("draft-a", "1000"),
        )
        .await;
        answer(
            &server,
            "/users/me/drafts/draft-b",
            200,
            draft("draft-b", "2000"),
        )
        .await;
        answer(&server, "/users/me/drafts/draft-gone", 404, json!({})).await;
        server
    }

    fn gmail(server: &MockServer) -> GmailClient {
        GmailClient::with_base_url("test-token".into(), url::Url::parse(&server.uri()).unwrap())
    }

    #[tokio::test]
    async fn the_listing_follows_pages_once_and_skips_repeats_and_deleted_drafts() {
        let fixture = tempfile::tempdir().unwrap();
        let _credentials = crate::test_paths::Override::new(
            &crate::test_paths::CREDENTIALS,
            fixture.path().join("credentials.json"),
        );
        let server = mailbox(json!({"drafts": listed(&["draft-a", "draft-b"])})).await;
        let rows = list(&gmail(&server), None).await.unwrap();
        let ids: Vec<_> = rows.iter().map(|row| row.draft_id.as_str()).collect();
        assert_eq!(ids, ["draft-b", "draft-a"]);
        assert_eq!(rows[0].subject.as_deref(), Some("Draft draft-b"));
        assert_eq!(rows[0].to, ["client@example.test"]);
        assert!(list(&gmail(&server), Some("example"))
            .await
            .unwrap()
            .is_empty());

        let looping = mailbox(json!({"drafts": [], "nextPageToken": "page-2"})).await;
        let error = list(&gmail(&looping), None).await.err().unwrap();
        assert!(
            error.to_string().contains("repeated a draft listing page"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn a_refused_deletion_reports_the_gmail_status() {
        let server = mailbox(json!({})).await;
        Mock::given(method("DELETE"))
            .and(path("/users/me/drafts/draft-a"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let error = delete(&gmail(&server), "draft-a", false).await.unwrap_err();
        assert!(error.to_string().contains("403"), "{error}");
        delete(&gmail(&server), "draft-a", true).await.unwrap();
    }

    fn request(to: &[&str], subject: Option<&str>) -> DraftRequest {
        DraftRequest {
            sender: None,
            to: to.iter().map(|value| (*value).to_owned()).collect(),
            cc: vec!["  ".into(), "copy@example.com".into()],
            bcc: Vec::new(),
            subject: subject.map(str::to_owned),
            body_file: None,
            html: false,
            thread: None,
            draft_id: None,
            attach: Vec::new(),
            host: None,
            signature: ResolvedSignature::Omit,
        }
    }

    #[test]
    fn replacement_headers_join_recipients_and_encode_a_non_ascii_subject() {
        let headers = replacement_headers(&request(
            &["client@example.com", " counsel@example.org "],
            Some(" Retainer — questions "),
        ))
        .unwrap();
        assert_eq!(
            headers,
            vec![
                ("To", "client@example.com, counsel@example.org".to_owned()),
                ("Cc", "copy@example.com".to_owned()),
                ("Subject", encoded_word("Retainer — questions")),
            ]
        );
        let plain = replacement_headers(&request(&[], Some("Plain subject"))).unwrap();
        assert_eq!(
            plain.last().unwrap(),
            &("Subject", "Plain subject".to_owned())
        );
        assert_eq!(replacement_headers(&request(&[], None)).unwrap().len(), 1);
        let mut plan_matter = request(&[], None);
        plan_matter.sender = Some("contact@firm.example".into());
        assert!(replacement_headers(&plan_matter)
            .unwrap()
            .contains(&("From", "contact@firm.example".to_owned())));
    }

    #[test]
    fn replacement_headers_refuse_blank_or_broken_values() {
        for (to, subject, expected) in [
            (vec![" "], None, "To requires an address"),
            (
                vec!["client@example.com"],
                Some("   "),
                "subject is required",
            ),
            (vec!["client@example.com\r\nBcc: x"], None, "line break"),
            (vec!["client@example.com"], Some("a\nb"), "line break"),
        ] {
            let error = replacement_headers(&request(&to, subject)).unwrap_err();
            assert!(error.to_string().contains(expected), "{error:#}");
        }
    }

    #[tokio::test]
    async fn a_draft_read_failure_other_than_deletion_stops_the_listing() {
        let fixture = tempfile::tempdir().unwrap();
        let _credentials = crate::test_paths::Override::new(
            &crate::test_paths::CREDENTIALS,
            fixture.path().join("credentials.json"),
        );
        let server = mailbox(json!({"drafts": listed(&["draft-refused"])})).await;
        answer(&server, "/users/me/drafts/draft-refused", 403, json!({})).await;
        assert!(list(&gmail(&server), None).await.is_err());
    }

    #[test]
    fn a_receipt_for_an_unlinked_draft_is_not_written_and_a_broken_store_is_named() {
        let fixture = tempfile::tempdir().unwrap();
        let _credentials = crate::test_paths::Override::new(
            &crate::test_paths::CREDENTIALS,
            fixture.path().join("credentials.json"),
        );
        let account = "lawyer@example.test";
        write_receipt(account, "draft-a", &DraftProvenance::default()).unwrap();
        let path = receipt_path(account, "draft-a");
        assert!(!path.exists());
        std::fs::create_dir_all(&path).unwrap();
        let error = receipt(account, "draft-a").err().unwrap();
        assert_eq!(error.to_string(), "read draft provenance");
        let gone = fixture.path().join("gone.pdf");
        let error = allowed_path(&gone, None, fixture.path()).unwrap_err();
        assert!(error.to_string().contains("gone.pdf"), "{error}");
    }

    /// Adding a file keeps the draft's own text and replaces the files it
    /// carried.
    #[tokio::test]
    async fn an_attachment_change_keeps_the_drafts_text() {
        let server = mailbox(json!({})).await;
        Mock::given(method("PUT"))
            .and(path("/users/me/drafts/draft-a"))
            .respond_with(ResponseTemplate::new(200).set_body_json(draft("draft-a", "1000")))
            .mount(&server)
            .await;
        let attachment = Attachment {
            filename: "letter.pdf".into(),
            mime_type: "application/pdf",
            bytes: b"%PDF-1.7 synthetic".to_vec(),
        };
        let mut change = request(&[], None);
        change.draft_id = Some("draft-a".into());
        let account = "lawyer@example.test";
        let _outcome = update(&gmail(&server), account, &change, None, None, &[attachment]).await;
        let sent = server.received_requests().await.unwrap();
        let put = sent.iter().find(|request| request.method == "PUT").unwrap();
        let body: serde_json::Value = put.body_json().unwrap();
        let encoded = body["message"]["raw"].as_str().unwrap();
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(encoded)
            .unwrap();
        let message = MessageParser::default().parse(&raw).unwrap();
        assert!(message
            .body_text(0)
            .unwrap()
            .contains("Unsent body for draft-a."));
        assert_eq!(message.attachments().count(), 1);
    }

    /// In a Project checkout, a draft addressed to the Project's contact is
    /// listed under the Project and copied into its mail folder.
    #[test]
    fn a_draft_to_the_projects_contact_belongs_to_the_checkouts_project() {
        let name = "::a_draft_to_the_projects_contact_belongs_to_the_checkouts_project";
        if crate::test_paths::run_in_subprocess(&format!("{}{name}", module_path!())) {
            return;
        }
        let checkout = tempfile::tempdir().unwrap();
        std::env::set_current_dir(checkout.path()).unwrap();
        let mime = b"To: client@example.test\r\nSubject: Draft\r\n\r\nBody.\r\n";
        assert_eq!(project_copy("draft-a", mime).unwrap(), None);
        std::fs::write(
            "navigator.yaml",
            "project:\n  host: navigator.example.com\n  name: example\n  client_dri: client@example.test\n",
        )
        .unwrap();
        let row: RawDraft = serde_json::from_value(draft("draft-a", "1000")).unwrap();
        let summary = summary(row, DraftProvenance::default()).unwrap();
        assert_eq!(summary.project.as_deref(), Some("example"));
        let error = project_copy("draft-a", mime).unwrap_err();
        assert!(
            error.to_string().contains("its Project copy failed"),
            "{error}"
        );
        let git = std::process::Command::new("git")
            .args(["init", "--quiet"])
            .status();
        assert!(git.unwrap().success());
        std::fs::write(".gitignore", "/mail/\n").unwrap();
        assert!(project_copy("draft-a", mime).unwrap().unwrap().is_file());
    }
}
