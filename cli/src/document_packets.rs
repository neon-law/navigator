use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::ExitCode;

use anyhow::{ensure, Context, Result};
use model::document_pointers::MatterFolder;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::remote::{self, DocumentClient, LiveDocumentSummary};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilingPacket {
    items: Vec<FilingPacketItem>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilingPacketItem {
    source_revision: Uuid,
    review: Option<FilingPacketReview>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilingPacketReview {
    source_revision: Uuid,
    pdf_revision: Uuid,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Readiness {
    SourceUnavailable,
    SourceChanged,
    NeedsReview,
    ReviewedPdfUnavailable,
    ReviewedPdfChanged,
    Ready,
}

#[derive(Serialize)]
struct FilingPacketEntry {
    position: usize,
    source_revision: Uuid,
    current_source_revision: Option<Uuid>,
    reviewed_pdf_revision: Option<Uuid>,
    readiness: Readiness,
}

#[derive(Serialize)]
struct ExportEntry<'a> {
    revision: Uuid,
    sha256: &'a str,
    filename: &'a str,
    slug: Option<&'a str>,
    folder: MatterFolder,
    visibility: &'a str,
    work_product: bool,
}

struct Inventory<'a> {
    revisions: HashMap<Uuid, &'a LiveDocumentSummary>,
    heads: HashMap<&'a str, Uuid>,
}

impl<'a> Inventory<'a> {
    fn new(documents: &'a [LiveDocumentSummary]) -> Self {
        let mut revisions = HashMap::new();
        let mut heads = HashMap::<&str, Uuid>::new();
        for document in documents {
            revisions.insert(document.id, document);
            if let Some(slug) = document.slug.as_deref() {
                let head = heads.entry(slug).or_insert(document.id);
                *head = (*head).max(document.id);
            }
        }
        Self { revisions, heads }
    }

    fn head(&self, revision: Uuid) -> Option<Uuid> {
        let slug = self.revisions.get(&revision)?.slug.as_deref()?;
        self.heads.get(slug).copied()
    }

    fn packet(&self, packet: FilingPacket) -> Result<Vec<FilingPacketEntry>> {
        ensure!(!packet.items.is_empty(), "filing packet has no items");
        Ok(packet
            .items
            .into_iter()
            .enumerate()
            .map(|(index, item)| {
                let current_source_revision = self.head(item.source_revision);
                let readiness = self.readiness(&item, current_source_revision);
                FilingPacketEntry {
                    position: index + 1,
                    source_revision: item.source_revision,
                    current_source_revision,
                    reviewed_pdf_revision: item.review.map(|review| review.pdf_revision),
                    readiness,
                }
            })
            .collect())
    }

    fn readiness(&self, item: &FilingPacketItem, current_source: Option<Uuid>) -> Readiness {
        let Some(current_source) = current_source else {
            return Readiness::SourceUnavailable;
        };
        if current_source != item.source_revision {
            return Readiness::SourceChanged;
        }
        let Some(review) = &item.review else {
            return Readiness::NeedsReview;
        };
        if review.source_revision != item.source_revision {
            return Readiness::NeedsReview;
        }
        let pdf = review.pdf_revision;
        let Some(current_pdf) = self.head(pdf) else {
            return Readiness::ReviewedPdfUnavailable;
        };
        if current_pdf != pdf {
            return Readiness::ReviewedPdfChanged;
        }
        let is_pdf = self.revisions.get(&pdf).is_some_and(|document| {
            document
                .filename
                .as_deref()
                .and_then(|name| Path::new(name).extension())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("pdf"))
        });
        if is_pdf {
            Readiness::Ready
        } else {
            Readiness::ReviewedPdfUnavailable
        }
    }

    fn export(&self, revisions: &[Uuid]) -> Result<Vec<ExportEntry<'a>>> {
        let mut seen = HashSet::new();
        revisions
            .iter()
            .map(|id| {
                ensure!(
                    seen.insert(id),
                    "revision {id} appears twice in the selection"
                );
                let document = self
                    .revisions
                    .get(id)
                    .with_context(|| format!("revision {id} is unavailable in this Project"))?;
                let filename = document
                    .filename
                    .as_deref()
                    .or(document.slug.as_deref())
                    .with_context(|| format!("revision {id} has no filename or slug"))?;
                let folder = MatterFolder::parse_checked_folder(document.folder.as_deref())?
                    .unwrap_or_else(|| {
                        MatterFolder::for_kind(document.kind.as_deref().unwrap_or_default())
                    });
                Ok(ExportEntry {
                    revision: *id,
                    sha256: &document.sha256_hex,
                    filename,
                    slug: document.slug.as_deref(),
                    folder,
                    visibility: &document.visibility,
                    work_product: folder
                        .as_str()
                        .starts_with(MatterFolder::WorkProduct.as_str()),
                })
            })
            .collect()
    }
}

fn report(result: Result<ExitCode>) -> ExitCode {
    match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error:#}");
            remote::exit_code_for(&error)
        }
    }
}

pub(crate) async fn check_filing_packet(
    host: Option<&str>,
    project: &str,
    manifest: &Path,
) -> ExitCode {
    report(
        async {
            let bytes = std::fs::read(manifest).context("read filing packet manifest")?;
            let packet = serde_yaml::from_slice(&bytes).context("parse filing packet manifest")?;
            let client = DocumentClient::connect(host, project).await?;
            let documents = client.list_firm_documents().await?;
            let entries = Inventory::new(&documents).packet(packet)?;
            println!("{}", serde_json::to_string_pretty(&entries)?);
            let ready = entries
                .iter()
                .all(|entry| entry.readiness == Readiness::Ready);
            Ok(if ready {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        }
        .await,
    )
}

pub(crate) async fn export_preview(
    host: Option<&str>,
    project: &str,
    revisions: &[Uuid],
) -> ExitCode {
    report(
        async {
            let client = DocumentClient::connect(host, project).await?;
            let documents = client.list_firm_documents().await?;
            let entries = Inventory::new(&documents).export(revisions)?;
            println!("{}", serde_json::to_string_pretty(&entries)?);
            Ok(ExitCode::SUCCESS)
        }
        .await,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn document(id: u128, name: &str, folder: Option<&str>) -> LiveDocumentSummary {
        serde_json::from_value(serde_json::json!({
            "id": Uuid::from_u128(id),
            "slug": name,
            "filename": name,
            "byte_size": 10,
            "sha256_hex": "a".repeat(64),
            "inserted_at": "2026-12-10T12:00:00Z",
            "visibility": "internal",
            "folder": folder,
        }))
        .unwrap()
    }

    fn packet() -> FilingPacket {
        FilingPacket {
            items: vec![
                FilingPacketItem {
                    source_revision: Uuid::from_u128(2),
                    review: Some(FilingPacketReview {
                        source_revision: Uuid::from_u128(2),
                        pdf_revision: Uuid::from_u128(2),
                    }),
                },
                FilingPacketItem {
                    source_revision: Uuid::from_u128(1),
                    review: Some(FilingPacketReview {
                        source_revision: Uuid::from_u128(1),
                        pdf_revision: Uuid::from_u128(3),
                    }),
                },
            ],
        }
    }

    #[test]
    fn replacement_draft_invalidates_the_previously_reviewed_pdf_in_packet_order() {
        let mut documents = vec![
            document(1, "motion.md", None),
            document(2, "cover.pdf", None),
            document(3, "motion.pdf", None),
        ];
        let initial = Inventory::new(&documents).packet(packet()).unwrap();
        assert!(initial
            .iter()
            .all(|entry| entry.readiness == Readiness::Ready));

        documents.insert(0, document(4, "motion.md", None));
        let updated = Inventory::new(&documents).packet(packet()).unwrap();
        assert_eq!(updated[0].source_revision, Uuid::from_u128(2));
        assert_eq!(updated[0].readiness, Readiness::Ready);
        assert_eq!(updated[1].position, 2);
        assert_eq!(updated[1].readiness, Readiness::SourceChanged);
        assert_eq!(updated[1].current_source_revision, Some(Uuid::from_u128(4)));
        assert_eq!(updated[1].reviewed_pdf_revision, Some(Uuid::from_u128(3)));

        let mut revised_manifest = packet();
        revised_manifest.items[1].source_revision = Uuid::from_u128(4);
        let revised = Inventory::new(&documents).packet(revised_manifest).unwrap();
        assert_eq!(revised[1].readiness, Readiness::NeedsReview);
    }

    #[test]
    fn export_previews_the_exact_selected_revision_and_flags_work_product() {
        let documents = [
            document(1, "memo.pdf", Some("Work Product/Research (Work Product)")),
            document(2, "memo.pdf", Some("Work Product/Research (Work Product)")),
            document(3, "order.pdf", Some("Docket Filings")),
        ];
        let inventory = Inventory::new(&documents);
        let selected = [Uuid::from_u128(3), Uuid::from_u128(1)];
        let rows = inventory.export(&selected).unwrap();
        assert_eq!(rows[0].filename, "order.pdf");
        assert!(!rows[0].work_product);
        assert_eq!(rows[1].filename, "memo.pdf");
        assert_eq!(rows[1].revision, selected[1]);
        assert!(rows[1].work_product);
        assert!(inventory.export(&[Uuid::from_u128(4)]).is_err());
    }
}
