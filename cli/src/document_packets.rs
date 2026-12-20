use std::collections::HashMap;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{ensure, Context, Result};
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

pub(crate) async fn export_preview(host: Option<&str>, project: &str, recipient: Uuid) -> ExitCode {
    report(
        async {
            let client = DocumentClient::connect(host, project).await?;
            let preview = client.handoff_preview(recipient).await?;
            println!("{}", serde_json::to_string_pretty(&preview)?);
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

    fn item(source: u128, review: Option<(u128, u128)>) -> FilingPacketItem {
        FilingPacketItem {
            source_revision: Uuid::from_u128(source),
            review: review.map(|(source, pdf)| FilingPacketReview {
                source_revision: Uuid::from_u128(source),
                pdf_revision: Uuid::from_u128(pdf),
            }),
        }
    }

    #[test]
    fn each_unready_packet_item_names_why_it_cannot_be_filed() {
        let documents = vec![
            document(1, "motion.md", None),
            document(2, "motion.docx", None),
            document(3, "exhibit.pdf", None),
            document(4, "exhibit.pdf", None),
        ];
        let inventory = Inventory::new(&documents);
        let entries = inventory
            .packet(FilingPacket {
                items: vec![
                    item(9, None),
                    item(1, None),
                    item(1, Some((2, 3))),
                    item(1, Some((1, 9))),
                    item(1, Some((1, 3))),
                    item(1, Some((1, 2))),
                    item(1, Some((1, 4))),
                ],
            })
            .unwrap();
        let readiness: Vec<_> = entries.into_iter().map(|entry| entry.readiness).collect();
        assert_eq!(
            readiness,
            [
                Readiness::SourceUnavailable,
                Readiness::NeedsReview,
                Readiness::NeedsReview,
                Readiness::ReviewedPdfUnavailable,
                Readiness::ReviewedPdfChanged,
                Readiness::ReviewedPdfUnavailable,
                Readiness::Ready,
            ]
        );
        assert!(inventory.packet(FilingPacket { items: vec![] }).is_err());
    }

    #[tokio::test]
    async fn the_packet_and_handoff_commands_read_the_project_inventory() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let project = Uuid::from_u128(77);
        let recipient = Uuid::from_u128(78);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": project, "code": "acme"}
            ])))
            .mount(&server)
            .await;
        let documents = serde_json::json!({"documents": [{
            "id": Uuid::from_u128(1), "slug": "motion.pdf", "filename": "motion.pdf",
            "byte_size": 10, "sha256_hex": "a".repeat(64),
            "inserted_at": "2026-12-10T12:00:00Z", "visibility": "internal"
        }]});
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/documents")))
            .and(query_param("firm_inventory", "true"))
            .respond_with(ResponseTemplate::new(200).set_body_json(documents))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/handoffs")))
            .and(query_param("recipient_person_id", recipient.to_string()))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"items": []})),
            )
            .mount(&server)
            .await;

        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready.yaml");
        let one = Uuid::from_u128(1);
        std::fs::write(
            &ready,
            format!("items:\n  - source_revision: {one}\n    review:\n      source_revision: {one}\n      pdf_revision: {one}\n"),
        )
        .unwrap();
        let unready = dir.path().join("unready.yaml");
        std::fs::write(&unready, format!("items:\n  - source_revision: {one}\n")).unwrap();
        assert_eq!(
            check_filing_packet(Some(&base), "acme", &ready).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            check_filing_packet(Some(&base), "acme", &unready).await,
            ExitCode::FAILURE
        );
        assert_ne!(
            check_filing_packet(Some(&base), "acme", &dir.path().join("absent.yaml")).await,
            ExitCode::SUCCESS
        );
        assert_eq!(
            export_preview(Some(&base), "acme", recipient).await,
            ExitCode::SUCCESS
        );
    }
}
