//! File-Ready notices for revisions that land on a Project's main branch.

use std::collections::BTreeMap;
use std::path::PathBuf;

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
        let ready = ready_pointers(&forge, code, before, after).await?;
        if ready.is_empty() {
            return self.skip_file_ready(receipt).await;
        }
        let token = self.credentials.slack_bot_token(project.id).await?;
        let slack = match self.slack_api_base.as_deref() {
            Some(base) => cloud::SlackClient::with_base_url(token, base),
            None => cloud::SlackClient::new(token),
        };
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
}
