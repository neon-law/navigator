//! What a push to a Project's main branch updates: the Navigator version its
//! manifest pins, then File-Ready notices for the revisions that landed.

use std::collections::BTreeMap;
use std::path::PathBuf;

use cloud::forge::ForgeService as _;
use cloud::ForgejoForge;
use model::document_pointers::{documents_path, DocumentPointer};
use serde_json::Value;

use super::{repo_coordinates, ForgejoPushReceipt, JjPushPipeline};

impl JjPushPipeline {
    pub(super) async fn deliver_file_ready(
        &self,
        receipt: &ForgejoPushReceipt,
        update: &Value,
    ) -> Result<(), String> {
        let (owner, code) = repo_coordinates(&receipt.repo_full_name)?;
        let Some(project) = store::projects::find_by_code(&self.application_store, code)
            .await
            .map_err(|_| "Could not resolve the Project for the File-Ready push")?
        else {
            return self.skip_file_ready(receipt).await;
        };
        let firm_id = project.firm_id.ok_or("The Project has no owning Firm")?;
        let firm = store::firms::find_by_id(&self.application_store, firm_id)
            .await
            .map_err(|_| "Could not resolve the Project's Firm")?;
        if firm.is_none_or(|firm| firm.slug != owner) {
            return Err("The push repository does not belong to the Project's Firm".into());
        }
        let after = update["after"]
            .as_str()
            .ok_or("The main push has no destination commit")?;
        let before = update["before"]
            .as_str()
            .filter(|sha| sha.bytes().any(|byte| byte != b'0'));
        let root = self
            .forgejo_root_url
            .as_deref()
            .ok_or("The Forgejo origin is unconfigured")?;
        let token = self.credentials.forgejo_token(project.id).await?;
        let forge = ForgejoForge::new(root, owner, &token)
            .map_err(|_| "Could not build the Firm's Forgejo client")?;
        // Main's current manifest, not the pushed commit's: a late redelivery
        // must not put an older release back.
        let manifest = forge
            .read_file(code, rules::project_manifest::FILE)
            .await
            .map_err(|_| "Could not read the Project's navigator.yaml from Forgejo")?;
        store::projects::record_manifest(project.id, manifest.as_deref())
            .await
            .map_err(|_| "Could not record the Project's Navigator version")?;
        let ready = ready_pointers(&forge, code, before, after).await?;
        if ready.is_empty() {
            return self.skip_file_ready(receipt).await;
        }
        let token = self.credentials.slack_bot_token(project.id).await?;
        let slack = self.slack_client(token);
        let channel = self.project_channel(&slack, project.id, code).await?;
        slack
            .verify_private_file_channel(&channel)
            .await
            .map_err(|error| format!("Could not verify the Project's Slack channel: {error}"))?;

        let mut files = Vec::with_capacity(ready.len());
        for (filename, pointer) in ready {
            let revision = pointer.current_version;
            let asset = store::assets::find_by_id(&self.application_store, revision.asset_id)
                .await
                .map_err(|_| "Could not read a File-Ready asset")?
                .filter(|asset| {
                    asset.project_id == Some(project.id)
                        && asset.deleted_at.is_none()
                        && asset.purged_at.is_none()
                        && asset.sha256_hex == revision.sha256
                        && asset.byte_size == revision.size_bytes
                })
                .ok_or("The File-Ready pointer does not match a live asset on this Project")?;
            let bytes = self
                .storage
                .get(&asset.storage_key)
                .await
                .map_err(|_| "Could not download a File-Ready Blob")?
                .bytes;
            if i64::try_from(bytes.len()).ok() != Some(revision.size_bytes)
                || store::assets::sha256_hex(&bytes) != revision.sha256
            {
                return Err("A File-Ready Blob did not match its pointer".into());
            }
            files.push(
                slack
                    .stage_file(&filename, bytes)
                    .await
                    .map_err(|error| format!("Could not upload a File-Ready file: {error}"))?,
            );
        }

        // One Slack completion shares the files and the update together.
        slack
            .share_files(&channel, "File-Ready documents from Forgejo", files)
            .await
            .map_err(|error| format!("Could not share File-Ready files: {error}"))
    }

    async fn skip_file_ready(&self, receipt: &ForgejoPushReceipt) -> Result<(), String> {
        super::forgejo_push_webhook_journal::mark_skipped(&self.journal, receipt.id)
            .await
            .map_err(|_| "Could not mark the File-Ready push skipped".to_owned())?;
        Ok(())
    }
}

async fn ready_pointers(
    forge: &ForgejoForge,
    code: &str,
    before: Option<&str>,
    after: &str,
) -> Result<Vec<(String, DocumentPointer)>, String> {
    let mut pending = vec![("blobs".to_owned(), before)];
    let mut ready = Vec::new();
    while let Some((directory, previous_commit)) = pending.pop() {
        let previous = match previous_commit {
            Some(revision) => forge
                .pointer_directory_at(code, &directory, revision)
                .await
                .map_err(|_| "Could not list the previous Project pointers")?,
            None => Vec::new(),
        };
        let previous: BTreeMap<_, _> = previous
            .into_iter()
            .map(|entry| (entry.name.clone(), entry))
            .collect();
        for entry in forge
            .pointer_directory_at(code, &directory, after)
            .await
            .map_err(|_| "Could not list the landed Project pointers")?
        {
            let prior = previous.get(&entry.name);
            if prior.is_some_and(|prior| prior.sha == entry.sha && prior.kind == entry.kind) {
                continue;
            }
            let path = format!("{directory}/{}", entry.name);
            if entry.kind == "dir" {
                let had_directory = prior.is_some_and(|prior| prior.kind == "dir");
                pending.push((path, previous_commit.filter(|_| had_directory)));
                continue;
            }
            if entry.kind != "file" {
                continue;
            }
            let Some(slug) = path.strip_prefix("blobs/").and_then(|path| {
                path.strip_suffix(".yaml")
                    .or_else(|| path.strip_suffix(".yml"))
            }) else {
                continue;
            };
            let pointer = read_pointer(forge, code, &path, after).await?;
            let Some(placement) = ready_path(slug, &pointer) else {
                continue;
            };
            if let Some(revision) =
                previous_commit.filter(|_| prior.is_some_and(|prior| prior.kind == "file"))
            {
                let prior = read_pointer(forge, code, &path, revision).await?;
                if ready_path(slug, &prior).as_ref() == Some(&placement)
                    && prior.current_version.sha256 == pointer.current_version.sha256
                {
                    continue;
                }
            }
            let filename = placement
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("A File-Ready document has no filename")?;
            ready.push((filename.to_owned(), pointer));
        }
    }
    Ok(ready)
}

async fn read_pointer(
    forge: &ForgejoForge,
    code: &str,
    path: &str,
    revision: &str,
) -> Result<DocumentPointer, String> {
    let raw = forge
        .read_file_at(code, path, Some(revision))
        .await
        .map_err(|_| "Could not read a Project pointer from Forgejo")?
        .ok_or("A listed Project pointer is missing from its Forgejo commit")?;
    DocumentPointer::from_yaml(&raw).map_err(|_| "A changed Project pointer is invalid".into())
}

fn ready_path(slug: &str, pointer: &DocumentPointer) -> Option<PathBuf> {
    if pointer.authority_id.is_some() {
        return None;
    }
    let path = PathBuf::from(
        pointer
            .checkout_path
            .clone()
            .unwrap_or_else(|| documents_path(slug, &pointer.matter_folder())),
    );
    let filename = path.file_name()?.to_str()?;
    let parent = path.parent()?;
    (!filename.starts_with('.') && parent.iter().any(|part| part == "File-Ready")).then_some(path)
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use super::*;
    use serde_json::json;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn pointer(placement: Option<&str>, sha: char) -> String {
        let mut raw = format!(
            "kind: pleading\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 12\n",
            sha.to_string().repeat(64)
        );
        if let Some(placement) = placement {
            writeln!(raw, "checkout_path: '{placement}'").unwrap();
        }
        raw
    }

    fn ready_filename(slug: &str, pointer: &DocumentPointer) -> Option<String> {
        ready_path(slug, pointer)?
            .file_name()?
            .to_str()
            .map(str::to_owned)
    }

    #[test]
    fn only_documents_placed_inside_file_ready_are_selected() {
        let normal = DocumentPointer::from_yaml(&pointer(None, 'a')).unwrap();
        assert_eq!(
            ready_filename("motion/File-Ready/answer.pdf", &normal),
            Some("answer.pdf".to_owned())
        );
        assert_eq!(ready_filename("motion/Drafts/answer.pdf", &normal), None);
        assert_eq!(
            ready_filename("motion/Not-File-Ready/answer.pdf", &normal),
            None
        );
        assert_eq!(ready_filename("motion/File-Ready/.DS_Store", &normal), None);

        let moved =
            DocumentPointer::from_yaml(&pointer(Some("motion/File-Ready/order.pdf"), 'a')).unwrap();
        assert_eq!(
            ready_filename("order.pdf", &moved),
            Some("order.pdf".to_owned())
        );
        let draft =
            DocumentPointer::from_yaml(&pointer(Some("motion/Drafts/order.pdf"), 'a')).unwrap();
        assert_eq!(ready_filename("motion/File-Ready/order.pdf", &draft), None);
    }

    #[tokio::test]
    async fn a_landed_push_selects_moves_and_new_bytes_but_skips_metadata_and_removals() {
        let server = MockServer::start().await;
        let contents = "/api/v1/repos/synthetic/project/contents/blobs";
        let base = "/api/v1/repos/synthetic/project/raw/blobs";
        let entry = |name: &str, sha: &str| json!({"name": name, "sha": sha, "type": "file"});
        let rows = [
            (
                "old",
                json!([
                    entry("moved.yaml", "1"),
                    entry("revised.yaml", "2"),
                    entry("metadata.yaml", "3"),
                    entry("removed.yaml", "4")
                ]),
            ),
            (
                "new",
                json!([
                    entry("moved.yaml", "5"),
                    entry("revised.yaml", "6"),
                    entry("metadata.yaml", "7")
                ]),
            ),
        ];
        for (revision, body) in rows {
            Mock::given(method("GET"))
                .and(path(contents))
                .and(query_param("ref", revision))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
        }
        for (name, old_path, new_path, landed_sha) in [
            ("moved", "Drafts/moved.pdf", "File-Ready/moved.pdf", 'a'),
            (
                "revised",
                "File-Ready/revised.pdf",
                "File-Ready/revised.pdf",
                'b',
            ),
            (
                "metadata",
                "File-Ready/metadata.pdf",
                "File-Ready/metadata.pdf",
                'a',
            ),
        ] {
            for (revision, placement, sha) in
                [("old", old_path, 'a'), ("new", new_path, landed_sha)]
            {
                Mock::given(method("GET"))
                    .and(path(format!("{base}/{name}.yaml")))
                    .and(query_param("ref", revision))
                    .respond_with(
                        ResponseTemplate::new(200).set_body_string(pointer(Some(placement), sha)),
                    )
                    .expect(1)
                    .mount(&server)
                    .await;
            }
        }
        let forge = ForgejoForge::new(&server.uri(), "synthetic", "fake-token").unwrap();
        let files = ready_pointers(&forge, "project", Some("old"), "new")
            .await
            .unwrap();
        assert_eq!(
            files
                .iter()
                .map(|(name, _)| name.as_str())
                .collect::<Vec<_>>(),
            ["moved.pdf", "revised.pdf"]
        );
    }

    const PDF: &[u8] = b"%PDF-synthetic File-Ready";
    const MAIN: &str = "refs/heads/main";

    fn pointer_for(asset: uuid::Uuid, sha256: &str, size: usize, placement: &str) -> String {
        format!(
            "kind: pleading\nvisibility: internal\ncurrent_version:\n  version: 1\n  asset_id: {asset}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {sha256}\n  size_bytes: {size}\ncheckout_path: '{placement}'\n"
        )
    }

    /// A Firm-owned Project with a recorded private Slack channel, one live
    /// asset whose bytes are in storage, and a journaled main push.
    struct Scene {
        pipeline: JjPushPipeline,
        receipt: ForgejoPushReceipt,
        journal: Arc<store::postgres::PostgresDb>,
        storage: Arc<dyn cloud::StorageService>,
        project: store::projects::Project,
        asset: uuid::Uuid,
        sha256: String,
        forgejo: MockServer,
        slack: MockServer,
    }

    use std::sync::Arc;
    use store::postgres::forgejo_push_webhook_journal::{self as journal, ReceiptStatus};

    async fn scene(owner_override: Option<&str>) -> Scene {
        let db = store::application_store::ApplicationStore::uninitialized();
        store::test_support::seed_compiled_brands_postgres(&db).await;
        let brand = format!(
            "fileready{}",
            &uuid::Uuid::new_v4().simple().to_string()[..8]
        );
        let (firm, _) = store::test_support::seed_firm_with_new_brand(&db, &brand).await;
        let slug = store::firms::find_by_id(&db, firm)
            .await
            .unwrap()
            .unwrap()
            .slug;
        let project =
            store::test_support::seed_project_on_firm(&db, Some(firm), "File Ready matter").await;
        store::projects::set_internal_slack_channel(
            &db,
            project.id,
            "G1FILEREADY",
            &cloud::slack_channel_url("G1FILEREADY"),
        )
        .await
        .unwrap();
        let storage = crate::test_support::fs_storage().await;
        let sha256 = store::assets::sha256_hex(PDF);
        let key = format!("blobs/{sha256}-{}", uuid::Uuid::new_v4().simple());
        storage.put(&key, PDF, "application/pdf").await.unwrap();
        let asset = uuid::Uuid::now_v7();
        let pg = store::postgres::PostgresDb::application().await.unwrap();
        sqlx::query(
            "INSERT INTO asset (id,storage_key,content_type,byte_size,sha256_hex,visibility,project_id) \
             VALUES ($1,$2,'application/pdf',$3,$4,'internal',$5)",
        )
        .bind(asset)
        .bind(&key)
        .bind(i64::try_from(PDF.len()).unwrap())
        .bind(&sha256)
        .bind(project.id)
        .execute(pg.pool())
        .await
        .unwrap();
        let journal = Arc::new(pg);
        let owner = owner_override.unwrap_or(&slug);
        let receipt = journal::journal_verified_push(
            &journal,
            &journal::NewPushReceipt {
                delivered_at: chrono::Utc::now(),
                repo_full_name: format!("{owner}/{}", project.code),
                ref_updates: json!([{"ref": MAIN, "before": "0".repeat(40), "after": "landed"}]),
                payload: "{}".into(),
            },
        )
        .await
        .unwrap();
        let forgejo = MockServer::start().await;
        let slack = MockServer::start().await;
        let pipeline = JjPushPipeline::with_credentials(
            journal.clone(),
            db,
            storage.clone(),
            Arc::new(super::super::FixedPushCredentials {
                forgejo_token: "fake-forgejo-token".into(),
                slack_bot_token: Some("xoxb-fake".into()),
            }),
            Some(forgejo.uri()),
            Some(slack.uri()),
        );
        Scene {
            pipeline,
            receipt,
            journal,
            storage,
            project,
            asset,
            sha256,
            forgejo,
            slack,
        }
    }

    impl Scene {
        fn repo(&self, endpoint: &str) -> String {
            format!("/api/v1/repos/{}/{endpoint}", self.receipt.repo_full_name)
        }

        async fn landed(&self, entries: Value, pointer: &str) {
            Mock::given(method("GET"))
                .and(path(self.repo("contents/blobs")))
                .and(query_param("ref", "landed"))
                .respond_with(ResponseTemplate::new(200).set_body_json(entries))
                .mount(&self.forgejo)
                .await;
            Mock::given(method("GET"))
                .and(path(self.repo("contents/blobs/nested")))
                .and(query_param("ref", "landed"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
                .mount(&self.forgejo)
                .await;
            Mock::given(method("GET"))
                .and(path(self.repo("raw/blobs/motion.yaml")))
                .and(query_param("ref", "landed"))
                .respond_with(ResponseTemplate::new(200).set_body_string(pointer.to_owned()))
                .mount(&self.forgejo)
                .await;
        }

        async fn private_channel(&self, is_private: bool) {
            Mock::given(method("GET"))
                .and(path("/conversations.info"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true,
                    "channel": {"id": "G1FILEREADY", "name": "synthetic-project", "is_private": is_private,
                        "is_archived": false, "is_shared": false,
                        "is_ext_shared": false, "is_pending_ext_shared": false}
                })))
                .mount(&self.slack)
                .await;
        }

        fn ready_pointer(&self) -> String {
            pointer_for(
                self.asset,
                &self.sha256,
                PDF.len(),
                "motion/File-Ready/motion.pdf",
            )
        }

        async fn deliver(&self) -> Result<(), String> {
            self.pipeline
                .deliver_file_ready(&self.receipt, &self.receipt.ref_updates[0])
                .await
        }

        async fn status(&self) -> ReceiptStatus {
            journal::by_event_key(&self.journal, &self.receipt.event_key)
                .await
                .unwrap()
                .unwrap()
                .status
        }
    }

    fn listing() -> Value {
        json!([
            {"name": "motion.yaml", "sha": "1", "type": "file"},
            {"name": "nested", "sha": "2", "type": "dir"},
            {"name": "link.yaml", "sha": "3", "type": "symlink"},
            {"name": "notes.txt", "sha": "4", "type": "file"}
        ])
    }

    #[tokio::test]
    async fn a_main_push_shares_the_landed_file_ready_documents_in_slack() {
        store::test_support::with_postgres(async {
            let scene = scene(None).await;
            scene.landed(listing(), &scene.ready_pointer()).await;
            scene.private_channel(true).await;
            Mock::given(method("POST"))
                .and(path("/files.getUploadURLExternal"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true, "file_id": "F1", "upload_url": format!("{}/upload", scene.slack.uri())
                })))
                .expect(1)
                .mount(&scene.slack)
                .await;
            Mock::given(method("POST"))
                .and(path("/upload"))
                .and(wiremock::matchers::body_bytes(PDF.to_vec()))
                .respond_with(ResponseTemplate::new(200))
                .expect(1)
                .mount(&scene.slack)
                .await;
            Mock::given(method("POST"))
                .and(path("/files.completeUploadExternal"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"ok": true})))
                .expect(1)
                .mount(&scene.slack)
                .await;
            scene.deliver().await.unwrap();
        })
        .await;
    }

    /// The version is main's own pin. A read Forgejo refuses fails the push for redelivery and keeps the last one.
    #[tokio::test]
    async fn a_main_push_records_the_navigator_version_its_manifest_pins() {
        store::test_support::with_postgres(async {
            let scene = scene(None).await;
            scene.landed(json!([]), "").await;
            let recorded = async || {
                store::projects::find_by_id(
                    &store::application_store::ApplicationStore::uninitialized(),
                    scene.project.id,
                )
                .await
                .unwrap()
                .unwrap()
                .navigator_version
            };
            let manifest = async |response: ResponseTemplate| {
                Mock::given(method("GET"))
                    .and(path(scene.repo("raw/navigator.yaml")))
                    .respond_with(response)
                    .up_to_n_times(1)
                    .mount(&scene.forgejo)
                    .await;
            };
            assert_eq!(recorded().await, None);
            manifest(ResponseTemplate::new(200).set_body_string("version: 26.12.1\n")).await;
            scene.deliver().await.unwrap();
            assert_eq!(recorded().await.as_deref(), Some("26.12.1"));

            manifest(ResponseTemplate::new(403)).await;
            assert_eq!(
                scene.deliver().await.unwrap_err(),
                "Could not read the Project's navigator.yaml from Forgejo"
            );
            assert_eq!(recorded().await.as_deref(), Some("26.12.1"));
        })
        .await;
    }

    #[tokio::test]
    async fn a_pointer_that_does_not_match_its_asset_or_blob_is_refused() {
        store::test_support::with_postgres(async {
            let mismatched = scene(None).await;
            mismatched
                .landed(
                    listing(),
                    &pointer_for(
                        mismatched.asset,
                        &"f".repeat(64),
                        PDF.len(),
                        "motion/File-Ready/motion.pdf",
                    ),
                )
                .await;
            mismatched.private_channel(true).await;
            let error = mismatched.deliver().await.unwrap_err();
            assert!(error.contains("does not match a live asset"), "{error}");

            let tampered = scene(None).await;
            tampered.landed(listing(), &tampered.ready_pointer()).await;
            tampered.private_channel(true).await;
            let key = store::assets::find_by_id(
                &store::application_store::ApplicationStore::uninitialized(),
                tampered.asset,
            )
            .await
            .unwrap()
            .unwrap()
            .storage_key;
            tampered
                .storage
                .put(&key, b"other bytes entirely!!!!!", "application/pdf")
                .await
                .unwrap();
            let error = tampered.deliver().await.unwrap_err();
            assert_eq!(error, "A File-Ready Blob did not match its pointer");
        })
        .await;
    }

    #[tokio::test]
    async fn a_channel_that_is_not_private_receives_nothing() {
        store::test_support::with_postgres(async {
            let scene = scene(None).await;
            scene.landed(listing(), &scene.ready_pointer()).await;
            scene.private_channel(false).await;
            let error = scene.deliver().await.unwrap_err();
            assert!(error.starts_with("Could not verify"), "{error}");
        })
        .await;
    }

    #[tokio::test]
    async fn a_push_with_nothing_file_ready_or_no_project_is_skipped() {
        store::test_support::with_postgres(async {
            let drafts = scene(None).await;
            let draft = pointer_for(
                drafts.asset,
                &drafts.sha256,
                PDF.len(),
                "motion/Drafts/motion.pdf",
            );
            drafts.landed(listing(), &draft).await;
            drafts.deliver().await.unwrap();
            assert_eq!(drafts.status().await, ReceiptStatus::Skipped);

            let mut unknown = scene(None).await;
            unknown.receipt.repo_full_name = "synthetic/no-such-project".into();
            unknown.deliver().await.unwrap();
            assert_eq!(unknown.status().await, ReceiptStatus::Skipped);
        })
        .await;
    }

    #[tokio::test]
    async fn a_push_outside_the_projects_firm_or_configuration_fails() {
        store::test_support::with_postgres(async {
            let foreign = scene(Some("another-firm")).await;
            assert_eq!(
                foreign.deliver().await.unwrap_err(),
                "The push repository does not belong to the Project's Firm"
            );

            let mut scene = scene(None).await;
            let error = scene
                .pipeline
                .deliver_file_ready(&scene.receipt, &json!({"ref": MAIN}))
                .await
                .unwrap_err();
            assert_eq!(error, "The main push has no destination commit");

            scene.pipeline.forgejo_root_url = None;
            assert_eq!(
                scene.deliver().await.unwrap_err(),
                "The Forgejo origin is unconfigured"
            );

            let db = store::application_store::ApplicationStore::uninitialized();
            let unowned = store::test_support::seed_project_on_firm(&db, None, "Unowned").await;
            scene.receipt.repo_full_name = format!("synthetic/{}", unowned.code);
            assert_eq!(
                scene.deliver().await.unwrap_err(),
                "The Project has no owning Firm"
            );
            assert_ne!(scene.project.id, unowned.id);
        })
        .await;
    }

    /// A refused upload or share is an error the push retries, and so is a skip the journal cannot record.
    #[tokio::test]
    async fn a_slack_refusal_or_a_lost_journal_is_named() {
        store::test_support::with_native_application_fixture(|_, pg| async move {
            let scene = scene(None).await;
            scene.landed(listing(), &scene.ready_pointer()).await;
            scene.private_channel(true).await;
            let error = scene.deliver().await.unwrap_err();
            assert!(error.starts_with("Could not upload a File-Ready file"), "{error}");
            Mock::given(method("POST"))
                .and(path("/files.getUploadURLExternal"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                    "ok": true, "file_id": "F1", "upload_url": format!("{}/upload", scene.slack.uri())
                })))
                .mount(&scene.slack)
                .await;
            Mock::given(method("POST"))
                .and(path("/upload"))
                .respond_with(ResponseTemplate::new(200))
                .mount(&scene.slack)
                .await;
            let error = scene.deliver().await.unwrap_err();
            assert!(error.starts_with("Could not share File-Ready files"), "{error}");
            pg.pool().close().await;
            assert_eq!(
                scene.pipeline.skip_file_ready(&scene.receipt).await.unwrap_err(),
                "Could not mark the File-Ready push skipped"
            );
        })
        .await;
    }

    /// A folder that already existed is compared with its earlier listing, an Authority capture is never a
    /// Project document, and a pointer that does not parse is refused.
    #[tokio::test]
    async fn an_existing_folder_is_compared_and_an_authority_is_left_alone() {
        let server = MockServer::start().await;
        let forge = ForgejoForge::new(&server.uri(), "synthetic", "fake-token").unwrap();
        let get = async |endpoint: &str, revision: &str, body: ResponseTemplate| {
            Mock::given(method("GET"))
                .and(path(format!("/api/v1/repos/synthetic/project/{endpoint}")))
                .and(query_param("ref", revision))
                .respond_with(body)
                .mount(&server)
                .await;
        };
        for (revision, folder, file) in [("old", "1", "3"), ("new", "2", "3"), ("bad", "4", "5")] {
            let rows = json!([{"name": "File-Ready", "sha": folder, "type": "dir"}]);
            let rows = ResponseTemplate::new(200).set_body_json(rows);
            get("contents/blobs", revision, rows).await;
            let mut rows = vec![json!({"name": "same.yaml", "sha": "0", "type": "file"})];
            if revision != "old" {
                rows.push(json!({"name": "opinion.yaml", "sha": file, "type": "file"}));
            }
            let rows = ResponseTemplate::new(200).set_body_json(rows);
            get("contents/blobs/File-Ready", revision, rows).await;
        }
        let authority = format!(
            "authority_id: 00000000-0000-0000-0000-000000000002\n{}  canonical_url: https://example.test/opinion\n  checked_on: '2026-09-05'\n",
            pointer(None, 'a').replace("kind: pleading", "kind: ''")
        );
        assert!(DocumentPointer::from_yaml(&authority).is_ok());
        let raw = "raw/blobs/File-Ready/opinion.yaml";
        get(
            raw,
            "new",
            ResponseTemplate::new(200).set_body_string(authority),
        )
        .await;
        get(
            raw,
            "bad",
            ResponseTemplate::new(200).set_body_string("kind: ["),
        )
        .await;
        let ready = ready_pointers(&forge, "project", Some("old"), "new").await;
        assert_eq!(ready.unwrap().len(), 0);
        let refused = ready_pointers(&forge, "project", Some("old"), "bad").await;
        assert_eq!(refused.unwrap_err(), "A changed Project pointer is invalid");
    }
}
