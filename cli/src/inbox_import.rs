//! `navigator inbox import` — import a lawyer's own correspondence into the
//! Firm Inbox through the server door `POST /app/api/inbox/import`: an RFC
//! 5322 `.eml` (or a directory of them) with `--source=email`, or a `LinkedIn`
//! data export's `messages.csv` with `--source=linkedin`.
//!
//! Ingest-only: the verb has no send counterpart, matching the documented
//! `navigator mail` posture. Idempotency is the door's own — the door's
//! dedup is the store's — so replaying the same payload prints the existing
//! conversation and message ids as deduped and exits 0 (AC3). An interrupted
//! run never silently retries a possibly-committed write: the error names the
//! reconcile step, which for imports is the idempotent re-run itself (AC11).

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use clap::Subcommand;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::{remote, HostOpt};

/// The sources the import door's adapters parse. Client-side validation
/// fails fast; the door re-derives the adapter from `source` and remains the
/// authority on unknown values.
const SOURCES: [&str; 3] = ["email", "gmail", "linkedin"];

/// What `navigator inbox import` imports.
#[derive(Debug, Clone, Default)]
pub struct NewInboxImport {
    pub source: String,
    pub mailbox: String,
    pub files: Vec<PathBuf>,
    pub dir: Option<PathBuf>,
    pub project: Option<String>,
    pub dry_run: bool,
    pub host: Option<String>,
}

#[derive(Subcommand)]
pub enum InboxCmd {
    /// Import a lawyer's correspondence payload into the Firm Inbox: an
    /// RFC 5322 `.eml` with `--source=email`, or a `LinkedIn` data export's
    /// `messages.csv` with `--source=linkedin`. Idempotent — replaying the
    /// same payload reports the existing ids as deduped. Ingest-only: there
    /// is no send verb.
    Import {
        /// Which adapter parses each payload: `email`, `gmail`, or `linkedin`.
        #[arg(long)]
        source: String,
        /// The importing account: the lawyer's mailbox address (email) or
        /// their `LinkedIn` profile URL. Becomes the Inbox `provider_account`.
        #[arg(long)]
        mailbox: String,
        /// One payload file; repeat to import several in one run.
        #[arg(long)]
        file: Vec<PathBuf>,
        /// A directory whose payload files (dotfiles skipped) import together.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Matter code to attribute the imported conversations to at import.
        #[arg(long)]
        project: Option<String>,
        /// Print each request JSON and send nothing.
        #[arg(long)]
        dry_run: bool,
        #[command(flatten)]
        host: HostOpt,
    },
}

/// The payloads one run imports: every explicit `--file`, plus — when
/// `--dir` is given — that directory's regular files (dotfiles skipped),
/// sorted, so a bulk run is a stable loop over the door.
fn collect_payloads(files: &[PathBuf], dir: Option<&Path>) -> Result<Vec<PathBuf>> {
    let mut payloads = Vec::new();
    // Canonical keys for the explicit files, so a --dir that contains one of
    // them (directly or through a symlink) cannot submit it twice in one run.
    let explicit = files
        .iter()
        .map(|file| file.canonicalize().unwrap_or_else(|_| file.clone()))
        .collect::<std::collections::HashSet<_>>();
    for file in files {
        if !file.is_file() {
            return Err(anyhow!("{} is not a readable file", file.display()));
        }
        payloads.push(file.clone());
    }
    if let Some(dir) = dir {
        let entries = std::fs::read_dir(dir).with_context(|| format!("read {}", dir.display()))?;
        let mut dir_payloads = entries
            .map(|entry| {
                entry
                    .with_context(|| format!("read {}", dir.display()))
                    .map(|entry| entry.path())
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        dir_payloads.retain(|path| {
            path.is_file()
                && !path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with('.'))
        });
        dir_payloads.retain(|path| {
            !explicit.contains(&path.canonicalize().unwrap_or_else(|_| path.clone()))
        });
        dir_payloads.sort();
        payloads.extend(dir_payloads);
    }
    if payloads.is_empty() {
        return Err(anyhow!(
            "pass --file=<payload> (repeatable) or --dir=<directory> naming what to import"
        ));
    }
    Ok(payloads)
}

/// The door's request for one payload. `project` is the matter code the door
/// attributes the conversations to; the door's `dry_run` field is never sent
/// — this verb's dry run prints the request and sends nothing.
fn request_body(source: &str, mailbox: &str, project: Option<&str>, bytes: &[u8]) -> Value {
    json!({
        "source": source,
        "mailbox": mailbox,
        "payload_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
        "project": project,
    })
}

/// One ingested message as the door reports it.
#[derive(Debug, Deserialize)]
struct ImportedMessage {
    message_id: uuid::Uuid,
    conversation_id: uuid::Uuid,
    deduped: bool,
    direction: String,
    #[serde(default)]
    attachments: Vec<ImportedAttachment>,
}

#[derive(Debug, Deserialize)]
struct ImportedAttachment {
    filename: String,
    asset_id: uuid::Uuid,
}

#[derive(Debug, Deserialize)]
struct InboxImportResponse {
    archived_key: String,
    imported: Vec<ImportedMessage>,
}

/// The response text's first line for error bodies — house convention
/// (`remote.rs::first_line`), copied because that helper is private.
fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_string()
}

/// The reconcile text every interrupted import names: a replayed payload is
/// deduped to the existing rows, so re-running the same command is safe.
const RECONCILE: &str = "import outcome unknown; re-run `navigator inbox import` — a replayed payload is deduped to the existing rows";

fn print_imported(payload: &Path, imported: &InboxImportResponse) {
    println!(
        "{}: {} message(s), archived {}",
        payload.display(),
        imported.imported.len(),
        imported.archived_key
    );
    for message in &imported.imported {
        let deduped = if message.deduped { " (deduped)" } else { "" };
        println!(
            "  {} {} conversation {}{}",
            message.message_id, message.direction, message.conversation_id, deduped
        );
        for attachment in &message.attachments {
            println!(
                "    attachment {} asset {}",
                attachment.filename, attachment.asset_id
            );
        }
    }
}

fn import_http_client(base: &str) -> Result<reqwest::Client> {
    remote::authenticated_client_builder(base)?
        .build()
        .context("build Inbox import client")
}

async fn submit_import(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    body: &Value,
) -> Result<InboxImportResponse> {
    let url = format!("{base}/app/api/inbox/import");
    let response = client
        .post(&url)
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(body)
        .send()
        .await
        .with_context(|| format!("POST {url}: {RECONCILE}"))?;
    let status = response.status();
    let text = response.text().await.context("read import response")?;
    if !status.is_success() {
        return Err(anyhow!("import refused: {status} {}", first_line(&text)));
    }
    serde_json::from_str(&text).with_context(|| format!("parse import response: {RECONCILE}"))
}

/// Send one Gmail Message to the verified, unattributed import lane.
pub async fn import_gmail_message(
    host: Option<&str>,
    mailbox: &str,
    raw: &[u8],
    thread_id: Option<&str>,
) -> Result<()> {
    let (base, token) = remote::resolve(host)?;
    let client = import_http_client(&base)?;
    let mut body = request_body("gmail", mailbox, None, raw);
    if let Some(thread_id) = thread_id {
        body["gmail_thread_id"] = thread_id.into();
    }
    let imported = submit_import(&client, &base, &token, &body).await?;
    for message in imported.imported {
        println!(
            "Message {} (conversation {}, deduped {})",
            message.message_id, message.conversation_id, message.deduped,
        );
    }
    Ok(())
}

pub async fn import(new: NewInboxImport) -> Result<()> {
    let source = new.source.trim();
    if !SOURCES.contains(&source) {
        return Err(anyhow!(
            "unknown --source `{source}`: expected one of {}",
            SOURCES.join(", ")
        ));
    }
    let mailbox = new.mailbox.trim();
    if mailbox.is_empty() {
        return Err(anyhow!(
            "--mailbox is required: the importing account, e.g. --mailbox=lawyer@neonlaw.com"
        ));
    }
    if source == "gmail" && new.project.is_some() {
        return Err(anyhow!(
            "import Gmail into the Inbox before confirming each Project filing"
        ));
    }
    let payloads = collect_payloads(&new.files, new.dir.as_deref())?;

    // A dry run prints the request JSON whether or not the caller is logged
    // in — it sends nothing, so it resolves no session (AC11).
    let (base, token, client) = if new.dry_run {
        (String::new(), String::new(), None)
    } else {
        let (base, token) = remote::resolve(new.host.as_deref())?;
        let client = import_http_client(&base)?;
        (base, token, Some(client))
    };

    for payload in payloads {
        let bytes =
            std::fs::read(&payload).with_context(|| format!("read {}", payload.display()))?;
        if bytes.is_empty() {
            return Err(anyhow!("{} is empty", payload.display()));
        }
        if new.dry_run && source == "gmail" {
            println!("Would import one Gmail Message into the Inbox.");
            continue;
        }
        let body = request_body(source, mailbox, new.project.as_deref(), &bytes);
        if new.dry_run {
            println!("{body}");
            continue;
        }
        let imported = submit_import(
            client
                .as_ref()
                .context("authenticated import client is unavailable")?,
            &base,
            &token,
            &body,
        )
        .await?;
        print_imported(&payload, &imported);
    }
    Ok(())
}

/// A mapped metadata-only Fi import; apply is deliberately opt-in.
pub struct NewFiImport {
    pub file: PathBuf,
    pub mapping: PathBuf,
    pub account: String,
    pub brand: String,
    pub project: Option<String>,
    pub apply: bool,
    pub host: Option<String>,
}

fn fi_request(new: &NewFiImport, mapping: &model::fi_import::Mapping, bytes: &[u8]) -> Value {
    json!({"account":new.account,"brand":new.brand,"project":new.project,
        "mapping":mapping,"payload_base64":base64::engine::general_purpose::STANDARD.encode(bytes),
        "dry_run":!new.apply})
}

/// Preview or apply a complete mapped Fi CSV. Neither branch prints raw bytes.
pub async fn import_fi(new: NewFiImport) -> Result<()> {
    if std::fs::metadata(&new.mapping)?.len() > 65_536 {
        return Err(anyhow!("Fi mapping exceeds 64 KiB"));
    }
    if std::fs::metadata(&new.file)?.len() > model::fi_import::MAX_CSV_BYTES as u64 {
        return Err(anyhow!("Fi CSV exceeds its byte limit"));
    }
    let mapping: model::fi_import::Mapping = serde_json::from_slice(&std::fs::read(&new.mapping)?)
        .context("parse explicit Fi mapping")?;
    let bytes = std::fs::read(&new.file).context("read Fi metadata CSV")?;
    model::fi_import::parse(&mapping, &new.account, &bytes).context("validate Fi metadata CSV")?;
    let (base, token) = remote::resolve(new.host.as_deref())?;
    let response=import_http_client(&base)?.post(format!("{base}/app/api/inbox/import/fi"))
        .timeout(Duration::from_secs(120)).bearer_auth(token).json(&fi_request(&new,&mapping,&bytes))
        .send().await.context("Fi request interrupted; rerun the unchanged batch to reconcile stable source identities")?;
    let status = response.status();
    let text = response.text().await.context("read Fi import result")?;
    let report: Value = serde_json::from_str(&text).context("parse Fi import result")?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !status.is_success() {
        return Err(anyhow!(
            "Fi import refused: {status}; inspect the row diagnostics and committed IDs above"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{collect_payloads, import_http_client, request_body};
    use base64::Engine as _;

    #[tokio::test]
    async fn imported_payloads_do_not_follow_redirects() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let entry = MockServer::start().await;
        let other = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/inbox/import"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("location", format!("{}/received", other.uri())),
            )
            .mount(&entry)
            .await;
        Mock::given(method("POST"))
            .and(path("/received"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&other)
            .await;
        let response = import_http_client(&entry.uri())
            .unwrap()
            .post(format!("{}/app/api/inbox/import", entry.uri()))
            .bearer_auth("synthetic-token")
            .json(&request_body(
                "email",
                "fixture@example.test",
                None,
                b"synthetic message",
            ))
            .send()
            .await
            .unwrap();
        assert!(
            other.received_requests().await.unwrap().is_empty(),
            "an import must not forward its payload to a redirected endpoint"
        );
        assert_eq!(response.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);
    }

    #[test]
    fn the_request_names_source_mailbox_project_and_the_verbatim_bytes() {
        let body = request_body(
            "email",
            "nick@neonlaw.com",
            Some("sample-project"),
            b"From: counsel@example.com\r\n",
        );
        assert_eq!(body["source"], "email");
        assert_eq!(body["mailbox"], "nick@neonlaw.com");
        assert_eq!(body["project"], "sample-project");
        let encoded = body["payload_base64"].as_str().unwrap();
        assert_eq!(
            String::from_utf8(
                base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .unwrap()
            )
            .unwrap(),
            "From: counsel@example.com\r\n"
        );
        // The CLI previews locally; it never sends a server dry-run request.
        assert!(body.get("dry_run").is_none());

        let unattributed = request_body(
            "linkedin",
            "https://linkedin.com/in/example-lawyer",
            None,
            b"",
        );
        assert_eq!(unattributed["project"], serde_json::Value::Null);
    }

    #[test]
    fn payload_collection_unions_files_with_dir_and_skips_dotfiles() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("b.eml"), "b").unwrap();
        std::fs::write(dir.path().join("a.eml"), "a").unwrap();
        std::fs::write(dir.path().join(".hidden.eml"), "h").unwrap();
        std::fs::create_dir(dir.path().join("nested")).unwrap();

        // Explicit files keep their order; --dir adds its own files sorted
        // (dotfiles and directories skipped).
        let payloads = collect_payloads(&[dir.path().join("b.eml")], Some(dir.path())).unwrap();
        assert_eq!(
            payloads,
            vec![dir.path().join("b.eml"), dir.path().join("a.eml")]
        );

        // A directory with no files (only the `nested` directory) is an error.
        let nested = dir.path().join("nested");
        assert!(collect_payloads(&[], Some(&nested)).is_err());

        // A named directory as an explicit --file is an error.
        assert!(collect_payloads(&[nested], None).is_err());
    }

    fn new_import(
        source: &str,
        files: Vec<std::path::PathBuf>,
        base: &str,
    ) -> super::NewInboxImport {
        super::NewInboxImport {
            source: source.into(),
            mailbox: "lawyer@example.com".into(),
            files,
            dir: None,
            project: None,
            dry_run: false,
            host: Some(base.into()),
        }
    }

    #[tokio::test]
    async fn imports_report_each_message_and_name_every_refusal() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let dir = tempfile::tempdir().unwrap();
        let payload = dir.path().join("message.eml");
        std::fs::write(&payload, "Subject: hello\n\nbody").unwrap();
        let empty = dir.path().join("empty.eml");
        std::fs::write(&empty, "").unwrap();
        let imported = serde_json::json!({
            "archived_key": "inbox/archive/1",
            "imported": [{
                "message_id": uuid::Uuid::from_u128(1),
                "conversation_id": uuid::Uuid::from_u128(2),
                "deduped": true,
                "direction": "inbound",
                "attachments": [{"filename": "a.pdf", "asset_id": uuid::Uuid::from_u128(3)}]
            }]
        });
        Mock::given(method("POST"))
            .and(path("/app/api/inbox/import"))
            .and(body_partial_json(serde_json::json!({"source": "linkedin"})))
            .respond_with(ResponseTemplate::new(422).set_body_string("bad payload\nmore"))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/inbox/import"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&imported))
            .mount(&server)
            .await;

        super::import(new_import("email", vec![payload.clone()], &base))
            .await
            .unwrap();
        super::import_gmail_message(Some(&base), "lawyer@example.com", b"raw", Some("thread-1"))
            .await
            .unwrap();
        let error = super::import(new_import("linkedin", vec![payload.clone()], &base))
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            "import refused: 422 Unprocessable Entity bad payload"
        );
        let error = super::import(new_import("email", vec![empty.clone()], &base))
            .await
            .unwrap_err();
        assert!(error.to_string().ends_with("is empty"), "{error}");

        let mut dry = new_import("gmail", vec![payload.clone()], "http://127.0.0.1:1");
        dry.dry_run = true;
        super::import(dry).await.unwrap();
        let mut dry = new_import("email", vec![payload.clone()], "http://127.0.0.1:1");
        dry.dry_run = true;
        super::import(dry).await.unwrap();

        let mut refusals = vec![
            (new_import("fax", vec![], &base), "unknown --source `fax`"),
            (new_import("email", vec![], &base), "pass --file"),
        ];
        let mut blank = new_import("email", vec![], &base);
        blank.mailbox = " ".into();
        refusals.push((blank, "--mailbox is required"));
        let mut filed = new_import("gmail", vec![], &base);
        filed.project = Some("acme".into());
        refusals.push((filed, "before confirming each Project filing"));
        for (request, expected) in refusals {
            let error = super::import(request).await.unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[tokio::test]
    async fn a_fi_import_is_validated_locally_before_the_report_is_printed() {
        use wiremock::matchers::{body_partial_json, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let dir = tempfile::tempdir().unwrap();
        let mapping = dir.path().join("mapping.json");
        std::fs::write(
            &mapping,
            serde_json::json!({
                "columns": {"kind": "type", "direction": "way", "counterparty": "phone",
                    "timestamp": ["at"], "duration": "length", "identity": "id", "status": null},
                "kinds": {"C": "call"}, "directions": {"I": "inbound"},
                "timestamp_format": "%+", "timestamp_separator": " ",
                "timezone": {"mode": "embedded_offset"}, "duration_unit": "seconds"
            })
            .to_string(),
        )
        .unwrap();
        let csv = dir.path().join("fi.csv");
        std::fs::write(
            &csv,
            "type,way,phone,at,length,id\nC,I,+15555550456,2026-10-30T18:00:00-04:00,30,call-one\n",
        )
        .unwrap();
        Mock::given(method("POST"))
            .and(path("/app/api/inbox/import/fi"))
            .and(body_partial_json(serde_json::json!({"dry_run": true})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"rows": 1})))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/inbox/import/fi"))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({"rows": 0})))
            .mount(&server)
            .await;
        let fi =
            |file: &std::path::Path, mapping: &std::path::Path, apply: bool| super::NewFiImport {
                file: file.to_path_buf(),
                mapping: mapping.to_path_buf(),
                account: "+15555550123".into(),
                brand: "example".into(),
                project: None,
                apply,
                host: Some(base.clone()),
            };
        super::import_fi(fi(&csv, &mapping, false)).await.unwrap();
        let error = super::import_fi(fi(&csv, &mapping, true))
            .await
            .unwrap_err();
        assert!(
            error.to_string().starts_with("Fi import refused: 409"),
            "{error}"
        );

        let bad_csv = dir.path().join("bad.csv");
        std::fs::write(&bad_csv, "nothing,useful\n1,2\n").unwrap();
        let error = super::import_fi(fi(&bad_csv, &mapping, false))
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "validate Fi metadata CSV");
        let big = dir.path().join("big.json");
        std::fs::write(&big, vec![b' '; 70_000]).unwrap();
        let error = super::import_fi(fi(&csv, &big, false)).await.unwrap_err();
        assert_eq!(error.to_string(), "Fi mapping exceeds 64 KiB");
    }

    #[test]
    fn a_folder_that_cannot_be_listed_is_named_and_a_dangling_file_is_kept_out() {
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent");
        let error = collect_payloads(&[], Some(&absent)).unwrap_err();
        assert!(error.to_string().starts_with("read "), "{error}");
        let error = collect_payloads(std::slice::from_ref(&absent), None).unwrap_err();
        assert!(error.to_string().contains("is not a readable file"));
    }

    #[tokio::test]
    async fn an_import_whose_reply_is_lost_or_garbled_says_to_reconcile() {
        use wiremock::{matchers::method, Mock, MockServer, ResponseTemplate};
        let gone = "http://127.0.0.1:1";
        let client = import_http_client(gone).unwrap();
        let body = serde_json::json!({});
        let lost = super::submit_import(&client, gone, "synthetic", &body).await;
        assert!(format!("{:#}", lost.unwrap_err()).contains(super::RECONCILE));
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<html>"))
            .mount(&server)
            .await;
        let garbled = super::submit_import(&client, &server.uri(), "synthetic", &body).await;
        assert!(format!("{:#}", garbled.unwrap_err()).contains("parse import response"));
    }

    #[tokio::test]
    async fn an_oversized_fi_export_is_refused_before_it_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let (mapping, file) = (dir.path().join("map.json"), dir.path().join("fi.csv"));
        std::fs::write(&mapping, "{}").unwrap();
        let csv = std::fs::File::create(&file).unwrap();
        csv.set_len(model::fi_import::MAX_CSV_BYTES as u64 + 1)
            .unwrap();
        let new = super::NewFiImport {
            file,
            mapping,
            account: "synthetic".into(),
            brand: "example".into(),
            project: None,
            apply: false,
            host: None,
        };
        let error = super::import_fi(new).await.unwrap_err();
        assert!(
            error.to_string().contains("exceeds its byte limit"),
            "{error}"
        );
    }
}
