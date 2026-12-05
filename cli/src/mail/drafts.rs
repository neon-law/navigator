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
    Ok(SavedDraft {
        id: saved.id,
        account: account.to_owned(),
        attachments: count,
        signature_source: if body.is_some() {
            request.signature.provenance().to_owned()
        } else {
            "signature: source=existing".to_owned()
        },
    })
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
    }
}
