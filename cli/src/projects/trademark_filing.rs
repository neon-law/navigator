//! `navigator project trademark import`: bring a filed application's USPTO
//! record into the Project.
//!
//! Everything here is deterministic. The two places the run reaches outside
//! the checkout, TSDR and the Project's court-date review queue, sit behind
//! [`Desk`]: the live Navigator site and TSDR, or a sandbox directory that
//! stands in for both.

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
    let pointer = format!(
        "blobs/{}.{}",
        document
            .strip_prefix(root.join(crate::document_sync::DOCUMENT_DIRECTORY))
            .unwrap_or(&document)
            .display(),
        crate::document_sync::POINTER_EXTENSION
    );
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
    }
}
