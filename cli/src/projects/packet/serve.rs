//! `navigator project packet serve <folder> [--dry-run] [--served-on …]`:
//! which recipient receives which paper, by what method and at what
//! address, before anything is served.
//!
//! The matrix is one row per recipient and one column per filed paper. A
//! recipient the manifest lists at two addresses is flagged, so a second
//! address is a decision rather than an oversight. The declaration of
//! service is composed from the same rows. Without `--dry-run`, after
//! service, each cell becomes one `navigator project service add` record.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{anyhow, bail, Result};
use chrono::NaiveDate;
use model::project_service::ServiceMethod;
use serde::Serialize;

use super::profile::Profile;
use super::{filed_papers, scan, Manifest, Paper};

/// One recipient's service of one paper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Delivery {
    pub method: ServiceMethod,
    pub address: String,
}

/// One recipient's row.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    pub recipient: String,
    pub counsel_for: Option<String>,
    pub role: Option<String>,
    /// One cell per paper, in column order: every delivery of it.
    pub cells: Vec<Vec<Delivery>>,
}

/// The recipient-by-paper matrix.
#[derive(Debug, Clone, Serialize)]
pub struct Matrix {
    pub papers: Vec<String>,
    #[serde(skip)]
    pub paths: Vec<PathBuf>,
    pub rows: Vec<Row>,
    /// One line per recipient listed at more than one address.
    pub conflicts: Vec<String>,
}

/// Build the matrix for `papers` from `manifest`.
pub fn matrix(manifest: &Manifest, papers: &[&Paper]) -> Result<Matrix> {
    let titles: Vec<&str> = papers.iter().map(|paper| paper.title.as_str()).collect();
    let mut rows: Vec<Row> = Vec::new();
    for recipient in &manifest.recipients {
        for title in &recipient.papers {
            if !titles.contains(&title.as_str()) {
                bail!(
                    "recipient `{}` names paper `{title}`, which the packet does not file; the papers are {}",
                    recipient.name,
                    titles.join(", ")
                );
            }
        }
        let index = if let Some(index) = rows.iter().position(|row| {
            row.recipient == recipient.name
                && (manifest.new_case.is_none()
                    || (row.role == recipient.role && row.counsel_for == recipient.counsel_for))
        }) {
            index
        } else {
            rows.push(Row {
                recipient: recipient.name.clone(),
                counsel_for: recipient.counsel_for.clone(),
                role: manifest.new_case.as_ref().and(recipient.role.clone()),
                cells: vec![Vec::new(); papers.len()],
            });
            rows.len() - 1
        };
        let row = &mut rows[index];
        if row.counsel_for.is_none() {
            row.counsel_for.clone_from(&recipient.counsel_for);
        }
        for (column, title) in titles.iter().enumerate() {
            if recipient.papers.is_empty() || recipient.papers.iter().any(|paper| paper == title) {
                let delivery = Delivery {
                    method: recipient.method,
                    address: recipient.address.clone(),
                };
                if !row.cells[column].contains(&delivery) {
                    row.cells[column].push(delivery);
                }
            }
        }
    }
    let conflicts = manifest_conflicts(manifest);
    Ok(Matrix {
        papers: titles.iter().map(|title| (*title).to_string()).collect(),
        paths: papers.iter().map(|paper| paper.path.clone()).collect(),
        rows,
        conflicts,
    })
}

fn manifest_conflicts(manifest: &Manifest) -> Vec<String> {
    let mut conflicts = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for recipient in &manifest.recipients {
        if seen.contains(&recipient.name.as_str()) {
            continue;
        }
        seen.push(&recipient.name);
        let mut addresses: Vec<String> = manifest
            .recipients
            .iter()
            .filter(|other| other.name == recipient.name)
            .map(|other| format!("{} ({})", other.address, other.method.as_str()))
            .collect();
        addresses.sort_unstable();
        addresses.dedup();
        if addresses.len() > 1 {
            conflicts.push(format!(
                "{} is listed at {} addresses: {}; serve each on purpose, or remove the stale one",
                recipient.name,
                addresses.len(),
                addresses.join("; ")
            ));
        }
    }
    conflicts
}

impl Matrix {
    /// The matrix as a table: recipients down, papers across.
    #[must_use]
    pub fn table(&self) -> String {
        let mut table = comfy_table::Table::new();
        let mut header = vec!["Recipient".to_string()];
        header.extend(self.papers.iter().cloned());
        table.set_header(header);
        for row in &self.rows {
            let name = match &row.role {
                Some(role) => format!("{} ({role})", row.recipient),
                None => row.recipient.clone(),
            };
            let mut cells = vec![name];
            cells.extend(row.cells.iter().map(|deliveries| {
                deliveries
                    .iter()
                    .map(|delivery| format!("{}: {}", delivery.method.as_str(), delivery.address))
                    .collect::<Vec<_>>()
                    .join("\n")
            }));
            table.add_row(cells);
        }
        table.to_string()
    }

    /// The declaration of service, in Markdown, made under `profile`'s law.
    #[must_use]
    pub fn declaration(
        &self,
        manifest: &Manifest,
        profile: &Profile,
        served_on: Option<NaiveDate>,
    ) -> Option<String> {
        let declarant = manifest.declarant.as_ref()?;
        let date = served_on.map_or_else(
            || "__________".into(),
            |date| date.format("%B %-d, %Y").to_string(),
        );
        let mut out = String::new();
        let _ = writeln!(out, "## DECLARATION OF SERVICE\n");
        let _ = writeln!(
            out,
            "I, {}, declare: I am over the age of eighteen years and not a party to this action. My business \
             address is {}. On {date}, I served the documents named below on each person listed, by the method \
             and at the address stated:\n",
            declarant.name, declarant.business_address
        );
        for row in &self.rows {
            let counsel = row
                .counsel_for
                .as_deref()
                .map(|party| format!(", counsel for {party}"))
                .unwrap_or_default();
            let _ = writeln!(out, "- **{}**{counsel}:", row.recipient);
            let mut by_delivery: Vec<(&Delivery, Vec<&str>)> = Vec::new();
            for (column, deliveries) in row.cells.iter().enumerate() {
                for delivery in deliveries {
                    match by_delivery.iter_mut().find(|(known, _)| *known == delivery) {
                        Some((_, papers)) => papers.push(&self.papers[column]),
                        None => by_delivery.push((delivery, vec![&self.papers[column]])),
                    }
                }
            }
            for (delivery, papers) in by_delivery {
                let _ = writeln!(
                    out,
                    "  - {} to {}: {}.",
                    delivery.method.delivery_phrase(),
                    delivery.address,
                    papers
                        .iter()
                        .map(|title| title_case(title))
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
        }
        let _ = writeln!(
            out,
            "\nI declare under penalty of perjury under the laws of {} that the foregoing is true and correct. \
             Executed on __________ at {}.\n",
            profile.jurisdiction, declarant.executed_at
        );
        let _ = writeln!(out, "{}\n", declarant.name);
        Some(out)
    }
}

/// `motion-to-modify` as a paper's title: `Motion to Modify`.
fn title_case(kebab: &str) -> String {
    const SMALL: [&str; 9] = ["a", "an", "and", "for", "in", "of", "on", "the", "to"];
    kebab
        .split('-')
        .enumerate()
        .map(|(index, word)| {
            if index > 0 && SMALL.contains(&word) {
                word.to_string()
            } else {
                let mut chars = word.chars();
                chars
                    .next()
                    .map(|first| first.to_uppercase().chain(chars).collect())
                    .unwrap_or_default()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// A paper's path below `documents/`, as `project service add --slug` takes it.
fn slug_of(path: &Path) -> Result<String> {
    let components: Vec<_> = path.components().collect();
    let at = components
        .iter()
        .rposition(|component| component.as_os_str() == crate::document_sync::DOCUMENT_DIRECTORY)
        .ok_or_else(|| anyhow!("{} is not below a checkout's documents/", path.display()))?;
    let below: PathBuf = components[at + 1..].iter().collect();
    crate::document_sync::slash_path(&below)
}

/// What `packet serve` was asked to do.
pub struct Request<'a> {
    pub folder: &'a Path,
    pub dry_run: bool,
    pub served_on: Option<NaiveDate>,
    /// Write the declaration here instead of printing it.
    pub out: Option<&'a Path>,
    pub host: Option<&'a str>,
}

/// `navigator project packet serve`.
pub async fn run(request: Request<'_>) -> ExitCode {
    super::finish("serve", serve(request).await)
}

async fn serve(request: Request<'_>) -> Result<ExitCode> {
    let folder = super::resolve_folder(request.folder)?;
    let manifest = Manifest::read(&folder)?;
    if manifest.recipients.is_empty() {
        bail!(
            "{} names no recipients",
            folder.join(super::MANIFEST).display()
        );
    }
    if let Some(case) = &manifest.new_case {
        return assemble_initial(&folder, &manifest, case, &request);
    }
    let profile = Profile::named(manifest.court.as_deref())?;
    let papers = scan(&folder)?;
    let matrix = matrix(&manifest, &filed_papers(&papers))?;
    println!(
        "{} recipient(s) x {} paper(s)",
        matrix.rows.len(),
        matrix.papers.len()
    );
    println!("{}", matrix.table());
    for conflict in &matrix.conflicts {
        println!("conflict: {conflict}");
    }
    if !request.dry_run && request.served_on.is_none() {
        bail!("pass --served-on YYYY-MM-DD: the date service was made");
    }
    match matrix.declaration(&manifest, &profile, request.served_on) {
        Some(declaration) => match request.out {
            Some(out) => {
                std::fs::write(out, &declaration)?;
                println!("wrote the declaration of service to {}", out.display());
            }
            None => println!("\n{declaration}"),
        },
        None => println!(
            "add `declarant:` to {} to compose the declaration of service",
            super::MANIFEST
        ),
    }
    if request.dry_run {
        println!("dry run: no service was recorded");
        return Ok(ExitCode::SUCCESS);
    }
    let served_on = request
        .served_on
        .ok_or_else(|| anyhow!("pass --served-on YYYY-MM-DD: the date service was made"))?;
    if !matrix.conflicts.is_empty() {
        bail!(
            "settle each address conflict in {} before recording service",
            super::MANIFEST
        );
    }
    let declarant = manifest.declarant.as_ref().ok_or_else(|| {
        anyhow!(
            "add `declarant:` to {}: a Service record names who served",
            super::MANIFEST
        )
    })?;
    let mut recorded = 0;
    for row in &matrix.rows {
        for (column, deliveries) in row.cells.iter().enumerate() {
            for delivery in deliveries {
                let new = crate::projects::service::NewService {
                    slug: Some(slug_of(&matrix.paths[column])?),
                    recipient: row.recipient.clone(),
                    counsel_for: row.counsel_for.clone(),
                    method: delivery.method.as_str().to_string(),
                    served_on: served_on.format("%Y-%m-%d").to_string(),
                    address: delivery.address.clone(),
                    declarant: declarant.name.clone(),
                    ..Default::default()
                };
                crate::projects::service::record(request.host, None, &new).await?;
                recorded += 1;
            }
        }
    }
    println!("recorded {recorded} service record(s); run `navigator project sync` to write them to each pointer");
    Ok(ExitCode::SUCCESS)
}

fn assemble_initial(
    folder: &Path,
    manifest: &Manifest,
    case: &super::clark::NewCase,
    request: &Request<'_>,
) -> Result<ExitCode> {
    if !request.dry_run || request.served_on.is_some() {
        bail!("assemble initial service with --dry-run. After the server reports delivery, record each delivery with project service add --document");
    }
    if manifest.recipients.iter().any(|recipient| {
        recipient
            .role
            .as_deref()
            .is_none_or(|role| role.trim().is_empty())
    }) {
        bail!("record each initial service recipient's capacity in packet.yaml");
    }
    let approved = super::clark::service_papers(folder, case)?;
    let papers = approved.iter().map(|(paper, _)| paper).collect::<Vec<_>>();
    let matrix = matrix(manifest, &papers)?;
    println!("{}", matrix.table());
    for conflict in &matrix.conflicts {
        println!("conflict: {conflict}");
    }
    for (paper, asset) in &approved {
        println!("{} · {} · Asset {asset}", paper.title, paper.path.display());
    }
    if let Some(output) = request.out {
        let parent = output
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or(Path::new("."))
            .canonicalize()?;
        if !parent.starts_with(folder.join(super::clark::EVIDENCE)) || !matrix.conflicts.is_empty()
        {
            bail!("use a new directory inside .clark-filing and resolve address conflicts before assembly");
        }
        let temporary = tempfile::tempdir_in(&parent)?;
        for (index, row) in matrix.rows.iter().enumerate() {
            let directory = temporary.path().join(format!("recipient-{}", index + 1));
            std::fs::create_dir(&directory)?;
            println!(
                "recipient-{} · {} · {}",
                index + 1,
                row.recipient,
                row.role.as_deref().unwrap_or_default()
            );
            for (column, deliveries) in row.cells.iter().enumerate() {
                if !deliveries.is_empty() {
                    let paper = &approved[column].0;
                    std::fs::copy(&paper.path, directory.join(format!("{}.pdf", paper.title)))?;
                }
            }
        }
        // Reserve the destination before moving the complete assembly into it.
        std::fs::create_dir(output)?;
        std::fs::rename(temporary.path(), output)?;
        println!("Assembled reviewed court returns in {}", output.display());
    }
    println!("Proof pending until the server reports actual delivery");
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::packet;
    use super::*;

    #[test]
    fn the_acceptance_packet_is_a_two_by_five_matrix_with_one_conflict() {
        let dir = packet();
        let manifest = Manifest::read(dir.path()).unwrap();
        let papers = scan(dir.path()).unwrap();
        let matrix = matrix(&manifest, &filed_papers(&papers)).unwrap();
        assert_eq!((matrix.rows.len(), matrix.papers.len()), (2, 5));
        assert_eq!(matrix.conflicts.len(), 1);
        assert!(matrix.conflicts[0].starts_with("Opposing Counsel is listed at 2 addresses"));
        assert_eq!(
            matrix.rows[0].cells[0].len(),
            2,
            "both addresses are served"
        );
        let declaration = matrix
            .declaration(
                &manifest,
                &Profile::named(None).unwrap(),
                NaiveDate::from_ymd_opt(2026, 12, 10),
            )
            .unwrap();
        assert!(declaration.contains("**Opposing Counsel**, counsel for Respondent"));
        assert!(declaration.contains("by electronic service to counsel@example.com: Declaration of Petitioner; Motion to Modify;"));
        assert!(declaration.contains("On December 10, 2026, I served"));
        assert!(declaration.contains("Executed on __________ at Sampleton."));
        let planned = matrix
            .declaration(&manifest, &Profile::named(None).unwrap(), None)
            .unwrap();
        assert!(planned.contains("On __________, I served"));
        assert!(planned.contains("Executed on __________ at Sampleton."));
    }

    #[test]
    fn a_recipient_naming_an_unknown_paper_is_refused() {
        let dir = packet();
        let mut manifest = Manifest::read(dir.path()).unwrap();
        manifest.recipients[0].papers = vec!["no-such-paper".into()];
        let papers = scan(dir.path()).unwrap();
        assert!(matrix(&manifest, &filed_papers(&papers)).is_err());
    }

    #[test]
    fn separated_duplicate_addresses_count_once_in_the_service_matrix() {
        let dir = packet();
        let mut manifest = Manifest::read(dir.path()).unwrap();
        manifest.recipients.push(manifest.recipients[0].clone());
        let papers = scan(dir.path()).unwrap();
        let matrix = matrix(&manifest, &filed_papers(&papers)).unwrap();
        assert_eq!(matrix.rows[0].cells[0].len(), 2);
        assert!(matrix.conflicts[0].starts_with("Opposing Counsel is listed at 2 addresses"));
    }

    #[test]
    fn a_paper_is_served_by_its_path_below_documents() {
        assert_eq!(
            slug_of(Path::new(
                "/c/documents/Work Product/Motions (Work Product)/M/File-Ready/a.pdf"
            ))
            .unwrap(),
            "Work Product/Motions (Work Product)/M/File-Ready/a.pdf"
        );
        assert!(slug_of(Path::new("/tmp/a.pdf")).is_err());
    }

    fn request(folder: &Path) -> Request<'_> {
        Request {
            folder,
            dry_run: true,
            served_on: None,
            out: None,
            host: None,
        }
    }

    #[tokio::test]
    async fn a_dry_run_writes_the_declaration_and_records_nothing() {
        let dir = packet();
        let out = dir.path().join("declaration.md");
        let outcome = serve(Request {
            out: Some(&out),
            ..request(dir.path())
        })
        .await
        .unwrap();
        assert_eq!(outcome, ExitCode::SUCCESS);
        let declaration = std::fs::read_to_string(&out).unwrap();
        assert!(
            declaration.contains("On __________, I served"),
            "{declaration}"
        );
        assert_eq!(run(request(dir.path())).await, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn recording_service_needs_a_date_and_settled_addresses() {
        let dir = packet();
        let undated = serve(Request {
            dry_run: false,
            ..request(dir.path())
        })
        .await
        .unwrap_err();
        assert!(undated.to_string().contains("--served-on"), "{undated:#}");
        let conflicted = serve(Request {
            dry_run: false,
            served_on: NaiveDate::from_ymd_opt(2026, 12, 10),
            ..request(dir.path())
        })
        .await
        .unwrap_err();
        assert!(
            conflicted
                .to_string()
                .contains("settle each address conflict"),
            "{conflicted:#}"
        );
    }

    #[tokio::test]
    async fn recording_names_the_declarant_and_each_paper_below_documents() {
        let dir = packet();
        let manifest_path = dir.path().join(super::super::MANIFEST);
        let recipients = "recipients:\n  - name: Opposing Counsel\n    role: opposing_counsel\n    method: mail\n    address: 100 Sample Street, Sampleton\n";
        std::fs::write(&manifest_path, recipients).unwrap();
        let record = || {
            serve(Request {
                dry_run: false,
                served_on: NaiveDate::from_ymd_opt(2026, 12, 10),
                ..request(dir.path())
            })
        };
        let unnamed = record().await.unwrap_err();
        assert!(
            unnamed.to_string().contains("add `declarant:`"),
            "{unnamed:#}"
        );
        let declarant = "declarant:\n  name: Pat Sample\n  business_address: 300 Sample Road, Sampleton\n  executed_at: Sampleton\n";
        std::fs::write(&manifest_path, format!("{recipients}{declarant}")).unwrap();
        let outside = record().await.unwrap_err();
        assert!(
            outside
                .to_string()
                .contains("is not below a checkout's documents/"),
            "{outside:#}"
        );
    }

    #[tokio::test]
    async fn a_packet_without_recipients_or_declarant_is_refused_or_prompted() {
        let dir = packet();
        let manifest_path = dir.path().join(super::super::MANIFEST);
        let original = std::fs::read_to_string(&manifest_path).unwrap();
        let without_declarant = &original[..original.find("declarant:").unwrap()];
        std::fs::write(&manifest_path, without_declarant).unwrap();
        assert!(Manifest::read(dir.path()).unwrap().declarant.is_none());
        assert_eq!(serve(request(dir.path())).await.unwrap(), ExitCode::SUCCESS);
        std::fs::write(&manifest_path, "recipients: []\n").unwrap();
        let error = serve(request(dir.path())).await.unwrap_err();
        assert!(
            error.to_string().contains("names no recipients"),
            "{error:#}"
        );
    }

    /// A packet of two papers and one settled recipient, below a checkout's
    /// `documents/`, so each paper has a slug.
    fn filed_packet(recipients: &str) -> (tempfile::TempDir, std::path::PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("documents/Motions/M");
        for name in ["2026.12.01_motion.pdf", "2026.12.01_declaration.pdf"] {
            let paper = folder.join("File-Ready").join(name);
            std::fs::create_dir_all(paper.parent().unwrap()).unwrap();
            std::fs::write(paper, b"%PDF-1.4 synthetic").unwrap();
        }
        let declarant = "declarant:\n  name: Pat Sample\n  business_address: 300 Sample Road, Sampleton\n  executed_at: Sampleton\n";
        std::fs::write(
            folder.join(super::super::MANIFEST),
            format!("{recipients}{declarant}"),
        )
        .unwrap();
        (root, folder)
    }

    /// Each recipient and paper becomes one Service record; conflicts and a
    /// missing service date stop before the first one.
    #[tokio::test]
    async fn recording_posts_one_service_record_per_paper_and_recipient() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::recording_posts_one_service_record_per_paper_and_recipient"
        )) {
            return;
        }
        let id = uuid::Uuid::now_v7();
        let (server, _login) =
            crate::projects::test_login::site(serde_json::json!([{"id": id, "code": "acme"}]))
                .await;
        let host = server.uri();
        let mail = "recipients:\n  - name: Opposing Counsel\n    role: opposing_counsel\n    method: mail\n    address: 100 Sample Street, Sampleton\n";
        let (root, folder) = filed_packet(mail);
        std::fs::write(
            root.path().join("navigator.yaml"),
            format!("project:\n  host: {host}\n  name: acme\n"),
        )
        .unwrap();
        std::env::set_current_dir(root.path()).unwrap();
        let service = wiremock::Mock::given(wiremock::matchers::method("POST"))
            .and(wiremock::matchers::path(format!(
                "/app/api/projects/{id}/service"
            )))
            .respond_with(
                wiremock::ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": id})),
            )
            .mount_as_scoped(&server)
            .await;
        let record = || Request {
            dry_run: false,
            served_on: NaiveDate::from_ymd_opt(2026, 12, 10),
            host: Some(&host),
            ..request(&folder)
        };
        let recorded = serve(record()).await;
        assert_eq!(service.received_requests().await.len(), 2, "{recorded:?}");
        assert_eq!(recorded.unwrap(), ExitCode::SUCCESS);
        drop(service);
        assert!(serve(record()).await.is_err());
    }

    /// Initial service is assembled only as a dry run, with every recipient's
    /// capacity recorded.
    #[tokio::test]
    async fn initial_service_needs_a_dry_run_and_each_recipients_capacity() {
        let initial = "court: wa-clark-superior\nnew_case:\n  cover_sheet: cover.pdf\n  initiating_paper: petition.pdf\n  initial_papers: [petition]\n  service_papers: [petition]\n";
        let party = "recipients:\n  - name: Synthetic Recipient\n    method: personal\n    address: 100 Sample Street, Sampleton\n";
        let (_root, folder) = filed_packet(&format!("{initial}{party}"));
        let error = serve(Request {
            dry_run: false,
            ..request(&folder)
        })
        .await
        .unwrap_err();
        assert!(error.to_string().contains("--dry-run"), "{error:#}");
        let error = serve(request(&folder)).await.unwrap_err();
        assert!(error.to_string().contains("capacity"), "{error:#}");
    }
}
