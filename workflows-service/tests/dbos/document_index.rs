//! Emailed files become searchable: a text PDF, an image-only scan, and a
//! photo are read by a real worker, with real OCR and a synthetic model.
//!
//! The model double places a text by the few words it knows. It proves the
//! vectors are stored, filtered, and ranked; it says nothing about how well a
//! real embedding model ranks a paraphrase.

use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use cloud::{EmbeddingTask, StaticTokenSource, StorageService};
use serde_json::{json, Value};
use store::application_store::ApplicationStore;
use store::document_index::{self, Entry, Filter};
use store::documents::{DocumentIdentity, IngestArgs, MailProvenance};
use store::firm_assumptions::{self as keys, NewFirmAssumption};
use store::postgres::PostgresDb;
use store::test_support::{seed_firm_with_new_brand, seed_project_on_firm, MemoryStorage};
use uuid::Uuid;
use wiremock::matchers::path_regex;
use wiremock::{Mock, MockServer, Request, ResponseTemplate};
use workflows::document_models::DocumentModels;
use workflows_service::document_index::{register, Reader};

use crate::support::application_process::database;
use crate::support::{APP_VERSION, DEADLINE};

const SCAN: [&str; 3] = [
    "This lease covers the apartment on the second floor.",
    "The tenant may keep one vehicle in garage stall seven.",
    "Rent is due on the first day of each month.",
];

/// A PDF with one line of real text on each page.
fn text_pdf(lines: &[&str]) -> Vec<u8> {
    use lopdf::content::{Content, Operation};
    use lopdf::{dictionary, Document, Object, Stream};
    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let font = pdf.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let kids: Vec<Object> = lines
        .iter()
        .map(|line| {
            let content = Content {
                operations: vec![
                    Operation::new("BT", vec![]),
                    Operation::new("Tf", vec!["F1".into(), 18.into()]),
                    Operation::new("Td", vec![60.into(), 600.into()]),
                    Operation::new("Tj", vec![Object::string_literal(*line)]),
                    Operation::new("ET", vec![]),
                ],
            };
            let content = pdf.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
            pdf.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => content,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            })
            .into()
        })
        .collect();
    finish(pdf, pages, kids)
}

fn finish(mut pdf: lopdf::Document, pages: lopdf::ObjectId, kids: Vec<lopdf::Object>) -> Vec<u8> {
    use lopdf::dictionary;
    let count = i64::try_from(kids.len()).unwrap();
    pdf.objects.insert(
        pages,
        dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => count }.into(),
    );
    let catalog = pdf.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    pdf.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).unwrap();
    bytes
}

/// Photograph each page of `pdf`.
fn photos(pdf: &[u8]) -> Vec<Vec<u8>> {
    let scratch = tempfile::tempdir().unwrap();
    let input = scratch.path().join("in.pdf");
    std::fs::write(&input, pdf).unwrap();
    let status = Command::new("pdftoppm")
        .args(["-jpeg", "-r", "150"])
        .arg(&input)
        .arg(scratch.path().join("page"))
        .status()
        .unwrap();
    assert!(status.success());
    let mut files: Vec<_> = std::fs::read_dir(scratch.path())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "jpg"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| std::fs::read(path).unwrap())
        .collect()
}

/// A PDF whose pages are photos: no text layer.
fn scanned_pdf(lines: &[&str]) -> Vec<u8> {
    use lopdf::{dictionary, Document, Object, Stream};
    let mut pdf = Document::with_version("1.5");
    let pages = pdf.new_object_id();
    let kids: Vec<Object> = photos(&text_pdf(lines))
        .into_iter()
        .map(|photo| {
            let image = pdf.add_object(Stream::new(
                dictionary! {
                    "Type" => "XObject", "Subtype" => "Image", "Width" => 1275, "Height" => 1650,
                    "ColorSpace" => "DeviceRGB", "BitsPerComponent" => 8, "Filter" => "DCTDecode",
                },
                photo,
            ));
            let content = pdf.add_object(Stream::new(
                dictionary! {},
                b"q 612 0 0 792 0 0 cm /Im0 Do Q".to_vec(),
            ));
            pdf.add_object(dictionary! {
                "Type" => "Page", "Parent" => pages, "Contents" => content,
                "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
                "Resources" => dictionary! { "XObject" => dictionary! { "Im0" => image } },
            })
            .into()
        })
        .collect();
    finish(pdf, pages, kids)
}

/// Stand-in embeddings: one axis per idea, by the words that carry it.
fn place(text: &str) -> [f32; 4] {
    let text = text.to_lowercase();
    let holds = |words: &[&str]| f32::from(u8::from(words.iter().any(|word| text.contains(word))));
    [
        holds(&["vehicle", "garage", "car ", "park"]),
        holds(&["rent", "owed", "pay"]),
        holds(&["apartment", "home"]),
        0.1,
    ]
}

async fn model() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(path_regex(
        "/locations/us-west4/publishers/google/models/embed-test:predict$",
    ))
    .respond_with(|request: &Request| {
        let body: Value = request.body_json().unwrap();
        let text = body["instances"][0]["content"].as_str().unwrap();
        ResponseTemplate::new(200).set_body_json(json!({
            "predictions": [{ "embeddings": { "values": place(text) } }]
        }))
    })
    .mount(&server)
    .await;
    Mock::given(path_regex("models/summary-test:generateContent$"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "candidates": [{ "content": { "parts": [{ "text": json!({
                "summary": "A model wrote this.", "parties": ["Synthetic Tenant"]
            }).to_string() }] } }]
        })))
        .mount(&server)
        .await;
    server
}

struct Matter {
    pg: PostgresDb,
    store: ApplicationStore,
    storage: Arc<dyn StorageService>,
    project: Uuid,
}

impl Matter {
    async fn file(&self, slug: &str, content_type: &str, visibility: &str, bytes: &[u8]) {
        store::assets::file_revision_with_provenance(
            &self.store,
            &self.storage,
            &IngestArgs {
                project_id: self.project,
                source: store::documents::source::EMAIL,
                filename: slug,
                kind: "unclassified",
                content_type,
                description: None,
                visibility,
                secondary_storage_key: None,
            },
            &DocumentIdentity {
                slug: Some(slug),
                ..DocumentIdentity::default()
            },
            &MailProvenance {
                message_id: "synthetic-message",
                sender: "the synthetic sender",
                received_at: "2026-03-04T12:00:00Z",
                subject: "Synthetic lease",
            },
            bytes,
        )
        .await
        .unwrap();
    }

    async fn index(&self, client: bool) -> Vec<Entry> {
        document_index::list(&self.pg, self.project, client, &Filter::default())
            .await
            .unwrap()
    }

    /// Wait until the worker has answered every request.
    async fn settled(&self) -> Vec<Entry> {
        let settled = tokio::time::timeout(DEADLINE, async {
            loop {
                let waiting = document_index::requested(&self.pg, 1).await.unwrap();
                if waiting.is_empty() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            }
        })
        .await;
        let rows = self.index(false).await;
        assert!(settled.is_ok(), "unread documents: {rows:#?}");
        rows
    }
}

async fn choose(pg: &PostgresDb, firm: Uuid, person: Uuid, key: &str, value: Value) {
    let assumption = NewFirmAssumption {
        key: key.into(),
        value,
        reason: None,
    };
    keys::set(pg, firm, person, &assumption).await.unwrap();
}

fn find<'a>(rows: &'a [Entry], slug: &str) -> &'a Entry {
    rows.iter()
        .find(|row| row.slug.as_deref() == Some(slug))
        .unwrap_or_else(|| panic!("the index lists {slug}"))
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn emailed_files_are_transcribed_indexed_and_found_by_meaning() {
    let Some(db) = database().await else {
        return;
    };
    let pg = PostgresDb::application().await.unwrap();
    let store = ApplicationStore::uninitialized();
    let (firm, lawyer) = seed_firm_with_new_brand(&store, "neon").await;
    let project = seed_project_on_firm(&store, Some(firm), "Synthetic lease")
        .await
        .id;
    let model = model().await;
    choose(
        &pg,
        firm,
        lawyer,
        keys::DOCUMENT_MODEL_LOCATION,
        json!("us-west4"),
    )
    .await;
    choose(
        &pg,
        firm,
        lawyer,
        keys::DOCUMENT_EMBEDDING_MODEL,
        json!("embed-test"),
    )
    .await;
    choose(
        &pg,
        firm,
        lawyer,
        keys::DOCUMENT_EMBEDDING_DIMENSIONS,
        json!(4),
    )
    .await;
    let (other_firm, other_lawyer) = seed_firm_with_new_brand(&store, "other").await;
    let other_project = seed_project_on_firm(&store, Some(other_firm), "Synthetic memo")
        .await
        .id;
    for (key, value) in [
        (keys::DOCUMENT_MODEL_LOCATION, json!("us-west4")),
        (keys::DOCUMENT_SUMMARY_MODEL, json!("summary-test")),
    ] {
        choose(&pg, other_firm, other_lawyer, key, value).await;
    }
    let storage = Arc::new(MemoryStorage::default());
    let matter = Matter {
        pg: pg.clone(),
        store: store.clone(),
        storage: storage.clone(),
        project,
    };
    let other = Matter {
        pg: pg.clone(),
        store: store.clone(),
        storage: storage.clone(),
        project: other_project,
    };
    let memo = text_pdf(&["A memo for another Firm."]);
    other
        .file("memo.pdf", "application/pdf", "internal", &memo)
        .await;
    let letter = ["The home inspection found nothing that needs repair."];
    let photo = photos(&text_pdf(&["Receipt for the garage remote control"])).remove(0);
    matter
        .file("lease.jpg", "image/jpeg", "internal", &photo)
        .await;
    matter
        .file(
            "letter.pdf",
            "application/pdf",
            "internal",
            &text_pdf(&letter),
        )
        .await;
    matter
        .file(
            "lease.pdf",
            "application/pdf",
            "client",
            &scanned_pdf(&SCAN),
        )
        .await;
    matter
        .file("broken.pdf", "application/pdf", "internal", b"not a pdf")
        .await;
    matter
        .file("archive.zip", "application/zip", "internal", b"PK")
        .await;
    sqlx::query(
        "INSERT INTO communication(id,project_id,channel,direction,subject,body,occurred_at,inserted_at,updated_at)
         VALUES ($1,$2,'email_inbound','inbound','Synthetic lease',$3,'2026-03-04T12:00:00Z',now(),now())",
    )
    .bind(Uuid::now_v7())
    .bind(project)
    .bind("Is anything owed today?\n\nOn Mon, Mar 2, 2026 at 9:00 AM the tenant wrote:\n> old garage words\n")
    .execute(pg.pool())
    .await
    .unwrap();

    let models = DocumentModels::new(
        "synthetic",
        Arc::new(StaticTokenSource::new("token")),
        Some(model.uri()),
    )
    .unwrap();
    // The first transcript is stored but the write reports a failure, so the
    // OCR step runs again.
    storage.fail_after_write.store(1, Ordering::SeqCst);
    let reader = Reader::new(store.clone(), matter.storage.clone(), Some(models.clone()));
    let dbos = dbos::DBOS::new(workflows::dbos_engine::config(&db.url, APP_VERSION));
    let start = register(&dbos, reader).unwrap();
    dbos.launch().await.unwrap();
    let stop = dbos::CancellationToken::new();
    let sweeps = start(stop.clone());

    let rows = matter.settled().await;
    // Six records and the two transcripts; the text PDF needed none.
    assert_eq!(rows.len(), 8, "{rows:#?}");
    let scan = find(&rows, "lease.pdf");
    assert_eq!((scan.page_count, scan.has_text), (Some(3), true));
    assert!(find(&rows, "letter.pdf").has_text);
    let transcripts: Vec<&str> = rows
        .iter()
        .filter(|row| row.kind == "transcript")
        .filter_map(|row| row.slug.as_deref())
        .collect();
    assert_eq!(
        transcripts.len(),
        2,
        "two files named lease keep two transcripts"
    );
    assert!(transcripts.contains(&"transcripts/lease.transcript.md"));
    let broken = find(&rows, "broken.pdf");
    assert!(broken.stale && broken.refresh_error.is_some());
    assert!(rows
        .iter()
        .filter(|row| row.slug.as_deref() != Some("broken.pdf"))
        .all(|row| !row.stale
            && row
                .summary
                .as_deref()
                .is_some_and(|summary| !summary.is_empty())));
    assert!(find(&rows, "archive.zip")
        .summary
        .as_deref()
        .unwrap()
        .contains("no indexed text"));

    let embedding = document_index::models(&pg, project)
        .await
        .unwrap()
        .embedding
        .unwrap();
    let question = models
        .embed(
            "us-west4",
            &embedding,
            EmbeddingTask::Query,
            "Where can I park my car overnight?",
        )
        .await
        .unwrap();
    let ask = |client: bool| {
        let (pg, embedding, question) = (&pg, &embedding, &question);
        async move {
            document_index::search(pg, project, client, embedding, question, None, 3)
                .await
                .unwrap()
        }
    };
    let hits = ask(false).await;
    let answer = hits
        .iter()
        .find(|hit| hit.slug.as_deref() == Some("lease.pdf"))
        .expect("the scan is in the top three");
    assert_eq!(answer.page, Some(2));
    assert!(answer.excerpt.contains("garage"), "{}", answer.excerpt);
    assert!(hits
        .iter()
        .all(|hit| !hit.excerpt.contains("old garage words")));

    // The client was sent the scan, but its transcript is internal.
    assert!(ask(true)
        .await
        .iter()
        .all(|hit| hit.kind == "communication"));
    let shared = matter.index(true).await;
    assert_eq!(shared.len(), 2);
    assert!(find(&shared, "lease.pdf").summary.is_none());

    // No journal entry holds a document's words.
    let journaled: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM dbos.operation_outputs o WHERE o::text ILIKE '%garage%')
              + (SELECT count(*) FROM dbos.workflow_status w WHERE w::text ILIKE '%garage%')",
    )
    .fetch_one(pg.pool())
    .await
    .unwrap();
    assert_eq!(journaled, 0);

    // Another Firm chose a summary model and no embeddings.
    let theirs = document_index::list(&pg, other_project, false, &Filter::default())
        .await
        .unwrap();
    assert_eq!(theirs[0].summary.as_deref(), Some("A model wrote this."));
    assert_eq!(
        theirs[0].key_fields,
        json!({"parties": ["Synthetic Tenant"]})
    );
    stop.cancel();
    sweeps.await.unwrap();
    dbos.shutdown().await;
}

/// Storage that asks for a document again as the reader fetches it. Each turn
/// names a stored object by its bytes and the documents asked for again.
struct AskedAgain {
    stored: MemoryStorage,
    pg: PostgresDb,
    turns: std::sync::Mutex<Vec<(Vec<u8>, &'static str)>>,
}

#[async_trait::async_trait]
impl StorageService for AskedAgain {
    async fn put(&self, key: &str, bytes: &[u8], kind: &str) -> Result<(), cloud::StorageError> {
        self.stored.put(key, bytes, kind).await
    }

    async fn get(&self, key: &str) -> Result<cloud::StoredObject, cloud::StorageError> {
        let object = self.stored.get(key).await?;
        let turn = {
            let mut turns = self.turns.lock().unwrap();
            let next = turns.iter().position(|(bytes, _)| *bytes == object.bytes);
            next.map(|index| turns.remove(index).1)
        };
        if let Some(slugs) = turn {
            sqlx::query(
                "UPDATE document_index SET refresh_requested_at = clock_timestamp() WHERE slug LIKE $1",
            )
            .bind(slugs)
            .execute(self.pg.pool())
            .await
            .unwrap();
        }
        Ok(object)
    }

    async fn delete(&self, key: &str) -> Result<(), cloud::StorageError> {
        self.stored.delete(key).await
    }

    async fn signed_url(
        &self,
        key: &str,
        valid: std::time::Duration,
    ) -> Result<String, cloud::StorageError> {
        self.stored.signed_url(key, valid).await
    }
}

/// A document asked for again at any point of its run is left to the newer
/// request, and nothing the older run read is stored.
#[tokio::test]
async fn a_newer_request_supersedes_the_run_that_is_reading_the_document() {
    let Some(db) = database().await else {
        return;
    };
    let pg = PostgresDb::application().await.unwrap();
    let store = ApplicationStore::uninitialized();
    let (firm, _) = seed_firm_with_new_brand(&store, "neon").await;
    let project = seed_project_on_firm(&store, Some(firm), "Synthetic rereading").await;
    let photo = photos(&text_pdf(&["Receipt for the garage remote control"])).remove(0);
    let letter = text_pdf(&["The home inspection found nothing that needs repair."]);
    let storage: Arc<dyn StorageService> = Arc::new(AskedAgain {
        stored: MemoryStorage::default(),
        pg: pg.clone(),
        turns: std::sync::Mutex::new(vec![
            (photo.clone(), "%"),
            (letter.clone(), "letter.pdf"),
            (letter.clone(), "none"),
            (letter.clone(), "letter.pdf"),
        ]),
    });
    let matter = Matter {
        pg: pg.clone(),
        store: store.clone(),
        storage: storage.clone(),
        project: project.id,
    };
    matter
        .file("photo.jpg", "image/jpeg", "internal", &photo)
        .await;
    matter
        .file("letter.pdf", "application/pdf", "internal", &letter)
        .await;
    let dbos = dbos::DBOS::new(workflows::dbos_engine::config(&db.url, APP_VERSION));
    let _schedule = register(&dbos, Reader::new(store, storage, None)).unwrap();
    dbos.launch().await.unwrap();
    dbos.register_queue(
        "document-index-test",
        dbos::QueueOptions::default(),
        dbos::QueueConflict::UpdateIfLatestVersion,
    )
    .await
    .unwrap();
    for run in 0..5 {
        let id = format!("synthetic-sweep-{run}");
        let sweep = dbos.enqueue_with::<_, (), dbos::EngineOnly>(
            "DocumentIndexSweep",
            chrono::Utc::now(),
            dbos::EnqueueOptions {
                workflow_id: Some(&id),
                ..dbos::EnqueueOptions::new("document-index-test")
            },
        );
        let sweep = sweep.await.unwrap();
        tokio::time::timeout(DEADLINE, sweep.result())
            .await
            .unwrap()
            .unwrap();
    }
    let outcomes: Vec<String> = sqlx::query_scalar(
        "SELECT o.output FROM dbos.workflow_output o \
         JOIN dbos.workflow_status s USING (workflow_uuid) \
         WHERE s.name = 'DocumentIndexRead' ORDER BY s.created_at",
    )
    .fetch_all(pg.pool())
    .await
    .unwrap();
    let superseded = outcomes.iter().filter(|text| text.contains("Superseded"));
    assert_eq!(superseded.count(), 4, "{outcomes:?}");
    let rows = matter.settled().await;
    assert!(rows.iter().all(|row| !row.stale), "{rows:#?}");
    assert!(find(&rows, "letter.pdf").has_text);
}
