//! `navigator project trademark import` and `file`: bring a filed
//! application's USPTO record into the Project, and run a filing from the
//! input sheet to the drafted invoice.
//!
//! Everything here is deterministic. Each place a run reaches outside the
//! checkout (TSDR, Trademark Center, the court-date review queue, and the
//! Task list) sits behind [`Desk`]: the live services, or a sandbox
//! directory that stands in for all of them. [`Desk`] can fill Trademark
//! Center up to the signature screen and has no way to sign, pay, or submit.

use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail, Context as _, Result};
use chrono::NaiveDate;
use model::trademark::{self, deadlines, st96, TrademarkApplication};
use serde_json::Value;

/// The Matter Folder path, below `documents/`, that holds trademark records.
pub const RECORD_FOLDER: &str = "Work Product/Trademarks";

/// The TSDR case-status API.
pub const TSDR_BASE: &str = "https://tsdrapi.uspto.gov/ts/cd";

/// The environment variable that holds the Firm's TSDR API key.
pub const TSDR_KEY_ENV: &str = "USPTO_TSDR_API_KEY";

/// Where the run reaches outside the checkout.
pub enum Desk {
    /// TSDR and the signed-in Navigator site.
    Live { host: Option<String> },
    /// A directory standing in for TSDR, the review queue, and the site:
    /// `tsdr/sn<serial>.xml` is read, and every write is appended as one JSON
    /// line to a file named for it.
    Sandbox(PathBuf),
}

impl Desk {
    #[must_use]
    pub fn new(sandbox: Option<PathBuf>, host: Option<String>) -> Self {
        sandbox.map_or(Self::Live { host }, Self::Sandbox)
    }

    /// The TSDR `info.xml` for `serial`.
    pub async fn tsdr(&self, serial: &str) -> Result<String> {
        match self {
            Self::Live { .. } => {
                let key = std::env::var(TSDR_KEY_ENV)
                    .ok()
                    .filter(|key| !key.trim().is_empty())
                    .ok_or_else(|| {
                        anyhow!("set {TSDR_KEY_ENV} to the Firm's TSDR API key, or pass --xml")
                    })?;
                fetch_tsdr(TSDR_BASE, &key, serial).await
            }
            Self::Sandbox(dir) => {
                let path = dir.join(format!("tsdr/sn{serial}.xml"));
                std::fs::read_to_string(&path)
                    .with_context(|| format!("read sandbox TSDR record {}", path.display()))
            }
        }
    }

    /// Fill Trademark Center with `fields`, in order, attaching each file in
    /// `attachments`, and stop at the signature screen.
    ///
    /// Live, the entry happens in the lawyer's signed-in browser, so this
    /// hands the ordered fields to that run; the sandbox records what it was
    /// given and that it stopped unsigned, unpaid, and unsubmitted.
    pub fn enter_trademark_center(
        &self,
        application: &Path,
        fields: &[model::trademark::sheet::Field],
        attachments: &[String],
    ) -> Result<()> {
        match self {
            Self::Live { .. } => {
                println!(
                    "Enter Trademark Center in the lawyer's browser from \
                     `navigator project trademark sheet {} --json`, field by field in order, and \
                     attach:",
                    application.display()
                );
                for attachment in attachments {
                    println!("  {attachment}");
                }
                println!("{}", model::trademark::sheet::STOP);
                Ok(())
            }
            Self::Sandbox(dir) => {
                std::fs::create_dir_all(dir)?;
                let record = serde_json::json!({
                    "fields": fields,
                    "attachments": attachments,
                    "stopped_at": "signature",
                    "signed": false,
                    "paid": false,
                    "submitted": false,
                });
                std::fs::write(dir.join("trademark-center.json"), record.to_string())?;
                Ok(())
            }
        }
    }

    /// Open a Task on the Project.
    pub async fn open_task(&self, title: &str, due_on: NaiveDate, body: &str) -> Result<()> {
        match self {
            Self::Live { host } => {
                super::task::execute(
                    host.as_deref(),
                    None,
                    super::task::TaskCmd::Create {
                        title: title.to_string(),
                        due_on,
                        body: Some(body.to_string()),
                        assignee: None,
                        filing: super::deadline::FilingOpts::default(),
                    },
                )
                .await?;
                Ok(())
            }
            Self::Sandbox(dir) => append(
                dir,
                "tasks.jsonl",
                &[serde_json::json!({"title": title, "due_on": due_on, "body": body})],
            ),
        }
    }

    /// Queue proposals on the Project's court-date review queue.
    pub async fn queue_deadlines(&self, submissions: Vec<Value>) -> Result<()> {
        match self {
            Self::Live { host } => {
                super::deadline_review::queue(host.as_deref(), None, submissions).await?;
                Ok(())
            }
            Self::Sandbox(dir) => append(dir, "deadline-review.jsonl", &submissions),
        }
    }
}

/// The Pointer `project sync` writes for a document staged under
/// `documents/`.
pub(crate) fn pointer_for(root: &Path, document: &Path) -> String {
    format!(
        "blobs/{}.{}",
        document
            .strip_prefix(root.join(crate::document_sync::DOCUMENT_DIRECTORY))
            .unwrap_or(document)
            .display(),
        crate::document_sync::POINTER_EXTENSION
    )
}

/// Append each value to `<dir>/<name>` as one JSON line.
pub(crate) fn append(dir: &Path, name: &str, values: &[Value]) -> Result<()> {
    use std::io::Write as _;
    std::fs::create_dir_all(dir)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(name))
        .with_context(|| format!("open sandbox {name}"))?;
    for value in values {
        writeln!(file, "{value}")?;
    }
    Ok(())
}

/// Read one TSDR case-status record.
async fn fetch_tsdr(base: &str, key: &str, serial: &str) -> Result<String> {
    if serial.is_empty() || !serial.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("a serial number is digits only, such as 99000001");
    }
    let response = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .user_agent("navigator-cli")
        .build()?
        .get(format!("{base}/casestatus/sn{serial}/info.xml"))
        .header("USPTO-API-KEY", key)
        .send()
        .await
        .context("read the TSDR record")?;
    let status = response.status();
    if !status.is_success() {
        bail!("TSDR refused serial {serial} ({status})");
    }
    response.text().await.context("read the TSDR record")
}

/// What one import changed.
pub struct Imported {
    pub application: TrademarkApplication,
    /// The document path below the checkout, staged for `project sync`.
    pub record: PathBuf,
    pub record_written: bool,
    pub file_written: bool,
    pub queued: Vec<deadlines::Proposal>,
}

/// Store the TSDR record as an internal Project document, fold it into the
/// application at `path`, and queue each Deadline proposal not yet queued.
///
/// Importing the same record again writes nothing and queues nothing.
pub async fn import(
    root: &Path,
    path: &Path,
    xml: &str,
    desk: &Desk,
    today: NaiveDate,
) -> Result<Imported> {
    let record = st96::parse(xml).map_err(|error| anyhow!("the TSDR record: {error}"))?;
    let serial = record
        .filed
        .as_ref()
        .and_then(|filed| filed.serial_number.clone())
        .ok_or_else(|| anyhow!("the TSDR record names no serial number"))?;
    let (document, record_written) = store_record(root, &serial, xml, today)?;
    let pointer = pointer_for(root, &document);
    let existing = match std::fs::read_to_string(path) {
        Ok(raw) => Some(
            trademark::parse_yaml(&raw)
                .with_context(|| format!("{} is not a Trademark Application", path.display()))?,
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error).context(format!("read {}", path.display())),
    };
    let mut application = trademark::merge_tsdr(existing.clone(), record, &pointer);
    let queued = queue_new(&mut application, desk).await?;
    let file_written = existing.as_ref() != Some(&application);
    if file_written {
        write_application(path, &application)?;
    }
    Ok(Imported {
        application,
        record: document,
        record_written,
        file_written,
        queued,
    })
}

/// Queue the proposals the application calls for that it has not queued,
/// and record their replay keys.
pub(crate) async fn queue_new(
    application: &mut TrademarkApplication,
    desk: &Desk,
) -> Result<Vec<deadlines::Proposal>> {
    let already = application
        .filed
        .as_ref()
        .map(|filed| filed.proposed_deadlines.clone())
        .unwrap_or_default();
    let fresh: Vec<_> = deadlines::proposals(application)
        .into_iter()
        .filter(|proposal| !already.contains(&proposal.replay_key))
        .collect();
    if fresh.is_empty() {
        return Ok(fresh);
    }
    desk.queue_deadlines(fresh.iter().map(deadlines::Proposal::submission).collect())
        .await?;
    if let Some(filed) = application.filed.as_mut() {
        filed
            .proposed_deadlines
            .extend(fresh.iter().map(|proposal| proposal.replay_key.clone()));
    }
    Ok(fresh)
}

/// Write an application file.
pub(crate) fn write_application(path: &Path, application: &TrademarkApplication) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, serde_yaml::to_string(application)?)
        .with_context(|| format!("write {}", path.display()))
}

/// Stage `bytes` under `documents/<RECORD_FOLDER>/` as
/// `YYYY.MM.DD_<stem>.<extension>`, reusing an earlier file of the same stem
/// with identical bytes. Returns the path and whether it was written.
pub(crate) fn stage_document(
    root: &Path,
    stem: &str,
    extension: &str,
    bytes: &[u8],
    today: NaiveDate,
) -> Result<(PathBuf, bool)> {
    let folder = root
        .join(crate::document_sync::DOCUMENT_DIRECTORY)
        .join(RECORD_FOLDER);
    let suffix = format!("_{stem}.{extension}");
    if let Ok(entries) = std::fs::read_dir(&folder) {
        let mut same: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().ends_with(&suffix))
            })
            .filter(|path| std::fs::read(path).is_ok_and(|kept| kept == bytes))
            .collect();
        same.sort();
        if let Some(path) = same.into_iter().next() {
            return Ok((path, false));
        }
    }
    std::fs::create_dir_all(&folder)?;
    let path = folder.join(format!("{}{suffix}", today.format("%Y.%m.%d")));
    std::fs::write(&path, bytes).with_context(|| format!("write {}", path.display()))?;
    Ok((path, true))
}

fn store_record(root: &Path, serial: &str, xml: &str, today: NaiveDate) -> Result<(PathBuf, bool)> {
    stage_document(
        root,
        &format!("tsdr-sn{serial}"),
        "xml",
        xml.as_bytes(),
        today,
    )
}

/// Print what an import changed.
pub(crate) fn report(imported: &Imported, path: &Path) {
    let record = imported.record.display();
    if imported.record_written {
        println!(
            "staged {record}; run `navigator project sync` to upload it and write its Pointer"
        );
    } else {
        println!("unchanged {record}");
    }
    if imported.file_written {
        println!("updated {}", path.display());
    } else {
        println!("unchanged {}", path.display());
    }
    if imported.queued.is_empty() {
        println!("no new Deadline proposals");
    } else {
        println!(
            "queued {} Deadline proposal(s) for review; confirm each with `navigator project deadline review list`:",
            imported.queued.len()
        );
        for proposal in &imported.queued {
            println!(
                "  {}  {}  ({})",
                proposal.due_on, proposal.title, proposal.authority
            );
        }
    }
}

/// What the lawyer supplies once Trademark Center accepted the filing.
pub struct Submission {
    pub serial: String,
    pub receipt: PathBuf,
}

/// Refuse the run while `check` reports an error, printing every finding.
fn check_passes(path: &Path, report: &trademark::CheckReport) -> Result<()> {
    if report.has_errors() {
        for finding in &report.findings {
            println!(
                "{}: {}: {} {}",
                path.display(),
                finding.location,
                finding.code,
                finding.message
            );
        }
        bail!("`check` reports errors; fix them, then run `file` again");
    }
    println!("check: passed");
    Ok(())
}

/// Record the lawyer's submission: the serial number and the staged filing
/// receipt's Pointer.
fn record_submission(
    root: &Path,
    slug: &str,
    application: &mut TrademarkApplication,
    given: &Submission,
    today: NaiveDate,
) -> Result<()> {
    let serial = given.serial.trim().to_string();
    if serial.is_empty() || !serial.bytes().all(|byte| byte.is_ascii_digit()) {
        bail!("a serial number is digits only, such as 99000001");
    }
    let bytes = std::fs::read(&given.receipt)
        .with_context(|| format!("read {}", given.receipt.display()))?;
    let extension = given.receipt.extension().map_or_else(
        || "pdf".into(),
        |extension| extension.to_string_lossy().into_owned(),
    );
    let (document, _) = stage_document(
        root,
        &format!("{slug}-filing-receipt"),
        &extension,
        &bytes,
        today,
    )?;
    let filed = application.filed.get_or_insert_with(Default::default);
    filed.serial_number = Some(serial.clone());
    filed.receipt = Some(pointer_for(root, &document));
    println!("submission: SN {serial}; staged {}", document.display());
    Ok(())
}

/// Open the Task to read TSDR again, due at the first-examination check (or
/// in three months when the record already moved past it).
async fn open_status_task(
    path: &Path,
    application: &TrademarkApplication,
    desk: &Desk,
    today: NaiveDate,
) -> Result<()> {
    let filed = application.filed.clone().unwrap_or_default();
    let serial = filed.serial_number.unwrap_or_default();
    let mark = application.mark.text.trim();
    let due_on = deadlines::proposals(application)
        .into_iter()
        .find(|proposal| proposal.replay_key.ends_with(":first-examination"))
        .map_or_else(
            || {
                today
                    .checked_add_months(chrono::Months::new(3))
                    .unwrap_or(today)
            },
            |proposal| proposal.due_on,
        );
    let title = format!("Check the USPTO status of {mark} (SN {serial})");
    let body = format!(
        "Read TSDR and run `navigator project trademark import {} --serial {serial}`. \
         Receipt: {}.",
        path.display(),
        filed.receipt.unwrap_or_default()
    );
    desk.open_task(&title, due_on, &body).await?;
    println!("task: {title}, due {due_on}");
    Ok(())
}

/// Stage the rendered input sheet and return its Pointer path.
fn stage_sheet(
    root: &Path,
    slug: &str,
    application: &TrademarkApplication,
    manual: &model::trademark::id_manual::Manual,
    today: NaiveDate,
) -> Result<String> {
    specimen_files(root, application)?;
    let report = trademark::check(application, &manual.entries, today);
    let quote = trademark::quote(application, &report, None);
    let sheet = trademark::sheet::render(application, &report, &quote);
    let (document, _) = stage_document(
        root,
        &format!("{slug}-input-sheet"),
        "md",
        sheet.as_bytes(),
        today,
    )?;
    println!("sheet: staged {}", document.display());
    Ok(pointer_for(root, &document))
}

/// Run `navigator project trademark file` from the step the application's
/// `filing` block records, writing the block after every step, until the run
/// needs the lawyer's submission or every step is done.
pub async fn file(
    root: &Path,
    path: &Path,
    desk: &Desk,
    today: NaiveDate,
    firm_fee: Option<u64>,
    mut submission: Option<Submission>,
) -> Result<()> {
    use model::trademark::{id_manual::Manual, FilingRun, FilingStep};
    let read = || -> Result<TrademarkApplication> {
        let raw =
            std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
        trademark::parse_yaml(&raw)
            .with_context(|| format!("{} is not a Trademark Application", path.display()))
    };
    let mut application = read()?;
    let slug = path.file_stem().map_or_else(
        || "application".into(),
        |stem| stem.to_string_lossy().into_owned(),
    );
    let mut run = application.filing.clone().unwrap_or_default();
    if run.firm_fee_per_class.is_none() {
        run.firm_fee_per_class = firm_fee;
    }
    if run.next().is_none() {
        println!("{}: every step is done", path.display());
        return Ok(());
    }
    let manual: Manual =
        super::trademark::manual().map_err(|_| anyhow!("the ID Manual copy cannot be read"))?;
    if submission.is_some() && run.completed.contains(&FilingStep::Submission) {
        bail!("the submission is already recorded; run without --serial and --receipt");
    }
    let save = |application: &mut TrademarkApplication, run: &FilingRun| -> Result<()> {
        application.filing = Some(run.clone());
        write_application(path, application)
    };
    while let Some(step) = run.next() {
        match step {
            FilingStep::Check => {
                check_passes(
                    path,
                    &trademark::check(&application, &manual.entries, today),
                )?;
            }
            FilingStep::Sheet => {
                run.sheet = Some(stage_sheet(root, &slug, &application, &manual, today)?);
            }
            FilingStep::Entry => {
                let report = trademark::check(&application, &manual.entries, today);
                let quote = trademark::quote(&application, &report, None);
                let fields = trademark::sheet::fields(&application, &report, &quote);
                desk.enter_trademark_center(path, &fields, &specimen_files(root, &application)?)?;
                run.complete(step);
                save(&mut application, &run)?;
                println!(
                    "entry: stopped at the signature screen. After the lawyer submits, run \
                     `navigator project trademark file {} --serial <serial> --receipt <receipt.pdf>`",
                    path.display()
                );
                if submission.is_none() {
                    return Ok(());
                }
                continue;
            }
            FilingStep::Submission => {
                let Some(given) = submission.take() else {
                    println!(
                        "{}: waiting for the lawyer to submit; then run with --serial and --receipt",
                        path.display()
                    );
                    return Ok(());
                };
                record_submission(root, &slug, &mut application, &given, today)?;
            }
            FilingStep::Import => {
                let serial = application
                    .filed
                    .as_ref()
                    .and_then(|filed| filed.serial_number.clone())
                    .ok_or_else(|| anyhow!("no serial number is recorded"))?;
                let xml = desk.tsdr(&serial).await?;
                save(&mut application, &run)?;
                let imported = import(root, path, &xml, desk, today).await?;
                report(&imported, path);
                application = imported.application;
                println!("import: SN {serial}");
            }
            FilingStep::Task => open_status_task(path, &application, desk, today).await?,
            FilingStep::Invoice => {
                let report = trademark::check(&application, &manual.entries, today);
                let quote = trademark::quote(&application, &report, run.firm_fee_per_class);
                println!(
                    "invoice: review this draft, then send it with `navigator project invoice send <invoice id>`:\n  {}",
                    super::trademark::invoice_command(&quote)
                );
            }
        }
        run.complete(step);
        save(&mut application, &run)?;
    }
    println!("{}: the filing run is complete", path.display());
    Ok(())
}

/// The local bytes of every specimen, as checkout-relative paths. Refuses a
/// specimen whose bytes `project sync` has not brought down.
fn specimen_files(root: &Path, application: &TrademarkApplication) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for class in &application.classes {
        for specimen in &class.specimens {
            let pointer = specimen.path.trim();
            let slug = pointer
                .strip_prefix("blobs/")
                .and_then(|rest| {
                    rest.strip_suffix(".yaml")
                        .or_else(|| rest.strip_suffix(".yml"))
                })
                .ok_or_else(|| anyhow!("specimen `{pointer}` is not a Pointer under blobs/"))?;
            let relative = format!("{}/{slug}", crate::document_sync::DOCUMENT_DIRECTORY);
            if !root.join(&relative).is_file() {
                bail!(
                    "specimen bytes for `{pointer}` are not at {relative}; run `navigator project sync` first"
                );
            }
            files.push(relative);
        }
    }
    Ok(files)
}

/// One identification the USPTO accepted in a registered application.
#[derive(Debug, serde::Serialize)]
pub struct Wording {
    pub class: u8,
    pub identification: String,
    pub serial_number: String,
    pub source: String,
}

/// The wording of every registered application under `dir`: each
/// `trademarks/*.yaml` whose filed record carries a registration number.
pub fn accepted_wording(dir: &Path) -> Vec<Wording> {
    let mut found = Vec::new();
    for entry in walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_entry(|entry| {
            let name = entry.file_name().to_string_lossy();
            !(name.starts_with('.') && entry.depth() > 0) && name != "documents" && name != "target"
        })
        .filter_map(Result::ok)
    {
        let path = entry.path();
        let in_trademarks = path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|name| name == trademark::DIRECTORY);
        let yaml = path
            .extension()
            .is_some_and(|extension| extension == "yaml" || extension == "yml");
        if !(entry.file_type().is_file() && in_trademarks && yaml) {
            continue;
        }
        let Some(application) = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| trademark::parse_yaml(&raw).ok())
        else {
            continue;
        };
        let Some(filed) = application.filed.as_ref() else {
            continue;
        };
        if filed.registration_number.is_none() {
            continue;
        }
        let serial = filed.serial_number.clone().unwrap_or_default();
        for class in &application.classes {
            found.push(Wording {
                class: class.number,
                identification: class.identification.trim().to_string(),
                serial_number: serial.clone(),
                source: path.strip_prefix(dir).unwrap_or(path).display().to_string(),
            });
        }
    }
    found.sort_by(|left, right| {
        (left.class, &left.identification, &left.serial_number).cmp(&(
            right.class,
            &right.identification,
            &right.serial_number,
        ))
    });
    found.dedup_by(|left, right| {
        left.class == right.class && left.identification == right.identification
    });
    found
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn tsdr_is_read_with_the_api_key_header() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/casestatus/sn99000001/info.xml"))
            .and(header("USPTO-API-KEY", "synthetic-key"))
            .respond_with(ResponseTemplate::new(200).set_body_string("<Trademark/>"))
            .expect(1)
            .mount(&server)
            .await;
        let xml = super::fetch_tsdr(&server.uri(), "synthetic-key", "99000001")
            .await
            .unwrap();
        assert_eq!(xml, "<Trademark/>");
        assert!(super::fetch_tsdr(&server.uri(), "synthetic-key", "99-1")
            .await
            .is_err());
        let error = super::fetch_tsdr(&server.uri(), "synthetic-key", "99000002")
            .await
            .unwrap_err();
        assert!(error.to_string().contains("TSDR refused serial 99000002"));
    }

    #[tokio::test]
    async fn a_live_desk_hands_entry_to_the_lawyer_and_needs_the_tsdr_key() {
        let desk = super::Desk::new(None, Some("https://navigator.example.test".into()));
        assert!(matches!(desk, super::Desk::Live { .. }));
        desk.enter_trademark_center(
            std::path::Path::new("trademarks/sample.yaml"),
            &[],
            &["documents/specimen.png".into()],
        )
        .unwrap();
        if std::env::var_os(super::TSDR_KEY_ENV).is_none() {
            let error = desk.tsdr("99000001").await.unwrap_err();
            assert!(error.to_string().contains(super::TSDR_KEY_ENV));
        }
    }

    #[tokio::test]
    async fn a_sandbox_desk_reads_its_tsdr_copy_and_appends_each_write() {
        let dir = tempfile::tempdir().unwrap();
        let desk = super::Desk::new(Some(dir.path().to_path_buf()), None);
        let error = desk.tsdr("99000001").await.unwrap_err();
        assert!(error.to_string().contains("read sandbox TSDR record"));
        let due = chrono::NaiveDate::from_ymd_opt(2031, 1, 2).unwrap();
        desk.open_task("Check status", due, "Read TSDR")
            .await
            .unwrap();
        desk.queue_deadlines(vec![
            serde_json::json!({"title": "one"}),
            serde_json::json!({"title": "two"}),
        ])
        .await
        .unwrap();
        let tasks = std::fs::read_to_string(dir.path().join("tasks.jsonl")).unwrap();
        assert!(tasks.contains("\"due_on\":\"2031-01-02\""));
        let queued = std::fs::read_to_string(dir.path().join("deadline-review.jsonl")).unwrap();
        assert_eq!(queued.lines().count(), 2);
    }

    const APPLICATION: &str = "
mark:
  text: SAMPLEMARK
  type: standard_characters
owner:
  name: Sample Holdings LLC
  entity_type: limited liability company
  jurisdiction: Nevada
classes:
  - number: 9
    basis: use_in_commerce
    identification: Downloadable mobile applications for booking appointments
    first_use: 2025-01-15
    first_use_in_commerce: 2025-02-01
    specimens:
      - path: blobs/specimens/app-listing.png.yaml
        kind: app_store
        url: https://apps.example.com/samplemark
        accessed_on: 2026-11-30
";

    fn application() -> model::trademark::TrademarkApplication {
        model::trademark::parse_yaml(APPLICATION).unwrap()
    }

    #[test]
    fn a_submission_needs_a_digit_serial_and_stages_its_receipt_as_a_pdf_by_default() {
        let root = tempfile::tempdir().unwrap();
        let receipt = root.path().join("receipt");
        std::fs::write(&receipt, b"%PDF-1.4 receipt").unwrap();
        let day = chrono::NaiveDate::from_ymd_opt(2030, 3, 4).unwrap();
        let mut application = application();
        let bad = super::Submission {
            serial: "SN-1".into(),
            receipt: receipt.clone(),
        };
        let error = super::record_submission(root.path(), "sample", &mut application, &bad, day)
            .unwrap_err();
        assert!(error.to_string().contains("digits only"));
        let missing = super::Submission {
            serial: "99000001".into(),
            receipt: root.path().join("absent.pdf"),
        };
        assert!(
            super::record_submission(root.path(), "sample", &mut application, &missing, day)
                .is_err()
        );
        let given = super::Submission {
            serial: " 99000001 ".into(),
            receipt,
        };
        super::record_submission(root.path(), "sample", &mut application, &given, day).unwrap();
        let filed = application.filed.unwrap();
        assert_eq!(filed.serial_number.as_deref(), Some("99000001"));
        assert!(filed
            .receipt
            .unwrap()
            .ends_with("2030.03.04_sample-filing-receipt.pdf.yaml"));
    }

    #[test]
    fn specimens_must_be_pointers_whose_bytes_are_already_synced() {
        let root = tempfile::tempdir().unwrap();
        let mut application = application();
        let error = super::specimen_files(root.path(), &application).unwrap_err();
        assert!(error
            .to_string()
            .contains("run `navigator project sync` first"));
        let bytes = root.path().join("documents/specimens/app-listing.png");
        std::fs::create_dir_all(bytes.parent().unwrap()).unwrap();
        std::fs::write(&bytes, b"png").unwrap();
        assert_eq!(
            super::specimen_files(root.path(), &application).unwrap(),
            ["documents/specimens/app-listing.png"]
        );
        application.classes[0].specimens[0].path = "documents/app-listing.png".into();
        let error = super::specimen_files(root.path(), &application).unwrap_err();
        assert!(error.to_string().contains("is not a Pointer under blobs/"));
    }

    #[test]
    fn accepted_wording_reads_only_registered_applications_once_per_identification() {
        let dir = tempfile::tempdir().unwrap();
        let registered = format!(
            "{APPLICATION}filed:\n  serial_number: '99000001'\n  registration_number: '7000001'\n"
        );
        let write = |relative: &str, contents: &str| {
            let path = dir.path().join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        };
        write("trademarks/registered.yaml", &registered);
        write("matter/trademarks/again.yml", &registered);
        write("trademarks/pending.yaml", APPLICATION);
        write(
            "trademarks/filed.yaml",
            &format!("{APPLICATION}filed:\n  serial_number: '99000002'\n"),
        );
        write("trademarks/broken.yaml", "mark: [");
        write("trademarks/notes.txt", &registered);
        write("documents/trademarks/hidden.yaml", &registered);
        write(".cache/trademarks/hidden.yaml", &registered);
        let found = super::accepted_wording(dir.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].class, 9);
        assert_eq!(found[0].serial_number, "99000001");
    }

    #[test]
    fn a_staged_document_is_reused_only_for_identical_bytes() {
        let root = tempfile::tempdir().unwrap();
        let day = chrono::NaiveDate::from_ymd_opt(2030, 3, 4).unwrap();
        let later = chrono::NaiveDate::from_ymd_opt(2030, 3, 5).unwrap();
        let (first, written) =
            super::stage_document(root.path(), "receipt", "pdf", b"one", day).unwrap();
        assert!(written);
        assert!(first.ends_with("2030.03.04_receipt.pdf"));
        let (again, written) =
            super::stage_document(root.path(), "receipt", "pdf", b"one", later).unwrap();
        assert!(!written);
        assert_eq!(again, first);
        let (changed, written) =
            super::stage_document(root.path(), "receipt", "pdf", b"two", later).unwrap();
        assert!(written);
        assert!(changed.ends_with("2030.03.05_receipt.pdf"));
        assert_eq!(
            super::pointer_for(root.path(), &first),
            format!(
                "blobs/{}/2030.03.04_receipt.pdf.{}",
                super::RECORD_FOLDER,
                crate::document_sync::POINTER_EXTENSION
            )
        );
    }

    #[tokio::test]
    async fn the_live_desk_refuses_without_a_key_or_a_session() {
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        std::env::remove_var(super::TSDR_KEY_ENV);
        let desk = super::Desk::new(None, Some("http://127.0.0.1:9".into()));
        let error = desk.tsdr("99000001").await.unwrap_err();
        assert!(error.to_string().contains("--xml"), "{error}");
        let due = chrono::NaiveDate::from_ymd_opt(2030, 3, 4).unwrap();
        assert!(desk.open_task("Synthetic task", due, "Body").await.is_err());
        assert!(desk.queue_deadlines(Vec::new()).await.is_err());
        desk.enter_trademark_center(
            std::path::Path::new("trademarks/mark.yaml"),
            &[],
            &["specimen.png".into()],
        )
        .unwrap();
    }
}
