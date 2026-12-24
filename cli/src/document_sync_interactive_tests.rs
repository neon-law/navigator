//! `project sync` answered by a person: the per-item yes/no, `a`, `q`, and the
//! conflict prompt, driven in-process so a scripted prompter stands in for the
//! terminal the binary tests cannot allocate.

use crate::files::Locked;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::Result;
use uuid::Uuid;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{reconcile_project, SyncMode};
use crate::document_reconcile::{Answer, Approval, Prompter, Side};
use crate::remote::DocumentClient;

const FILED: &[u8] = b"the filed bytes";
const NEWER: &[u8] = b"the newer live bytes";
const EDITED: &[u8] = b"the filed bytes, edited by a lawyer";

/// Plays back scripted answers and records every question it was asked.
struct Script {
    answers: Vec<char>,
    asked: Arc<Mutex<Vec<String>>>,
}

impl Script {
    fn next(&mut self, question: &str) -> char {
        self.asked.lock().unwrap().push(question.to_string());
        assert!(
            !self.answers.is_empty(),
            "asked an unscripted question: {question}"
        );
        self.answers.remove(0)
    }
}

impl Prompter for Script {
    fn confirm(&mut self, question: &str, offer_all: bool) -> Result<Answer> {
        Ok(match self.next(question) {
            'y' => Answer::Yes,
            'a' if offer_all => Answer::All,
            'q' => Answer::Quit,
            _ => Answer::No,
        })
    }

    fn choose_side(&mut self, question: &str, _offer_local: bool) -> Result<Side> {
        Ok(match self.next(question) {
            'l' => Side::Local,
            'r' => Side::Live,
            'q' => Side::Quit,
            _ => Side::Skip,
        })
    }
}

#[tokio::test]
async fn selected_pointer_preparation_recovers_a_live_upload_without_filing_other_bytes() {
    let asset = Uuid::now_v7();
    let fixture = world(vec![live(asset, FILED, "doc.pdf")]).await;
    let root = fixture.root.path();
    let selected = Path::new("documents/Docket Filings/doc.pdf");
    put(root, ".gitignore", "documents/\n");
    put(root, selected.to_str().unwrap(), FILED);
    put(root, "documents/Docket Filings/other.pdf", NEWER);

    super::file_selected_for_review(root, &fixture.client(), selected)
        .await
        .unwrap();
    let yaml = std::fs::read_to_string(root.join("blobs/doc.pdf.yaml")).unwrap();
    let generated = model::document_pointers::DocumentPointer::from_yaml(&yaml).unwrap();
    assert_eq!(generated.current_version.asset_id, asset);
    assert_eq!(generated.current_version.sha256, sha(FILED));
    assert!(!root.join("blobs/other.pdf.yaml").exists());
    assert_eq!(fixture.uploads().await, 0);

    put(root, selected.to_str().unwrap(), EDITED);
    let old = Uuid::now_v7();
    put(root, "blobs/doc.pdf.yaml", pointer(old, NEWER, 1, None));
    assert!(
        super::file_selected_for_review(root, &fixture.client(), selected)
            .await
            .is_err()
    );
    assert_eq!(fixture.uploads().await, 0);
}

#[tokio::test]
async fn selected_pointer_preparation_does_not_retry_over_a_competing_revision() {
    let asset = Uuid::now_v7();
    let fixture = world(vec![live(asset, FILED, "doc.pdf")]).await;
    let root = fixture.root.path();
    let selected = Path::new("documents/Docket Filings/doc.pdf");
    put(root, ".gitignore", "documents/\n");
    put(root, selected.to_str().unwrap(), EDITED);
    let original = pointer(asset, FILED, 1, None);
    put(root, "blobs/doc.pdf.yaml", &original);
    fixture
        .answer(
            "GET",
            "documents/revisions",
            200,
            serde_json::json!({
                "kind": "filing",
                "revisions": [{
                    "version": 1, "asset_id": asset, "filename": "doc.pdf",
                    "visibility": "internal", "created_at": "2026-09-23T12:00:00Z",
                    "size_bytes": FILED.len(), "sha256": sha(FILED), "operative": true
                }]
            }),
        )
        .await;
    fixture
        .answer(
            "POST",
            "documents",
            409,
            serde_json::json!({
                "error": "head_conflict",
                "current": {"asset_id": Uuid::now_v7(), "version": 2, "sha256": sha(NEWER)}
            }),
        )
        .await;

    let error = super::file_selected_for_review(root, &fixture.client(), selected)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("changed while filing"),
        "{error:#}"
    );
    assert_eq!(fixture.uploads().await, 1);
    assert_eq!(
        std::fs::read_to_string(root.join("blobs/doc.pdf.yaml")).unwrap(),
        original
    );
}

/// A selected file with no live row is filed as a new document; a path
/// outside the document trees, a misnamed invoice, or a retired layout guard
/// is refused before any request.
#[tokio::test]
async fn selected_review_files_a_new_document_and_refuses_unsafe_selections() {
    let fixture = world(vec![]).await;
    let root = fixture.root.path();
    put(root, ".gitignore", "documents/\n");
    let selected = Path::new("documents/Docket Filings/fresh.pdf");
    put(root, selected.to_str().unwrap(), FILED);
    let receipt: serde_json::Value =
        serde_yaml::from_str(&pointer(Uuid::now_v7(), FILED, 1, None)).unwrap();
    fixture.answer("POST", "documents", 201, receipt).await;
    super::file_selected_for_review(root, &fixture.client(), selected)
        .await
        .unwrap();
    assert_eq!(fixture.uploads().await, 1);
    let written: Vec<_> = walkdir::WalkDir::new(root.join("blobs"))
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .collect();
    assert_eq!(written.len(), 1, "{written:?}");
    let yaml = std::fs::read_to_string(written[0].path()).unwrap();
    let generated = model::document_pointers::DocumentPointer::from_yaml(&yaml).unwrap();
    assert_eq!(generated.current_version.sha256, sha(FILED));

    put(root, "notes/outside.pdf", FILED);
    let outside =
        super::file_selected_for_review(root, &fixture.client(), Path::new("notes/outside.pdf"))
            .await
            .unwrap_err();
    assert!(
        outside.to_string().contains("outside documents/"),
        "{outside}"
    );

    put(root, "documents/invoices/receipt.pdf", FILED);
    let invoice = super::file_selected_for_review(
        root,
        &fixture.client(),
        Path::new("documents/invoices/receipt.pdf"),
    )
    .await
    .unwrap_err();
    assert!(invoice.to_string().contains("INV-"), "{invoice}");

    put(root, "documents/.gitignore", "*\n");
    assert!(
        super::file_selected_for_review(root, &fixture.client(), selected)
            .await
            .is_err()
    );
    assert_eq!(fixture.uploads().await, 1);
}

/// A selected new file whose slug gained a live revision since the plan was
/// read is refused instead of filed over it.
#[tokio::test]
async fn selected_review_refuses_a_new_file_that_gained_a_live_revision() {
    let fixture = world(vec![]).await;
    let root = fixture.root.path();
    put(root, ".gitignore", "documents/\n");
    let selected = Path::new("documents/Docket Filings/raced.pdf");
    put(root, selected.to_str().unwrap(), FILED);
    fixture
        .answer(
            "GET",
            "documents/revisions",
            200,
            serde_json::json!({
                "kind": "filing",
                "revisions": [{
                    "version": 1, "asset_id": Uuid::now_v7(), "filename": "raced.pdf",
                    "visibility": "internal", "created_at": "2026-09-23T12:00:00Z",
                    "size_bytes": NEWER.len(), "sha256": sha(NEWER), "operative": true
                }]
            }),
        )
        .await;
    let error = super::file_selected_for_review(root, &fixture.client(), selected)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("now has a live revision"),
        "{error:#}"
    );
    assert_eq!(fixture.uploads().await, 0);
}

/// Selected bytes already recorded by the committed Pointer and the live row
/// need nothing further.
#[tokio::test]
async fn selected_review_of_unchanged_recorded_bytes_sends_nothing() {
    let asset = Uuid::now_v7();
    let fixture = world(vec![live(asset, FILED, "doc.pdf")]).await;
    let root = fixture.root.path();
    let selected = Path::new("documents/Docket Filings/doc.pdf");
    put(root, ".gitignore", "documents/\n");
    put(root, selected.to_str().unwrap(), FILED);
    let recorded = pointer(asset, FILED, 1, None);
    put(root, "blobs/doc.pdf.yaml", &recorded);
    super::file_selected_for_review(root, &fixture.client(), selected)
        .await
        .unwrap();
    assert_eq!(fixture.uploads().await, 0);
    assert_eq!(
        std::fs::read_to_string(root.join("blobs/doc.pdf.yaml")).unwrap(),
        recorded
    );
}

/// A newer live revision of the selected bytes rewrites the committed Pointer
/// in place; a retired Pointer beside it stops the review.
#[tokio::test]
async fn selected_review_moves_a_recorded_pointer_to_the_live_revision() {
    let (asset, old) = (Uuid::now_v7(), Uuid::now_v7());
    let revisions = vec![live(asset, FILED, "doc.pdf"), live(old, FILED, "doc.pdf")];
    let fixture = world(revisions).await;
    let root = fixture.root.path();
    let selected = Path::new("documents/Docket Filings/doc.pdf");
    put(
        root,
        ".gitignore",
        "documents/
",
    );
    put(root, selected.to_str().unwrap(), FILED);
    let recorded = pointer(old, FILED, 1, None);
    put(root, "blobs/doc.pdf.yaml", &recorded);
    super::file_selected_for_review(root, &fixture.client(), selected)
        .await
        .unwrap();
    let yaml = std::fs::read_to_string(root.join("blobs/doc.pdf.yaml")).unwrap();
    assert_eq!(parsed(&yaml).current_version.asset_id, asset);
    assert_eq!(fixture.uploads().await, 0);

    std::fs::remove_file(root.join("blobs/doc.pdf.yaml")).unwrap();
    put(root, "blobs/doc.pdf.yml", recorded);
    let error = super::file_selected_for_review(root, &fixture.client(), selected)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("retired pointer suffix"),
        "{error:#}"
    );
}

/// A Pointer that places its own bytes keeps the folder it records when a
/// new revision is filed, and bytes outside the document trees are refused.
#[tokio::test]
async fn an_explicitly_placed_revision_keeps_its_recorded_folder() {
    let asset = Uuid::now_v7();
    let fixture = world(vec![]).await;
    let root = fixture.root.path();
    put(
        root,
        ".gitignore",
        "documents/
",
    );
    let mut placed = parsed(&pointer(asset, FILED, 1, None));
    placed.checkout_path = Some("Shared/doc.pdf".into());
    placed.folder = Some(
        model::document_pointers::Folder::parse("Work Product").expect("a matter folder name"),
    );
    put(root, "blobs/doc.pdf.yaml", placed.to_yaml().unwrap());
    put(root, "documents/Shared/doc.pdf", EDITED);
    fixture
        .accept_uploads(Uuid::now_v7(), EDITED, 2, asset)
        .await;
    let upload = |relative: &'static str| {
        let (client, path, placed) = (fixture.client(), root.join(relative), placed.clone());
        async move {
            super::upload_local_revision(&client, root, &path, Some(&placed), Some(&placed), None)
                .await
        }
    };
    upload("documents/Shared/doc.pdf").await.unwrap();
    let yaml = std::fs::read_to_string(root.join("blobs/doc.pdf.yaml")).unwrap();
    let written = parsed(&yaml);
    assert_eq!(written.current_version.version, 2);
    assert_eq!(written.folder, placed.folder);

    put(root, "notes/doc.pdf", EDITED);
    let error = upload("notes/doc.pdf").await.unwrap_err();
    assert!(
        error.to_string().contains("outside documents/ and mail/"),
        "{error:#}"
    );
    assert_eq!(fixture.uploads().await, 1);
}

struct World {
    server: MockServer,
    root: tempfile::TempDir,
    project_id: Uuid,
}

fn sha(bytes: &[u8]) -> String {
    model::documents::sha256_hex(bytes)
}

fn live(id: Uuid, bytes: &[u8], slug: &str) -> serde_json::Value {
    serde_json::json!({
        "id": id, "byte_size": bytes.len(), "sha256_hex": sha(bytes),
        "filename": "doc.pdf", "kind": "filing", "visibility": "internal",
        "slug": slug, "inserted_at": "2026-09-23T12:00:00Z"
    })
}

fn pointer(id: Uuid, bytes: &[u8], version: usize, previous: Option<Uuid>) -> String {
    let mut value = serde_json::json!({
        "kind": "filing", "visibility": "internal",
        "current_version": {
            "version": version, "asset_id": id,
            "created_at": "2026-09-23T12:00:00Z",
            "sha256": sha(bytes), "size_bytes": bytes.len()
        }
    });
    if let Some(previous) = previous {
        value["previous_version"] = previous.to_string().into();
    }
    serde_yaml::to_string(&value).unwrap()
}

fn put(root: &Path, relative: &str, bytes: impl AsRef<[u8]>) {
    let target = root.join(relative);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(target, bytes).unwrap();
}

async fn world(inventory: Vec<serde_json::Value>) -> World {
    let server = MockServer::start().await;
    let root = tempfile::tempdir().unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "--quiet"])
        .current_dir(root.path())
        .status()
        .unwrap()
        .success());
    let project_id = Uuid::now_v7();
    Mock::given(method("GET"))
        .and(path(format!("/app/api/projects/{project_id}/documents")))
        .respond_with(ResponseTemplate::new(200).set_body_json(inventory))
        .mount(&server)
        .await;
    World {
        server,
        root,
        project_id,
    }
}

impl World {
    async fn accept_uploads(&self, receipt_id: Uuid, bytes: &[u8], version: usize, previous: Uuid) {
        let body: serde_json::Value =
            serde_yaml::from_str(&pointer(receipt_id, bytes, version, Some(previous))).unwrap();
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{}/documents",
                self.project_id
            )))
            .respond_with(ResponseTemplate::new(201).set_body_json(body))
            .mount(&self.server)
            .await;
    }

    async fn serve(&self, id: Uuid, bytes: &[u8]) {
        Mock::given(method("GET"))
            .and(path(format!("/app/projects/acme/documents/{id}/download")))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.to_vec()))
            .mount(&self.server)
            .await;
    }

    fn client(&self) -> DocumentClient {
        DocumentClient::for_check_tests(self.server.uri(), self.project_id)
    }

    /// Answer `verb` on the Project door `suffix` with `status` and `body`.
    async fn answer(&self, verb: &str, suffix: &str, status: u16, body: serde_json::Value) {
        Mock::given(method(verb))
            .and(path(format!(
                "/app/api/projects/{}/{suffix}",
                self.project_id
            )))
            .respond_with(ResponseTemplate::new(status).set_body_json(body))
            .mount(&self.server)
            .await;
    }

    /// The JSON bodies of every `verb` request the deployment received.
    async fn sent(&self, verb: &str) -> Vec<serde_json::Value> {
        self.server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method.as_str() == verb)
            .map(|request| serde_json::from_slice(&request.body).unwrap())
            .collect()
    }

    async fn uploads(&self) -> usize {
        self.server
            .received_requests()
            .await
            .unwrap()
            .iter()
            .filter(|request| request.method == wiremock::http::Method::POST)
            .count()
    }

    /// The local bytes of `slug`, in whichever matter folder `project sync`
    /// put them, else at the slug itself (LAW-189).
    fn read(&self, slug: &str) -> Vec<u8> {
        let documents = self.root.path().join("documents");
        let path = model::document_pointers::MatterFolder::ALL
            .iter()
            .map(|folder| documents.join(folder.as_str()).join(slug))
            .find(|path| path.is_file())
            .unwrap_or_else(|| documents.join(slug));
        std::fs::read(path).unwrap()
    }

    async fn run(&self, answers: &str) -> (Result<()>, Vec<String>) {
        self.run_with(answers, false).await
    }

    async fn run_with(&self, answers: &str, yes_delete: bool) -> (Result<()>, Vec<String>) {
        self.run_mode(answers, yes_delete, false, false).await
    }

    async fn run_mode(
        &self,
        answers: &str,
        yes_delete: bool,
        pull: bool,
        force_open: bool,
    ) -> (Result<()>, Vec<String>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let script = Script {
            answers: answers.chars().collect(),
            asked: Arc::clone(&asked),
        };
        let result = reconcile_project(
            self.root.path(),
            &self.client(),
            SyncMode {
                dry_run: false,
                approval: Approval::Ask(Box::new(script)),
                yes_delete,
                scope: crate::document_sync::DocumentScope::all(),
                pull,
                force_open,
            },
        )
        .await;
        let asked = asked.lock().unwrap().clone();
        (result, asked)
    }
}

/// Two edited documents on live pointers: each is asked on its own, a `n`
/// leaves it, a `y` uploads it, and the question carries the evidence.
#[tokio::test(flavor = "multi_thread")]
async fn each_edit_is_asked_individually_with_its_evidence() {
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let w = world(vec![
        live(a, FILED, "a/one.pdf"),
        live(b, FILED, "b/two.pdf"),
    ])
    .await;
    for slug in ["a/one.pdf", "b/two.pdf"] {
        put(
            w.root.path(),
            &format!("documents/Docket Filings/{slug}"),
            EDITED,
        );
    }
    put(
        w.root.path(),
        "blobs/a/one.pdf.yaml",
        pointer(a, FILED, 1, None),
    );
    put(
        w.root.path(),
        "blobs/b/two.pdf.yaml",
        pointer(b, FILED, 1, None),
    );
    w.accept_uploads(Uuid::now_v7(), EDITED, 2, b).await;

    let (result, asked) = w.run("ny").await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(asked.len(), 2, "one question per item");
    assert!(asked[0].contains("documents/a/one.pdf"), "{}", asked[0]);
    assert!(
        asked[0].contains(&sha(EDITED)[..8]),
        "local sha prefix: {}",
        asked[0]
    );
    assert!(
        asked[0].contains(&sha(FILED)[..8]),
        "live sha prefix: {}",
        asked[0]
    );
    assert!(asked[0].contains("revision 1"), "{}", asked[0]);
    assert_eq!(w.uploads().await, 1, "only the item answered yes");
}

#[tokio::test(flavor = "multi_thread")]
async fn all_answers_the_rest_and_quit_stops_asking() {
    let ids: Vec<Uuid> = (0..3).map(|_| Uuid::now_v7()).collect();
    let slugs = ["a/one.pdf", "b/two.pdf", "c/three.pdf"];
    let w = world(
        ids.iter()
            .zip(slugs)
            .map(|(id, slug)| live(*id, FILED, slug))
            .collect(),
    )
    .await;
    for (id, slug) in ids.iter().zip(slugs) {
        put(
            w.root.path(),
            &format!("documents/Docket Filings/{slug}"),
            EDITED,
        );
        put(
            w.root.path(),
            &format!("blobs/{slug}.yaml"),
            pointer(*id, FILED, 1, None),
        );
    }
    w.accept_uploads(Uuid::now_v7(), EDITED, 2, ids[0]).await;
    let (result, asked) = w.run("a").await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(asked.len(), 1, "`a` answers every remaining item");
    assert_eq!(w.uploads().await, 3);

    let quitting = world(vec![
        live(ids[0], FILED, "a/one.pdf"),
        live(ids[1], FILED, "b/two.pdf"),
    ])
    .await;
    for (id, slug) in ids.iter().zip(slugs).take(2) {
        put(
            quitting.root.path(),
            &format!("documents/Docket Filings/{slug}"),
            EDITED,
        );
        put(
            quitting.root.path(),
            &format!("blobs/{slug}.yaml"),
            pointer(*id, FILED, 1, None),
        );
    }
    let (result, asked) = quitting.run("q").await;
    assert!(
        result.is_ok(),
        "quitting is a choice, not a failure: {result:?}"
    );
    assert_eq!(asked.len(), 1);
    assert_eq!(quitting.uploads().await, 0);
}

/// A declined prompt leaves both sides alone, and the next run asks again.
#[tokio::test(flavor = "multi_thread")]
async fn a_declined_item_is_asked_again_on_the_next_run() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    put(w.root.path(), "documents/a/one.pdf", EDITED);
    put(
        w.root.path(),
        "blobs/a/one.pdf.yaml",
        pointer(id, FILED, 1, None),
    );

    let (first, asked_first) = w.run("n").await;
    let (second, asked_second) = w.run("n").await;

    assert!(first.is_ok() && second.is_ok());
    assert_eq!(asked_first.len(), 1);
    assert_eq!(asked_second.len(), 1);
    assert_eq!(w.uploads().await, 0);
    assert_eq!(w.read("a/one.pdf"), EDITED);
}

/// The conflict prompt: local wins uploads a revision on top of the live one,
/// live wins replaces the local edits, skip leaves both.
#[tokio::test(flavor = "multi_thread")]
async fn a_conflict_takes_the_side_the_person_picks() {
    for (answer, uploads, local) in [('l', 1, EDITED), ('r', 0, NEWER), ('s', 0, EDITED)] {
        let (old, newer, receipt) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
        let w = world(vec![
            live(newer, NEWER, "e/conflict.pdf"),
            live(old, FILED, "e/conflict.pdf"),
        ])
        .await;
        put(w.root.path(), "documents/e/conflict.pdf", EDITED);
        put(
            w.root.path(),
            "blobs/e/conflict.pdf.yaml",
            pointer(old, FILED, 1, None),
        );
        w.serve(newer, NEWER).await;
        w.accept_uploads(receipt, EDITED, 3, newer).await;

        let (result, asked) = w.run(&answer.to_string()).await;

        assert!(result.is_ok(), "{answer}: {result:?}");
        assert!(asked[0].contains("Conflict"), "{}", asked[0]);
        assert!(asked[0].contains("revision 2"), "{}", asked[0]);
        assert_eq!(w.uploads().await, uploads, "{answer}");
        assert_eq!(w.read("e/conflict.pdf"), local, "{answer}");
        let written = model::document_pointers::DocumentPointer::from_yaml(
            &std::fs::read_to_string(w.root.path().join("blobs/e/conflict.pdf.yaml")).unwrap(),
        )
        .unwrap();
        let expected = match answer {
            'l' => receipt,
            'r' => newer,
            _ => old,
        };
        assert_eq!(written.current_version.asset_id, expected, "{answer}");
    }
}

/// New files are asked once for the whole batch.
#[tokio::test(flavor = "multi_thread")]
async fn new_files_are_asked_once_for_the_batch() {
    let w = world(Vec::new()).await;
    put(w.root.path(), "documents/memos/one.pdf", b"one");
    put(w.root.path(), "documents/memos/two.pdf", b"two");
    w.accept_uploads(Uuid::now_v7(), b"one", 1, Uuid::now_v7())
        .await;

    let (declined, asked) = w.run("n").await;
    assert!(declined.is_ok());
    assert_eq!(asked.len(), 1, "one question for both files");
    assert!(asked[0].contains("memos/one.pdf") && asked[0].contains("memos/two.pdf"));
    assert_eq!(w.uploads().await, 0);
}

fn git_in(root: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@example.test"])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Commit and then remove the pointer for `slug`, as a lawyer deleting
/// `blobs/<slug>.yaml` would.
fn remove_pointer(w: &World, slug: &str, id: Uuid, visibility: &str) {
    let mut value: serde_json::Value = serde_yaml::from_str(&pointer(id, FILED, 1, None)).unwrap();
    value["visibility"] = visibility.into();
    put(
        w.root.path(),
        &format!("blobs/{slug}.yaml"),
        serde_yaml::to_string(&value).unwrap(),
    );
    git_in(w.root.path(), &["add", "blobs"]);
    git_in(
        w.root.path(),
        &["commit", "--quiet", "-m", "file the pointer"],
    );
    git_in(
        w.root.path(),
        &["rm", "--quiet", &format!("blobs/{slug}.yaml")],
    );
    git_in(
        w.root.path(),
        &["commit", "--quiet", "-m", "remove the pointer"],
    );
}

async fn accept_deletes(w: &World, ids: &[Uuid]) {
    for id in ids {
        Mock::given(method("POST"))
            .and(path(format!(
                "/app/api/projects/{}/documents/{id}/delete",
                w.project_id
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "slug": "x", "revisions": 1, "changed": true,
                "deleted_at": "2026-10-02T12:00:00Z", "purge_after": "2027-03-31T12:00:00Z"
            })))
            .mount(&w.server)
            .await;
    }
}

async fn deletes(w: &World) -> usize {
    w.server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path().ends_with("/delete"))
        .count()
}

/// Every deletion is its own question, `a` never answers one, and a yes to
/// one does not cover the next.
#[tokio::test(flavor = "multi_thread")]
async fn each_deletion_is_asked_on_its_own_and_all_never_covers_one() {
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let mut shared = live(b, FILED, "b/two.pdf");
    shared["visibility"] = "client".into();
    let w = world(vec![live(a, FILED, "a/one.pdf"), shared]).await;
    remove_pointer(&w, "a/one.pdf", a, "internal");
    remove_pointer(&w, "b/two.pdf", b, "client");
    accept_deletes(&w, &[a, b]).await;

    let (result, asked) = w.run("ya").await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(asked.len(), 2, "one question per deletion");
    assert_eq!(
        deletes(&w).await,
        1,
        "yes covers one deletion; `a` is not a deletion answer"
    );
    assert!(asked[0].contains("documents/a/one.pdf"), "{}", asked[0]);
    assert!(asked[0].contains("kind filing"), "{}", asked[0]);
    assert!(asked[0].contains("visibility internal"), "{}", asked[0]);
    assert!(asked[0].contains("1 revision(s)"), "{}", asked[0]);
    assert!(
        asked[0].contains(
            &(chrono::Utc::now() + chrono::Duration::days(180))
                .date_naive()
                .to_string()
        ),
        "the purge date: {}",
        asked[0]
    );
    assert!(!asked[0].contains("client will stop"), "{}", asked[0]);
    assert!(
        asked[1].contains("The client will stop seeing it."),
        "a client-visible document says so: {}",
        asked[1]
    );
}

/// Declining leaves the live document untouched, and the next run asks again.
#[tokio::test(flavor = "multi_thread")]
async fn a_declined_deletion_is_asked_again_on_the_next_run() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    remove_pointer(&w, "a/one.pdf", id, "internal");
    accept_deletes(&w, &[id]).await;

    let (first, asked_first) = w.run("n").await;
    let (second, asked_second) = w.run("n").await;

    assert!(first.is_ok() && second.is_ok());
    assert_eq!(asked_first.len(), 1);
    assert_eq!(asked_second.len(), 1, "a declined deletion comes back");
    assert_eq!(deletes(&w).await, 0);
    let (third, _) = w.run("y").await;
    assert!(third.is_ok());
    assert_eq!(deletes(&w).await, 1);
}

/// `--yes-delete` answers a deletion without a prompt.
#[tokio::test(flavor = "multi_thread")]
async fn yes_delete_answers_a_deletion_without_asking() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    remove_pointer(&w, "a/one.pdf", id, "internal");
    accept_deletes(&w, &[id]).await;

    let (result, asked) = w.run_with("", true).await;

    assert!(result.is_ok(), "{result:?}");
    assert!(asked.is_empty());
    assert_eq!(deletes(&w).await, 1);
}

/// LAW-241: the committed pointer's `folder:` moves the live row to agree,
/// an absent one clears it, and a refused refile fails the run.
#[tokio::test(flavor = "multi_thread")]
async fn the_pointers_folder_refiles_the_live_row() {
    let cases = [
        (Some("Discovery"), None, 200, true),
        (None, Some("Discovery"), 200, true),
        (Some("Discovery"), None, 500, false),
    ];
    for (committed, live_folder, status, reconciled) in cases {
        let id = Uuid::now_v7();
        let mut row = live(id, FILED, "a/one.pdf");
        row["folder"] = live_folder.into();
        let w = world(vec![row]).await;
        let mut value: serde_json::Value =
            serde_yaml::from_str(&pointer(id, FILED, 1, None)).unwrap();
        if let Some(folder) = committed {
            value["folder"] = folder.into();
        }
        put(
            w.root.path(),
            "blobs/a/one.pdf.yaml",
            serde_yaml::to_string(&value).unwrap(),
        );
        w.serve(id, FILED).await;
        w.answer(
            "PATCH",
            &format!("documents/{id}"),
            status,
            serde_json::json!({}),
        )
        .await;

        let (result, _) = w.run("").await;

        assert_eq!(result.is_ok(), reconciled, "{committed:?}: {result:?}");
        assert_eq!(
            w.sent("PATCH").await,
            [serde_json::json!({ "folder": committed })],
            "{committed:?}"
        );
        assert_eq!(w.read("a/one.pdf"), FILED);
    }
}

/// An Authority copy is written only when the archive's bytes match the
/// pointer's digest and size; a refused archive read is reported, not empty.
#[tokio::test(flavor = "multi_thread")]
async fn an_authority_copy_that_cannot_be_verified_is_not_written() {
    let w = world(Vec::new()).await;
    let (short, refused) = (Uuid::now_v7(), Uuid::now_v7());
    for (name, authority, size) in [("short", short, 3), ("refused", refused, FILED.len())] {
        let mut value: serde_json::Value =
            serde_yaml::from_str(&pointer(Uuid::now_v7(), FILED, 1, None)).unwrap();
        value["kind"] = "".into();
        value["authority_id"] = authority.to_string().into();
        value["current_version"]["size_bytes"] = size.into();
        put(
            w.root.path(),
            &format!("blobs/cases/{name}.html.yaml"),
            serde_yaml::to_string(&value).unwrap(),
        );
    }
    Mock::given(method("GET"))
        .and(path(format!("/app/api/authorities/{short}/archive")))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(FILED.to_vec()))
        .mount(&w.server)
        .await;

    let (result, _) = w.run("").await;

    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("2 document(s) could not be reconciled"),
        "{error}"
    );
    assert!(!w.root.path().join("documents/cases/short.html").exists());
    assert!(!w.root.path().join("documents/cases/refused.html").exists());
}

/// The manifest's `pages:` and `matter:` blocks are stored with the Project;
/// a dry run sends nothing, and an empty `matter:` clears the stored caption.
#[tokio::test(flavor = "multi_thread")]
async fn the_manifests_pages_and_matter_are_stored_with_the_project() {
    let w = world(Vec::new()).await;
    let (root, client) = (w.root.path(), w.client());
    let caption = serde_json::json!({ "matter": { "case_number": "00CV000000" } });
    Mock::given(method("PUT"))
        .and(path(format!("/app/api/projects/{}/matter", w.project_id)))
        .respond_with(ResponseTemplate::new(200).set_body_json(caption))
        .up_to_n_times(1)
        .mount(&w.server)
        .await;
    let cleared = serde_json::json!({ "matter": null });
    w.answer("PUT", "matter", 200, cleared.clone()).await;
    w.answer("PUT", "pages", 200, serde_json::json!({ "pages": [{}] }))
        .await;
    put(
        root,
        "navigator.yaml",
        "project: acme\npages:\n  - slug: authorities\n    kind: authority_library\n    \
         title: Authorities\nmatter:\n  case_number: 00CV000000\n  parties:\n    - name: A CORP\n      \
         role: Plaintiff\n",
    );

    super::sync_pages(root, &client, true).await.unwrap();
    super::sync_matter(root, &client, true).await.unwrap();
    assert!(w.sent("PUT").await.is_empty(), "a dry run stores nothing");

    super::sync_pages(root, &client, false).await.unwrap();
    super::sync_matter(root, &client, false).await.unwrap();
    put(root, "navigator.yaml", "project: acme\nmatter: {}\n");
    super::sync_pages(root, &client, false).await.unwrap();
    super::sync_matter(root, &client, true).await.unwrap();
    super::sync_matter(root, &client, false).await.unwrap();

    let sent = w.sent("PUT").await;
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert_eq!(sent[0]["pages"][0]["slug"], "authorities");
    assert_eq!(sent[1]["matter"]["case_number"], "00CV000000");
    assert_eq!(sent[1]["matter"]["parties"][0]["name"], "A CORP");
    assert_eq!(sent[2], cleared);
}

/// The Case Timeline records follow the live docket: a missing record is
/// written from its Docket Entry, and a record no entry names is removed only
/// with `--yes-delete`. A lawyer's own note in the folder is left alone.
#[tokio::test(flavor = "multi_thread")]
async fn the_case_timeline_follows_the_live_docket() {
    let w = world(Vec::new()).await;
    let (root, client) = (w.root.path(), w.client());
    let entry = serde_json::json!({
        "id": "0190c2a0-0000-7000-8000-000000000009",
        "entry_number": "4",
        "kind": "hearing",
        "title": "Notice of Hearing",
        "party": "Court",
        "filed_or_served_on": "2026-03-05",
        "scheduled_on": "2026-04-01T16:00:00Z",
        "supersedes": null,
        "document_asset_id": null
    });
    w.answer(
        "GET",
        "docket",
        200,
        serde_json::json!({ "entries": [entry] }),
    )
    .await;
    let record = root.join("documents/Case Timeline/DKT 0004 - Notice of Hearing.yaml");
    let withdrawn = root.join("documents/Case Timeline/DKT 0009 - Withdrawn.yaml");
    put(
        root,
        "documents/Case Timeline/DKT 0009 - Withdrawn.yaml",
        "number: '9'\n",
    );
    put(root, "documents/Case Timeline/note.txt", "call the clerk");

    super::sync_case_timeline(root, &client, "acme", true, true)
        .await
        .unwrap();
    assert!(!record.exists(), "a dry run writes nothing");
    assert!(withdrawn.exists(), "a dry run removes nothing");

    super::sync_case_timeline(root, &client, "acme", false, false)
        .await
        .unwrap();
    let written = std::fs::read_to_string(&record).unwrap();
    assert!(written.contains("Notice of Hearing"), "{written}");
    assert!(withdrawn.exists(), "a removal waits for --yes-delete");

    super::sync_case_timeline(root, &client, "acme", false, true)
        .await
        .unwrap();
    assert!(!withdrawn.exists());
    assert_eq!(std::fs::read_to_string(&record).unwrap(), written);
    assert!(root.join("documents/Case Timeline/note.txt").exists());
}

/// Two live revisions of one document, a committed pointer on the older one,
/// and `local` as the checkout's bytes.
async fn moved_on(local: &[u8]) -> (World, Uuid) {
    let (old, newer) = (Uuid::now_v7(), Uuid::now_v7());
    let w = world(vec![
        live(newer, NEWER, "e/one.pdf"),
        live(old, FILED, "e/one.pdf"),
    ])
    .await;
    put(w.root.path(), "documents/e/one.pdf", local);
    put(
        w.root.path(),
        "blobs/e/one.pdf.yaml",
        pointer(old, FILED, 1, None),
    );
    w.serve(newer, NEWER).await;
    (w, newer)
}

/// LAW-696: a pull replaces an untouched older copy without asking, keeps the
/// copy it replaced under `documents/.replaced/`, and uploads nothing: not a
/// new file, and never an editor's lock file.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_replaces_an_untouched_copy_and_sets_the_old_one_aside() {
    let (w, _) = moved_on(FILED).await;
    put(w.root.path(), "documents/e/new.pdf", b"a new local file");
    put(w.root.path(), "documents/e/~$draft.docx", b"lock");

    let (result, asked) = w.run_mode("", false, true, false).await;

    assert!(result.is_ok(), "{result:?}");
    assert!(asked.is_empty(), "a pull asks nothing: {asked:?}");
    assert_eq!(w.read("e/one.pdf"), NEWER);
    assert_eq!(w.uploads().await, 0, "a pull never uploads");
    let replaced: Vec<_> = walkdir::WalkDir::new(w.root.path().join("documents/.replaced"))
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| std::fs::read(entry.path()).unwrap())
        .collect();
    assert_eq!(replaced, vec![FILED.to_vec()]);
}

/// LAW-696: a pull leaves local edits where they are, even when the live
/// document moved on.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_keeps_local_edits() {
    let (w, _) = moved_on(EDITED).await;
    let (result, asked) = w.run_mode("", false, true, false).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(asked.is_empty());
    assert_eq!(w.read("e/one.pdf"), EDITED);
    assert_eq!(w.uploads().await, 0);
}

/// LAW-697: a newer live revision never overwrites a document an editor
/// holds open, unless `--force-open` says to.
#[tokio::test(flavor = "multi_thread")]
async fn an_open_document_is_left_in_place_without_force_open() {
    let (w, _) = moved_on(FILED).await;
    // In a checkout the document sits in its kind's matter folder, and the
    // editor's lock file beside it.
    let folder = model::document_pointers::MatterFolder::for_kind("filing").as_str();
    std::fs::remove_file(w.root.path().join("documents/e/one.pdf")).unwrap();
    put(
        w.root.path(),
        &format!("documents/{folder}/e/one.pdf"),
        FILED,
    );
    put(
        w.root.path(),
        &format!("documents/{folder}/e/~$one.pdf"),
        b"lock",
    );
    let (result, asked) = w.run_mode("y", false, false, false).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(asked.is_empty(), "an open document is not even asked about");
    assert_eq!(w.read("e/one.pdf"), FILED);

    let (result, asked) = w.run_mode("y", false, false, true).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(asked.len(), 1);
    assert_eq!(w.read("e/one.pdf"), NEWER);
    assert_eq!(w.uploads().await, 0, "the lock file is never uploaded");
}

impl World {
    async fn dry_run(&self, pull: bool, force_open: bool) -> Result<()> {
        reconcile_project(
            self.root.path(),
            &self.client(),
            SyncMode {
                dry_run: true,
                approval: Approval::Refuse,
                yes_delete: false,
                scope: crate::document_sync::DocumentScope::all(),
                pull,
                force_open,
            },
        )
        .await
    }

    fn tree(&self) -> Vec<(String, Vec<u8>)> {
        let mut files: Vec<_> = walkdir::WalkDir::new(self.root.path())
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .filter(|entry| !entry.path().components().any(|c| c.as_os_str() == ".git"))
            .map(|entry| {
                (
                    entry.path().display().to_string(),
                    std::fs::read(entry.path()).unwrap(),
                )
            })
            .collect();
        files.sort();
        files
    }
}

/// A dry run reports every kind of pending change — a download, an upload,
/// a held-open document, a new file, and an orphan pointer — and writes,
/// uploads, and downloads nothing, in both directions.
#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_reports_every_pending_change_and_changes_nothing() {
    let (fresh, edited, moved, older, same) = (
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    );
    let w = world(vec![
        live(same, FILED, "s/same.pdf"),
        live(fresh, FILED, "f/fresh.pdf"),
        live(edited, FILED, "g/edited.pdf"),
        live(moved, NEWER, "h/moved.pdf"),
        live(older, FILED, "h/moved.pdf"),
    ])
    .await;
    let root = w.root.path();
    put(root, ".gitignore", "documents/\n");
    put(root, "documents/g/edited.pdf", EDITED);
    put(
        root,
        "blobs/g/edited.pdf.yaml",
        pointer(edited, FILED, 1, None),
    );
    let folder = model::document_pointers::MatterFolder::for_kind("filing").as_str();
    put(root, &format!("documents/{folder}/h/moved.pdf"), FILED);
    put(root, &format!("documents/{folder}/h/~$moved.pdf"), b"lock");
    put(root, &format!("documents/{folder}/s/same.pdf"), FILED);
    put(root, "blobs/s/same.pdf.yaml", pointer(same, FILED, 1, None));
    put(root, "documents/invoices/not-an-invoice-name.pdf", b"stray");
    put(
        root,
        "blobs/h/moved.pdf.yaml",
        pointer(older, FILED, 1, None),
    );
    put(
        root,
        "documents/Docket Filings/new.pdf",
        b"a new local file",
    );
    put(
        root,
        "blobs/gone.pdf.yaml",
        pointer(Uuid::now_v7(), FILED, 1, None),
    );
    let before = w.tree();

    for (pull, force_open) in [(false, false), (true, false), (true, true)] {
        let result = w.dry_run(pull, force_open).await;
        assert!(result.is_ok(), "pull={pull}: {result:?}");
    }

    assert_eq!(w.tree(), before, "a dry run writes nothing");
    let requests = w.server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|request| request.method == wiremock::http::Method::GET
                && !request.url.path().ends_with("/download")),
        "a dry run only reads the inventory"
    );
}

/// The pre-`blobs/` layout: a dry run refuses and names the migration, and
/// a real run moves each pointer into `blobs/` before reconciling.
#[tokio::test(flavor = "multi_thread")]
async fn a_legacy_layout_is_refused_by_a_dry_run_and_migrated_by_a_real_one() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "doc.pdf")]).await;
    let root = w.root.path();
    put(root, ".gitignore", "documents/\n");
    put(root, "documents/doc.pdf", FILED);
    put(root, "documents/doc.pdf.yaml", pointer(id, FILED, 1, None));

    let refused = w.dry_run(false, false).await.unwrap_err();
    assert!(refused.to_string().contains("1 pointer"), "{refused:#}");
    assert!(root.join("documents/doc.pdf.yaml").is_file());

    let (result, _) = w.run("").await;
    assert!(result.is_ok(), "{result:?}");
    assert!(!root.join("documents/doc.pdf.yaml").exists());
    let moved = std::fs::read_to_string(root.join("blobs/doc.pdf.yaml")).unwrap();
    assert!(moved.contains(&id.to_string()));
}

/// An edit the person approves whose upload the deployment refuses fails the
/// run and names the document; the local edit stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_upload_of_an_approved_edit_fails_the_run() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    put(w.root.path(), "documents/a/one.pdf", EDITED);
    put(
        w.root.path(),
        "blobs/a/one.pdf.yaml",
        pointer(id, FILED, 1, None),
    );
    w.answer("POST", "documents", 500, serde_json::json!({}))
        .await;

    let (result, asked) = w.run("y").await;

    assert_eq!(asked.len(), 1);
    assert!(result.is_err(), "a refused upload fails the run");
    assert_eq!(w.uploads().await, 1);
    assert_eq!(w.read("a/one.pdf"), EDITED);
}

/// An approved batch of new files whose upload the deployment refuses fails
/// the run and leaves the files unfiled.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_upload_of_new_files_fails_the_run() {
    let w = world(Vec::new()).await;
    put(w.root.path(), "documents/memos/one.pdf", b"one");
    w.answer("POST", "documents", 500, serde_json::json!({}))
        .await;

    let (result, asked) = w.run("y").await;

    assert_eq!(asked.len(), 1);
    assert!(result.is_err(), "a refused upload fails the run");
    assert_eq!(w.uploads().await, 1);
    assert!(!w.root.path().join("blobs/memos/one.pdf.yaml").exists());
}

/// A deletion the deployment refuses fails the run and is asked again on
/// the next one.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_deletion_fails_the_run() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    remove_pointer(&w, "a/one.pdf", id, "internal");
    w.answer(
        "POST",
        &format!("documents/{id}/delete"),
        500,
        serde_json::json!({}),
    )
    .await;

    let (result, asked) = w.run_with("", true).await;

    assert!(asked.is_empty());
    assert!(result.is_err(), "a refused deletion fails the run");
    assert_eq!(deletes(&w).await, 1);
}

/// The live Service records for a served revision are written into its
/// pointer's `service:` list.
#[tokio::test(flavor = "multi_thread")]
async fn live_service_records_are_carried_into_the_pointer() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    put(w.root.path(), ".gitignore", "documents/\n");
    put(w.root.path(), "documents/Docket Filings/a/one.pdf", FILED);
    put(
        w.root.path(),
        "blobs/a/one.pdf.yaml",
        pointer(id, FILED, 1, None),
    );
    w.serve(id, FILED).await;
    w.answer(
        "GET",
        "service",
        200,
        serde_json::json!([{
            "id": Uuid::now_v7(), "project_id": w.project_id, "document_id": id,
            "recipient": "Synthetic Recipient", "recipient_person_id": null,
            "recipient_entity_id": null, "counsel_for": null, "method": "mail",
            "served_on": "2026-10-01", "address": "1 Example Way",
            "declarant": "Synthetic Declarant", "declarant_person_id": null,
            "letter_id": null, "sent_email_id": null,
            "inserted_at": "2026-10-01T12:00:00Z", "updated_at": "2026-10-01T12:00:00Z"
        }]),
    )
    .await;

    let (result, _) = w.run("").await;

    assert!(result.is_ok(), "{result:?}");
    let written = std::fs::read_to_string(w.root.path().join("blobs/a/one.pdf.yaml")).unwrap();
    assert!(written.contains("Synthetic Recipient"), "{written}");
}

/// A world whose one live unclassified document's bytes the owner moved into
/// `Licenses and Renewals/`, away from where its pointer places them.
async fn moved_world() -> (World, Uuid) {
    let id = Uuid::now_v7();
    let mut row = live(id, FILED, "notes.pdf");
    row["kind"] = "unclassified".into();
    let w = world(vec![row]).await;
    let mut value: serde_json::Value = serde_yaml::from_str(&pointer(id, FILED, 1, None)).unwrap();
    value["kind"] = "unclassified".into();
    put(w.root.path(), ".gitignore", "documents/\n");
    put(
        w.root.path(),
        "blobs/notes.pdf.yaml",
        serde_yaml::to_string(&value).unwrap(),
    );
    put(
        w.root.path(),
        "documents/Licenses and Renewals/notes.pdf",
        FILED,
    );
    (w, id)
}

/// A document the owner moved is offered as a move: a dry run names it, a
/// decline leaves the pointer, a refusal without a terminal says how to
/// approve it, and a yes moves the live row and its pointer to match.
#[tokio::test(flavor = "multi_thread")]
async fn a_moved_document_is_offered_and_followed_only_when_approved() {
    let (w, _) = moved_world().await;
    w.dry_run(false, false).await.unwrap();
    assert!(w.root.path().join("blobs/notes.pdf.yaml").is_file());

    let (_, asked) = w.run("nnnn").await;
    assert!(asked[0].contains("Follow the move"), "{asked:?}");
    assert!(w.root.path().join("blobs/notes.pdf.yaml").is_file());

    let refused = reconcile_project(
        w.root.path(),
        &w.client(),
        SyncMode {
            dry_run: false,
            approval: Approval::Refuse,
            yes_delete: false,
            scope: crate::document_sync::DocumentScope::all(),
            pull: false,
            force_open: false,
        },
    )
    .await;
    assert!(refused.is_err(), "a refused approval fails the run");
    assert!(w.root.path().join("blobs/notes.pdf.yaml").is_file());

    let (w, id) = moved_world().await;
    w.answer(
        "PATCH",
        &format!("documents/{id}"),
        200,
        serde_json::json!({"slug": "Licenses and Renewals/notes.pdf"}),
    )
    .await;
    let (_, asked) = w.run("ynnnn").await;
    assert!(asked[0].contains("Follow the move"), "{asked:?}");
    assert!(!w.root.path().join("blobs/notes.pdf.yaml").exists());
    assert!(w
        .root
        .path()
        .join("blobs/Licenses and Renewals/notes.pdf.yaml")
        .is_file());

    let (w, id) = moved_world().await;
    w.answer(
        "PATCH",
        &format!("documents/{id}"),
        500,
        serde_json::json!({}),
    )
    .await;
    let (_, asked) = w.run("ynnnn").await;
    assert!(asked[0].contains("Follow the move"), "{asked:?}");
    assert!(w.root.path().join("blobs/notes.pdf.yaml").is_file());
}

/// Without a terminal or `--yes`, an edit and a batch of new files are each
/// refused rather than uploaded, and the run fails naming how to approve.
#[tokio::test(flavor = "multi_thread")]
async fn without_approval_edits_and_new_files_are_refused() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    put(w.root.path(), "documents/a/one.pdf", EDITED);
    put(
        w.root.path(),
        "blobs/a/one.pdf.yaml",
        pointer(id, FILED, 1, None),
    );
    put(w.root.path(), "documents/memos/new.pdf", b"new");

    let result = reconcile_project(
        w.root.path(),
        &w.client(),
        SyncMode {
            dry_run: false,
            approval: Approval::Refuse,
            yes_delete: false,
            scope: crate::document_sync::DocumentScope::all(),
            pull: false,
            force_open: false,
        },
    )
    .await;

    assert!(result.is_err(), "refusals fail the run");
    assert_eq!(w.uploads().await, 0);
    assert_eq!(w.read("a/one.pdf"), EDITED);
}

/// A run scoped to one document whose committed pointer already agrees with
/// the live row and its Folder refiles nothing.
#[tokio::test(flavor = "multi_thread")]
async fn a_scoped_run_reports_an_already_reconciled_folder() {
    let id = Uuid::now_v7();
    let mut row = live(id, FILED, "a/one.pdf");
    row["folder"] = "Discovery".into();
    let w = world(vec![row]).await;
    let mut value: serde_json::Value = serde_yaml::from_str(&pointer(id, FILED, 1, None)).unwrap();
    value["folder"] = "Discovery".into();
    put(w.root.path(), ".gitignore", "documents/\n");
    put(
        w.root.path(),
        "blobs/a/one.pdf.yaml",
        serde_yaml::to_string(&value).unwrap(),
    );
    w.serve(id, FILED).await;

    let result = reconcile_project(
        w.root.path(),
        &w.client(),
        SyncMode {
            dry_run: false,
            approval: Approval::Yes,
            yes_delete: false,
            scope: crate::document_sync::DocumentScope(Some("a/one.pdf".into())),
            pull: false,
            force_open: false,
        },
    )
    .await;

    assert!(result.is_ok(), "{result:?}");
    assert!(w
        .server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .all(|request| request.method != wiremock::http::Method::PATCH));
}

/// The committed pointer `pointer` writes, with `keys` set on it.
fn pointer_with(id: Uuid, bytes: &[u8], keys: &serde_json::Value) -> String {
    let mut value: serde_json::Value = serde_yaml::from_str(&pointer(id, bytes, 1, None)).unwrap();
    for (key, set) in keys.as_object().unwrap() {
        value[key] = set.clone();
    }
    serde_yaml::to_string(&value).unwrap()
}

/// One live document filed under Work Product by its committed pointer.
async fn filed_in_work_product() -> World {
    let id = Uuid::now_v7();
    let mut row = live(id, FILED, "doc.pdf");
    row["folder"] = "Work Product".into();
    let w = world(vec![row]).await;
    w.serve(id, FILED).await;
    put(w.root.path(), ".gitignore", "documents/\n");
    put(
        w.root.path(),
        "blobs/doc.pdf.yaml",
        pointer_with(id, FILED, &serde_json::json!({"folder": "Work Product"})),
    );
    w
}

/// Bytes a checkout still keeps in the old folder follow the pointer to its
/// new one. An occupied destination, or a second old copy, stops the run;
/// bytes that belong to another document are not mistaken for this one.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_moves_bytes_to_the_pointers_folder_unless_they_are_ambiguous() {
    let old = "documents/Docket Filings/doc.pdf";
    let new = "documents/Work Product/doc.pdf";

    let w = filed_in_work_product().await;
    put(w.root.path(), old, FILED);
    let (result, _) = w.run_mode("", false, true, false).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(!w.root.path().join(old).exists());
    assert_eq!(std::fs::read(w.root.path().join(new)).unwrap(), FILED);

    let w = filed_in_work_product().await;
    put(w.root.path(), old, FILED);
    put(w.root.path(), new, EDITED);
    let (result, _) = w.run_mode("", false, true, false).await;
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("destination is occupied"), "{error}");

    let w = filed_in_work_product().await;
    put(w.root.path(), old, FILED);
    put(w.root.path(), "documents/Engagement/doc.pdf", FILED);
    let (result, _) = w.run_mode("", false, true, false).await;
    let error = format!("{:#}", result.unwrap_err());
    assert!(error.contains("multiple local copies"), "{error}");

    let w = filed_in_work_product().await;
    put(w.root.path(), old, NEWER);
    put(
        w.root.path(),
        "blobs/other.pdf.yaml",
        pointer_with(
            Uuid::now_v7(),
            NEWER,
            &serde_json::json!({"checkout_path": "Docket Filings/doc.pdf"}),
        ),
    );
    let (result, _) = w.run_mode("", false, true, false).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(std::fs::read(w.root.path().join(old)).unwrap(), NEWER);
    assert_eq!(std::fs::read(w.root.path().join(new)).unwrap(), FILED);
}

/// A committed pointer no one edited takes the folder a colleague's live
/// move gave the document, and nothing is sent back.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_keeps_a_document_where_a_live_move_filed_it() {
    let id = Uuid::now_v7();
    let mut row = live(id, FILED, "doc.pdf");
    row["folder"] = "Work Product".into();
    let w = world(vec![row]).await;
    w.serve(id, FILED).await;
    put(w.root.path(), ".gitignore", "documents/\n");
    put(
        w.root.path(),
        "blobs/doc.pdf.yaml",
        pointer(id, FILED, 1, None),
    );
    git_in(w.root.path(), &["add", "blobs"]);
    git_in(w.root.path(), &["commit", "--quiet", "-m", "file it"]);

    let (result, _) = w.run("").await;

    assert!(result.is_ok(), "{result:?}");
    let written = std::fs::read_to_string(w.root.path().join("blobs/doc.pdf.yaml")).unwrap();
    assert!(written.contains("folder: Work Product"), "{written}");
    assert!(w.sent("PATCH").await.is_empty());
}

/// A live row with no slug cannot take an edit, and a pointer that moved to
/// another path is not a deletion: both are named and left alone.
#[tokio::test(flavor = "multi_thread")]
async fn documents_without_a_reconcilable_identity_are_left_alone() {
    let id = Uuid::now_v7();
    let mut row = live(id, FILED, "unused.pdf");
    row["slug"] = serde_json::Value::Null;
    let w = world(vec![row]).await;
    put(w.root.path(), ".gitignore", "documents/\n");
    let edited = format!("documents/Docket Filings/unclassified/{id}/doc.pdf");
    put(w.root.path(), &edited, EDITED);
    put(
        w.root.path(),
        &format!("blobs/unclassified/{id}/doc.pdf.yaml"),
        pointer(id, FILED, 1, None),
    );
    for pull in [false, true] {
        let (result, asked) = w.run_mode("", false, pull, false).await;
        assert!(result.is_ok(), "{result:?}");
        assert!(asked.is_empty(), "{asked:?}");
    }
    assert_eq!(w.uploads().await, 0);
    assert_eq!(std::fs::read(w.root.path().join(&edited)).unwrap(), EDITED);

    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    remove_pointer(&w, "a/one.pdf", id, "internal");
    let (result, _) = w.run_mode("", false, true, false).await;
    assert!(result.is_ok(), "{result:?}");
    put(
        w.root.path(),
        "blobs/b/two.pdf.yaml",
        pointer(id, FILED, 1, None),
    );
    let (result, asked) = w.run_with("", true).await;
    assert!(result.is_ok(), "{result:?}");
    assert!(asked.is_empty(), "{asked:?}");
    assert_eq!(deletes(&w).await, 0);
}

/// Bytes that arrive with another digest are reported and never written.
#[tokio::test(flavor = "multi_thread")]
async fn a_download_with_another_digest_is_not_written() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "doc.pdf")]).await;
    put(w.root.path(), ".gitignore", "documents/\n");
    w.serve(id, NEWER).await;
    let (result, _) = w.run("").await;
    assert!(result.is_err(), "a mismatch fails the run");
    assert!(!w
        .root
        .path()
        .join("documents/Docket Filings/doc.pdf")
        .exists());
    assert!(!w.root.path().join("blobs/doc.pdf.yaml").exists());
}

/// Signing, notarization, and service records on an older revision are not
/// carried onto new live bytes, in a dry run or a pull.
#[tokio::test(flavor = "multi_thread")]
async fn a_pull_drops_records_that_describe_the_older_revision() {
    let (w, newer) = moved_on(FILED).await;
    let root = w.root.path();
    let committed = pointer_with(
        Uuid::now_v7(),
        FILED,
        &serde_json::json!({
            "signing": {"method": "wet_ink", "signed_on": "2026-09-04"},
            "notarization": [{
                "method": "remote_online", "acknowledged_on": "2026-09-04", "state": "NV",
                "county": "Clark", "commission_expires": "2029-01-31"
            }],
            "service": [{
                "recipient": "Synthetic Recipient", "method": "mail", "served_on": "2026-10-01",
                "address": "1 Example Way", "declarant": "Synthetic Declarant"
            }]
        }),
    );
    let previous = super::read_pointer(&root.join("blobs/e/one.pdf.yaml"))
        .unwrap()
        .unwrap();
    let mut value: serde_json::Value = serde_yaml::from_str(&committed).unwrap();
    value["current_version"]["asset_id"] = previous.current_version.asset_id.to_string().into();
    put(
        root,
        "blobs/e/one.pdf.yaml",
        serde_yaml::to_string(&value).unwrap(),
    );
    w.dry_run(false, false).await.unwrap();
    let (result, _) = w.run_mode("", false, true, false).await;
    assert!(result.is_ok(), "{result:?}");
    let written = super::read_pointer(&root.join("blobs/e/one.pdf.yaml"))
        .unwrap()
        .unwrap();
    assert_eq!(written.current_version.asset_id, newer);
    assert!(written.signing.is_none());
    assert!(written.notarization.is_empty());
    assert!(written.service.is_empty());
}

/// A dry run names an Authority copy it would fetch and a refile the
/// pointer's folder asks for, and sends neither.
#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_names_authority_copies_and_refiles() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "doc.pdf")]).await;
    let root = w.root.path();
    put(
        root,
        "blobs/doc.pdf.yaml",
        pointer_with(id, FILED, &serde_json::json!({"folder": "Discovery"})),
    );
    put(
        root,
        "blobs/cases/roe.html.yaml",
        pointer_with(
            Uuid::now_v7(),
            FILED,
            &serde_json::json!({"kind": "", "authority_id": Uuid::now_v7()}),
        ),
    );
    let before = w.tree();
    w.dry_run(false, false).await.unwrap();
    assert_eq!(w.tree(), before);
    assert!(w.sent("PATCH").await.is_empty());
}

/// An approved new file is uploaded and gets its pointer, and bytes left at
/// the top of `documents/` move into the folder their kind names.
#[tokio::test(flavor = "multi_thread")]
async fn an_approved_new_file_is_filed_and_loose_live_bytes_are_placed() {
    let (id, filed) = (Uuid::now_v7(), Uuid::now_v7());
    let w = world(vec![live(id, FILED, "doc.pdf")]).await;
    let root = w.root.path();
    put(root, ".gitignore", "documents/\n");
    put(root, "documents/doc.pdf", FILED);
    put(root, "documents/memos/one.pdf", b"one");
    let receipt: serde_json::Value =
        serde_yaml::from_str(&pointer(filed, b"one", 1, None)).unwrap();
    w.answer("POST", "documents", 201, receipt).await;

    let (result, asked) = w.run("y").await;

    assert!(result.is_ok(), "{result:?}");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(w.uploads().await, 1);
    let written = super::read_pointer(&root.join("blobs/memos/one.pdf.yaml"))
        .unwrap()
        .unwrap();
    assert_eq!(written.current_version.asset_id, filed);
    assert!(!root.join("documents/doc.pdf").exists());
    assert_eq!(w.read("doc.pdf"), FILED);
}

/// A deletion that succeeded is still a success when the checkout cannot
/// remember it.
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_that_cannot_be_recorded_still_counts() {
    let id = Uuid::now_v7();
    let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
    remove_pointer(&w, "a/one.pdf", id, "internal");
    accept_deletes(&w, &[id]).await;
    std::fs::create_dir(w.root.path().join(".git/navigator-document-deletions")).unwrap();
    let (result, _) = w.run_with("", true).await;
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(deletes(&w).await, 1);
}

/// The whole command: the manifest names the Project and its host, the
/// governing jurisdiction is stored after the documents, and a docket the
/// site refuses to list leaves the Case Timeline as it is.
#[tokio::test]
async fn the_sync_command_stores_the_jurisdiction_and_keeps_an_unreadable_timeline() {
    let w = world(Vec::new()).await;
    let _login = crate::test_paths::stored_login(&w.server.uri());
    let root = w.root.path();
    put(root, ".gitignore", "documents/\n");
    Mock::given(method("GET"))
        .and(path("/app/api/projects"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id": w.project_id, "code": "acme"}
        ])))
        .mount(&w.server)
        .await;
    w.answer("PUT", "jurisdiction", 200, serde_json::json!({}))
        .await;
    w.answer("GET", "docket", 403, serde_json::json!({})).await;
    put(
        root,
        "navigator.yaml",
        format!(
            "project:\n  name: acme\n  host: {}\n  jurisdiction: NV\n",
            w.server.uri()
        ),
    );
    let record = "documents/Case Timeline/DKT 0009 - Withdrawn.yaml";
    let request = |dry_run: bool| super::SyncRequest {
        dry_run,
        yes: true,
        yes_delete: true,
        ..super::SyncRequest::default()
    };
    let run = |dry_run: bool| super::run_project_sync(root, request(dry_run), None);
    assert_eq!(run(true).await, std::process::ExitCode::SUCCESS);
    assert!(w.sent("PUT").await.is_empty());
    put(root, record, "number: '9'\n");
    assert_eq!(run(false).await, std::process::ExitCode::SUCCESS);
    assert_eq!(
        w.sent("PUT").await,
        [serde_json::json!({ "code": "NV" })],
        "only the declared jurisdiction is stored"
    );
    assert!(root.join(record).exists());
    let pull = super::SyncRequest {
        pull: true,
        ..super::SyncRequest::default()
    };
    assert_eq!(
        super::run_project_sync(root, pull, None).await,
        std::process::ExitCode::SUCCESS
    );
    std::fs::remove_file(root.join("navigator.yaml")).unwrap();
    assert_eq!(run(false).await, std::process::ExitCode::from(2));
}

/// At a terminal the command asks before it deletes, then lands the Pointer
/// removal the lawyer confirmed; a manifest without a governing jurisdiction
/// stores none.
#[test]
fn a_deletion_confirmed_at_a_terminal_lands_its_pointer_removal() {
    if crate::test_paths::run_on_terminal(
        concat!(
            module_path!(),
            "::a_deletion_confirmed_at_a_terminal_lands_its_pointer_removal"
        ),
        "y
",
    ) {
        return;
    }
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let id = Uuid::now_v7();
        let w = world(vec![live(id, FILED, "a/one.pdf")]).await;
        let _login = crate::test_paths::stored_login(&w.server.uri());
        let root = w.root.path();
        put(
            root,
            ".gitignore",
            "documents/
",
        );
        put(
            root,
            "navigator.yaml",
            format!(
                "project:
  name: acme
  host: {}
",
                w.server.uri()
            ),
        );
        git_in(root, &["add", ".gitignore", "navigator.yaml"]);
        git_in(root, &["commit", "--quiet", "-m", "scaffold"]);
        remove_pointer(&w, "a/one.pdf", id, "internal");
        let origin = root.join(".git/fixture-origin");
        let origin = origin.to_str().unwrap();
        git_in(root, &["init", "--quiet", "--bare", origin]);
        git_in(root, &["remote", "add", "origin", origin]);
        git_in(root, &["push", "--quiet", "origin", "HEAD:refs/heads/main"]);
        let projects = serde_json::json!([{"id": w.project_id, "code": "acme"}]);
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(projects))
            .mount(&w.server)
            .await;
        let project = serde_json::json!({
            "code": "acme", "status": "open", "brand": "neon",
            "repository_remotes": {"origin": origin}
        });
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{}", w.project_id)))
            .respond_with(ResponseTemplate::new(200).set_body_json(project))
            .mount(&w.server)
            .await;
        w.answer("GET", "docket", 403, serde_json::json!({})).await;
        accept_deletes(&w, &[id]).await;
        let request = super::SyncRequest::default();
        let exit = super::run_project_sync(root, request, None).await;
        assert_eq!(exit, std::process::ExitCode::SUCCESS);
        assert_eq!(deletes(&w).await, 1);
        assert!(w.sent("PUT").await.is_empty());
    });
}

fn parsed(yaml: &str) -> model::document_pointers::DocumentPointer {
    model::document_pointers::DocumentPointer::from_yaml(yaml).unwrap()
}

fn summary(id: Uuid, bytes: &[u8], slug: &str) -> crate::remote::LiveDocumentSummary {
    serde_json::from_value(live(id, bytes, slug)).unwrap()
}

fn plans(
    root: &Path,
    documents: Vec<crate::remote::LiveDocumentSummary>,
    scope: &super::DocumentScope,
) -> Result<Vec<super::ProjectSyncPlan>> {
    super::project_sync_plans_scoped(
        root,
        documents,
        &super::RemovedPointers::default(),
        scope,
        &super::LiveService::new(),
    )
}

fn staged(target: &Path, staged: &Path) -> super::StagedPull {
    super::StagedPull {
        target: target.to_path_buf(),
        staged: staged.to_path_buf(),
        require_absent: false,
        delete_sha256: None,
    }
}

/// A plan covers only its scope, and a live row or a local copy it cannot
/// read stops the run before anything is written.
#[test]
fn a_plan_stays_in_scope_and_refuses_what_it_cannot_read() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let row = || summary(Uuid::now_v7(), FILED, "a/one.pdf");
    let elsewhere = super::DocumentScope(Some("b".into()));
    assert!(plans(root, vec![row()], &elsewhere).unwrap().is_empty());

    let all = super::DocumentScope::all();
    let mut invalid = row();
    invalid.sha256_hex = "not a digest".into();
    let error = plans(root, vec![invalid], &all).err().unwrap().to_string();
    assert!(
        error.starts_with("invalid live pointer for a/one.pdf"),
        "{error}"
    );

    let target = plans(root, vec![row()], &all).unwrap()[0]
        .document_target
        .clone();
    std::fs::create_dir_all(&target).unwrap();
    let error = plans(root, vec![row()], &all).err().unwrap().to_string();
    assert_eq!(error, format!("read {}", target.display()));
}

/// Only a download, a replacement, or a rewritten pointer is work for a pull.
#[test]
fn a_pull_never_uploads_or_deletes() {
    use super::{Decision, Step};
    let fixture = tempfile::tempdir().unwrap();
    let document = summary(Uuid::now_v7(), FILED, "a/one.pdf");
    let mut plan = plans(fixture.path(), vec![document], &super::DocumentScope::all())
        .unwrap()
        .remove(0);
    for (decision, step) in [
        (Decision::Download, Step::Fetch),
        (Decision::ReplaceLocal, Step::Fetch),
        (Decision::RewritePointer, Step::Pointer),
        (Decision::CouldNotReconcile("diverged"), Step::Unreconciled),
        (Decision::Nothing, Step::Nothing),
        (Decision::UploadNew, Step::Nothing),
        (Decision::Upload, Step::Nothing),
        (Decision::Conflict, Step::Nothing),
        (Decision::SoftDelete, Step::Nothing),
    ] {
        plan.decision = decision;
        assert_eq!(super::pull_step(&plan), step, "{decision:?}");
    }
}

/// Bytes that change between the plan and the copy are not published at the
/// document's new placement.
#[tokio::test]
async fn a_placement_whose_source_changes_while_staging_is_refused() {
    let w = world(Vec::new()).await;
    let root = w.root.path();
    let id = Uuid::now_v7();
    let mut row = summary(id, FILED, "one.pdf");
    row.folder = Some("Engagement".into());
    let plan = || {
        plans(root, vec![row.clone()], &super::DocumentScope::all())
            .unwrap()
            .remove(0)
    };
    put(
        root,
        "blobs/one.pdf.yaml",
        plan().pointer.to_yaml().unwrap(),
    );
    put(root, "documents/Work Product/one.pdf", FILED);
    let plan = plan();
    let source = plan.previous_document_target.clone().unwrap();
    std::fs::write(&source, EDITED).unwrap();
    let staging = tempfile::tempdir().unwrap();
    let error = super::stage_project_sync(&[(&plan, false)], &[], &w.client(), &staging)
        .await
        .err()
        .unwrap();
    assert_eq!(
        error.to_string(),
        "document placement source changed while staging"
    );
    assert_eq!(std::fs::read(&source).unwrap(), EDITED);
}

/// A publication that fails puts every target back; one that has committed
/// keeps what it published and reports the folder it could not remove.
#[test]
fn a_failed_publication_is_undone_and_a_committed_one_is_kept() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let begin = |targets: &[&Path]| {
        let staging = tempfile::tempdir().unwrap();
        put(staging.path(), "downloads/new", b"new");
        let staged = targets
            .iter()
            .map(|target| staged(target, &staging.path().join("downloads/new")))
            .collect();
        super::begin_pull_transaction(root, staging, staged).unwrap()
    };
    let (first, second) = (
        root.join("documents/a/first.pdf"),
        root.join("documents/b/second.pdf"),
    );
    put(root, "documents/a/first.pdf", b"before");
    std::fs::create_dir_all(second.parent().unwrap()).unwrap();

    let mut transaction = begin(&[&first, &second]);
    let locked = Locked::new(second.parent().unwrap());
    let error = super::publish_or_roll_back(root, &mut transaction).unwrap_err();
    assert_eq!(error.to_string(), format!("publish {}", second.display()));
    assert_eq!(std::fs::read(&first).unwrap(), b"before");
    assert!(!transaction.path.exists());
    drop(locked);

    let mut transaction = begin(&[&first, &second]);
    put(&transaction.path, "locked/leftover", b"");
    let locked = Locked::new(&transaction.path.join("locked"));
    let error = super::publish_or_roll_back(root, &mut transaction).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("remove completed pull transaction"),
        "{error}"
    );
    assert_eq!(std::fs::read(&first).unwrap(), b"new");
    assert_eq!(std::fs::read(&second).unwrap(), b"new");
    drop(locked);
    super::recover_interrupted_pull(root).unwrap();
    assert_eq!(
        std::fs::read(&first).unwrap(),
        b"new",
        "recovery never undoes a committed publication"
    );
}

/// A pointer below `cases/` that names no Authority is an ordinary document,
/// so no archive is fetched for it and no sidecar is removed beside it.
#[test]
fn a_pointer_without_an_authority_has_no_archive_to_copy() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let all = super::DocumentScope::all();
    put(
        root,
        "blobs/cases/roe.html.yaml",
        pointer(Uuid::now_v7(), FILED, 1, None),
    );
    put(
        root,
        "documents/cases/roe.html.authority.yaml",
        "class: x\n",
    );
    assert!(super::authority_copies(root, &all).unwrap().is_empty());
    super::cleanup_filed_sidecars(root, &all).unwrap();
    assert!(root
        .join("documents/cases/roe.html.authority.yaml")
        .exists());
    super::recover_interrupted_pull_scoped(root, &super::DocumentScope(Some("cases".into())))
        .unwrap();
}

/// A capture whose name leaves no room for `.authority.yaml` cannot have a
/// sidecar inspected, and the run says which path it could not read.
#[test]
fn a_sidecar_path_the_filesystem_cannot_hold_is_an_error() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let name = format!("{}.html", "n".repeat(240));
    let mut value: serde_json::Value =
        serde_yaml::from_str(&pointer(Uuid::now_v7(), FILED, 1, None)).unwrap();
    value["authority_id"] = Uuid::now_v7().to_string().into();
    value["kind"] = "".into();
    put(
        root,
        &format!("blobs/cases/{name}.yaml"),
        serde_yaml::to_string(&value).unwrap(),
    );
    std::fs::create_dir_all(root.join("documents/cases")).unwrap();
    let error = super::cleanup_filed_sidecars(root, &super::DocumentScope::all()).unwrap_err();
    assert!(error.to_string().starts_with("inspect "), "{error}");
}

/// The layout move names both ends of a pointer it cannot move.
#[test]
fn a_legacy_pointer_that_cannot_move_stays_where_it_is() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    put(
        root,
        "documents/a/one.pdf.yaml",
        pointer(Uuid::now_v7(), FILED, 1, None),
    );
    std::fs::create_dir_all(root.join("blobs/a")).unwrap();
    let _locked = Locked::new(&root.join("blobs/a"));
    let error = super::migrate_legacy_layout(root).unwrap_err().to_string();
    assert!(error.starts_with("move "), "{error}");
    assert!(error.ends_with("blobs/a/one.pdf.yaml"), "{error}");
    assert!(root.join("documents/a/one.pdf.yaml").is_file());
}

/// Timeline records that cannot be written or removed name the record.
#[tokio::test]
async fn a_timeline_folder_that_cannot_change_names_the_record() {
    let w = world(Vec::new()).await;
    let root = w.root.path();
    let withdrawn = "documents/Case Timeline/DKT 0009 - Withdrawn.yaml";
    put(root, withdrawn, "number: '9'\n");
    let _locked = Locked::new(&root.join("documents/Case Timeline"));
    let docket = async |entries: serde_json::Value| {
        w.server.reset().await;
        w.answer(
            "GET",
            "docket",
            200,
            serde_json::json!({ "entries": entries }),
        )
        .await;
        super::sync_case_timeline(root, &w.client(), "acme", false, true)
            .await
            .unwrap_err()
            .to_string()
    };
    let entry = serde_json::json!({
        "id": Uuid::now_v7(), "entry_number": "4", "kind": "hearing",
        "title": "Notice of Hearing", "party": "Court",
        "filed_or_served_on": "2026-03-05", "scheduled_on": "2026-04-01T16:00:00Z",
        "supersedes": null, "document_asset_id": null
    });
    assert_eq!(
        docket(serde_json::json!([entry])).await,
        "write documents/Case Timeline/DKT 0004 - Notice of Hearing.yaml"
    );
    assert_eq!(
        docket(serde_json::json!([])).await,
        format!("remove {withdrawn}")
    );
    assert!(root.join(withdrawn).exists());
}

/// A receipt's recorded details travel with a new revision of its bytes, and
/// a path that names no file is never uploaded.
#[tokio::test]
async fn an_uploaded_receipt_keeps_its_details() {
    let id = Uuid::now_v7();
    let w = world(Vec::new()).await;
    let root = w.root.path();
    let mut receipt = parsed(&pointer(id, FILED, 1, None));
    receipt.kind = "receipt".into();
    receipt.receipt = serde_json::from_value(serde_json::json!({
        "amount_cents": 1250, "currency": "USD",
        "payee": "Sample Court", "category": "court_filing_fee"
    }))
    .unwrap();
    w.accept_uploads(Uuid::now_v7(), EDITED, 2, id).await;
    let client = w.client();
    let upload = |path: std::path::PathBuf| {
        let (client, receipt) = (&client, &receipt);
        async move {
            super::resolve_pointer_for_binary(
                client,
                None,
                &path,
                EDITED,
                Path::new("Costs/fee.pdf"),
                "fee.pdf",
                Some(receipt),
                None,
                None,
            )
            .await
        }
    };
    let error = upload("/".into()).await.unwrap_err();
    assert_eq!(error.to_string(), "file path has no filename");
    assert_eq!(w.uploads().await, 0);
    upload(root.join("documents/Costs/fee.pdf")).await.unwrap();
    let sent = w.sent("POST").await;
    assert_eq!(
        sent[0]["metadata"]["receipt"]["payee"], "Sample Court",
        "{sent:?}"
    );
}
