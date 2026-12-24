//! `navigator project docket renumber` — the manifest of every existing
//! `di-<n>[-<att>]-<slug>.pdf` filing beside the `DKT NNNN - <title>` name its
//! Docket Entry gives it.
//!
//! The verb previews names; `--apply` reconciles linked documents. A filing is matched to its entry
//! through the pointer's asset id (the entry's `document_asset_id`), so the
//! new name always comes from the entry's own number and title. A filing no
//! entry links, and two filings that would take one name, are listed as
//! unresolved for a lawyer to settle.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result};
use model::document_pointers::{DocumentPointer, MatterFolder};
use serde_json::Value;

use super::{case_timeline, entries, ingest};

/// One existing `di-` filing and the name it would take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub old_slug: String,
    pub new_name: Option<String>,
    /// Why there is no `new_name`.
    pub reason: Option<String>,
    /// LAW-310: an agency filing in a matter with no court docket can
    /// never be named by a Docket Entry and keeps its dated C004 name.
    pub exempt: bool,
}

/// A committed `di-` filing: its slug and its pointer's asset id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Filing {
    pub slug: String,
    pub asset_id: String,
    /// LAW-310: a `kind: filing` document in a matter that declares no
    /// `dockets:` in navigator.yaml keeps its dated C004 filename.
    pub docket_exempt: bool,
}

/// A `kind: filing` document is exempt from Docket Entry naming exactly
/// when the matter declares no court docket: no entry can ever name it.
/// Pleadings and orders stay strict whatever the manifest says.
fn is_docket_exempt(kind: &str, dockets: &[String]) -> bool {
    kind == "filing" && dockets.is_empty()
}

fn extension(slug: &str) -> &str {
    Path::new(slug)
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or("pdf")
}

fn filing_slug(
    slug: &str,
    number: &str,
    title: &str,
) -> Result<String, model::cases::FilingNameError> {
    let name = case_timeline::filing_name(number, title, extension(slug))?;
    let path = Path::new(slug);
    if path.starts_with(MatterFolder::DocketFilings.as_str()) {
        return Ok(path.with_file_name(name).to_string_lossy().into_owned());
    }
    Ok(name)
}

fn number_pending(entry: &Value) -> bool {
    entry.get("entry_number").is_some_and(Value::is_null)
}

/// The complete listing, in slug order, one row per filing.
#[must_use]
pub fn manifest(filings: &[Filing], entries: &[Value]) -> Vec<Row> {
    let by_asset: BTreeMap<String, &Value> = entries
        .iter()
        .filter_map(|entry| {
            let asset = entry.get("document_asset_id")?.as_str()?;
            Some((asset.to_ascii_lowercase(), entry))
        })
        .collect();
    let mut rows: Vec<Row> = filings
        .iter()
        .map(|filing| {
            let linked = by_asset.get(&filing.asset_id.to_ascii_lowercase());
            if linked.is_some_and(|entry| number_pending(entry)) {
                return Row {
                    old_slug: filing.slug.clone(),
                    new_name: None,
                    reason: Some("court entry number pending".into()),
                    exempt: true,
                };
            }
            let named = by_asset
                .get(&filing.asset_id.to_ascii_lowercase())
                .and_then(|entry| {
                    let number = entry.get("entry_number")?.as_str()?;
                    let title = entry.get("title")?.as_str()?;
                    filing_slug(&filing.slug, number, title).ok()
                });
            match named {
                Some(new_name) => Row {
                    old_slug: filing.slug.clone(),
                    new_name: Some(new_name),
                    reason: None,
                    exempt: false,
                },
                None => Row {
                    old_slug: filing.slug.clone(),
                    new_name: None,
                    reason: Some(if filing.docket_exempt {
                        "agency filing; the matter declares no docket".to_string()
                    } else {
                        "no Docket Entry links this document".to_string()
                    }),
                    exempt: filing.docket_exempt,
                },
            }
        })
        .collect();
    let mut taken: BTreeMap<String, usize> = BTreeMap::new();
    for row in &rows {
        if let Some(name) = &row.new_name {
            *taken.entry(name.clone()).or_default() += 1;
        }
    }
    for row in &mut rows {
        if row.new_name.as_ref().is_some_and(|name| taken[name] > 1) {
            row.new_name = None;
            row.reason = Some("another filing would take the same name".to_string());
        }
    }
    rows.sort_by(|a, b| a.old_slug.cmp(&b.old_slug));
    rows
}

/// A live row passes the name check when its one numbered entry supplies the
/// filename, or when no entry links it yet. A disagreement stays a failure.
fn name_check_accepts(row: &Value, slug: &str) -> bool {
    row["slug"].as_str() == Some(slug)
        && (row["docket_name_matches"].as_bool() == Some(true)
            || [
                model::document_pointers::DocketLink::Unresolved.as_str(),
                model::document_pointers::DocketLink::NumberPending.as_str(),
            ]
            .iter()
            .any(|link| row["docket_link"].as_str() == Some(*link)))
}

/// Refuse a filing whose linked court entry does not supply its exact name.
pub fn validate_filing(slug: &str, asset_id: &str, entries: &[Value]) -> Result<()> {
    let matches: Vec<_> = entries
        .iter()
        .filter(|row| {
            row["asset_id"]
                .as_str()
                .is_some_and(|id| id.eq_ignore_ascii_case(asset_id))
        })
        .collect();
    anyhow::ensure!(
        matches.len() == 1,
        "{slug}: expected exactly one live document integrity result"
    );
    let row = matches[0];
    anyhow::ensure!(
        row["matter_folder"].as_str().is_none_or(|folder| folder == MatterFolder::DocketFilings.as_str()),
        "{slug}: the live document is outside Docket Filings; reconcile its Matter Folder with project sync"
    );
    anyhow::ensure!(name_check_accepts(row, slug),
        "{slug}: linked Docket Entry naming is missing or disagrees; run navigator project docket renumber --apply");
    Ok(())
}

/// Every file under the checkout's Docket Filings folder, hidden files aside.
fn docket_files(root: &Path) -> Result<Vec<PathBuf>> {
    crate::document_sync::ensure_documents_tree_is_safe(&root.join("documents"))?;
    let folder = root.join("documents/Docket Filings");
    let mut files = Vec::new();
    if folder.exists() {
        for file in walkdir::WalkDir::new(&folder).follow_links(false) {
            let file = file?;
            if file.file_type().is_file() && !file.file_name().to_string_lossy().starts_with('.') {
                files.push(file.into_path());
            }
        }
    }
    Ok(files)
}

/// Every committed Pointer, with its path under `root`.
fn pointers(root: &Path) -> Result<Vec<(PathBuf, DocumentPointer)>> {
    let mut found = Vec::new();
    for relative in crate::document_read::discover_pointers(root)? {
        let pointer = crate::document_sync::read_pointer(&root.join(&relative))?;
        found.extend(pointer.map(|pointer| (relative, pointer)));
    }
    Ok(found)
}

/// The document slug a Pointer's path under the checkout names.
fn pointer_slug(relative: &Path) -> Result<String> {
    crate::document_sync::slash_path(relative)?
        .strip_prefix("blobs/")
        .and_then(crate::document_sync::strip_pointer_extension)
        .map(str::to_owned)
        .context("invalid Pointer path")
}

/// Whether the checkout has court papers that need live folder and naming verification.
pub fn has_filings(root: &Path) -> Result<bool> {
    if !docket_files(root)?.is_empty() {
        return Ok(true);
    }
    Ok(pointers(root)?.iter().any(|(_, pointer)| {
        pointer.matter_folder() == MatterFolder::DocketFilings
            || MatterFolder::for_kind(&pointer.kind) == MatterFolder::DocketFilings
    }))
}

/// Check Docket Filings names and agreement with the live Matter Folder.
pub fn validate_checkout(root: &Path, entries: &[Value]) -> Result<()> {
    let folder = root.join("documents/Docket Filings");
    for file in docket_files(root)? {
        let relative = file.strip_prefix(root.join("documents"))?;
        // The Pointer pass checks the same path's exact asset and slug.
        if crate::document_sync::committed_slug_of_document_bytes(root, relative)?.is_none() {
            let rooted = crate::document_sync::slash_path(relative)?;
            let legacy = crate::document_sync::slash_path(file.strip_prefix(&folder)?)?;
            let matches = entries
                .iter()
                .filter(|entry| {
                    name_check_accepts(entry, &rooted) || name_check_accepts(entry, &legacy)
                })
                .count();
            anyhow::ensure!(
                matches == 1,
                "{legacy}: filename must match exactly one Docket Entry"
            );
        }
    }
    for (path, pointer) in pointers(root)? {
        let id = pointer.current_version.asset_id.to_string();
        let slug = &pointer_slug(&path)?;
        let local_is_filing = pointer.matter_folder() == MatterFolder::DocketFilings;
        let in_docket_folder =
            crate::document_layout::document_path(root, Path::new(slug), &pointer)
                .starts_with(&folder);
        let live_is_filing = entries.iter().any(|row| {
            row["asset_id"]
                .as_str()
                .is_some_and(|asset| asset.eq_ignore_ascii_case(&id))
                && row["matter_folder"].as_str() == Some(MatterFolder::DocketFilings.as_str())
        });
        if !local_is_filing && !live_is_filing && !in_docket_folder {
            continue;
        }
        anyhow::ensure!(
            local_is_filing,
            "{slug}: the live document is in Docket Filings; reconcile its Matter Folder with project sync"
        );
        validate_filing(slug, &id, entries)?;
    }
    Ok(())
}

/// Whether `root` is a checkout of the Project the write went to.
fn is_checkout_of(root: &Path, project: &str) -> bool {
    crate::projects::manifest::read(root)
        .and_then(|manifest| manifest.project)
        .is_some_and(|named| named == project)
}

/// Record the linked document's live visibility on its Pointer. The site
/// shares a verified court copy as part of the link, so a Pointer written
/// before it can still say `internal`.
pub async fn record_live_visibility(
    c: &entries::Coordinates,
    row: &Value,
    root: &Path,
) -> Result<()> {
    let Some(asset) = row["document_asset_id"].as_str() else {
        return Ok(());
    };
    if !is_checkout_of(root, &c.project_code) {
        return Ok(());
    }
    let linked = pointers(root)?
        .into_iter()
        .find(|(_, pointer)| pointer.current_version.asset_id.to_string() == asset);
    let Some((relative, mut pointer)) = linked else {
        return Ok(());
    };
    let client = crate::remote::DocumentClient::with_credential(
        c.base.clone(),
        c.token.clone(),
        &c.project_code,
    )
    .await?;
    let live = client
        .list_documents()
        .await?
        .into_iter()
        .find(|document| document.id == pointer.current_version.asset_id)
        .context("linked document is absent from Project")?;
    if pointer.visibility == live.visibility {
        return Ok(());
    }
    pointer.visibility = live.visibility;
    crate::document_sync::write_pointer_atomically(&root.join(&relative), &pointer.to_yaml()?)?;
    let meaning = if pointer.visibility == "client" {
        "the document is now visible to the client"
    } else {
        "the document is not visible to the client"
    };
    eprintln!(
        "{}: {meaning}; recorded visibility: {}",
        relative.display(),
        pointer.visibility
    );
    Ok(())
}

/// Say what linking did for the client, then bring this checkout in line with
/// the document a write linked.
pub async fn settle_linked_document(
    c: &entries::Coordinates,
    row: &Value,
    root: &Path,
) -> Result<()> {
    entries::report_withheld(row);
    record_live_visibility(c, row, root).await?;
    name_linked_document(c, row, root).await
}

/// Name a linked document from its court entry using the existing collision-safe reslug operation.
pub async fn name_linked_document(
    c: &entries::Coordinates,
    row: &Value,
    root: &Path,
) -> Result<()> {
    let Some(asset) = row["document_asset_id"].as_str() else {
        return Ok(());
    };
    if number_pending(row) {
        return Ok(());
    }
    let client = crate::remote::DocumentClient::with_credential(
        c.base.clone(),
        c.token.clone(),
        &c.project_code,
    )
    .await?;
    let documents = client.list_documents().await?;
    let document = documents
        .iter()
        .find(|doc| doc.id.to_string() == asset)
        .context("linked document is absent from Project")?;
    if document
        .folder
        .as_deref()
        .is_some_and(|folder| folder != MatterFolder::DocketFilings.as_str())
    {
        return Ok(());
    }
    let slug = document
        .slug
        .as_deref()
        .context("linked document has no Document Identity")?;
    let target = filing_slug(
        slug,
        row["entry_number"]
            .as_str()
            .context("Docket Entry has no number")?,
        row["title"].as_str().context("Docket Entry has no title")?,
    )?;
    let matching_checkout = is_checkout_of(root, &c.project_code);
    if slug != target {
        if matching_checkout {
            crate::remote::reslug_with_local(&client, document.id, &target, root, false).await?;
        } else {
            client.reslug(document.id, &target, false).await?;
        }
    }
    if document.folder.is_none()
        && MatterFolder::for_kind(document.kind.as_deref().unwrap_or_default())
            != MatterFolder::DocketFilings
    {
        client
            .set_folder(document.id, Some(MatterFolder::DocketFilings.as_str()))
            .await?;
    }
    if !matching_checkout {
        return Ok(());
    }
    let path = root.join(format!("blobs/{target}.yaml"));
    if let Some(mut pointer) = crate::document_sync::read_pointer(&path)? {
        let source = crate::document_layout::document_path(root, Path::new(&target), &pointer);
        let destination = if pointer.checkout_path.is_some() {
            source.clone()
        } else {
            root.join("documents")
                .join(crate::document_layout::bytes_relative(
                    Path::new(&target),
                    &MatterFolder::DocketFilings.into(),
                ))
        };
        if source != destination {
            crate::document_sync::ensure_documents_tree_is_safe(&root.join("documents"))?;
            std::fs::create_dir_all(destination.parent().context("filing has no parent")?)?;
            crate::document_sync::ensure_document_path_is_safe(root, &destination, true, true)?;
            anyhow::ensure!(
                !destination.exists(),
                "Docket Filings destination already exists"
            );
            if source.exists() {
                std::fs::rename(&source, &destination)?;
            }
        }
        if !pointer.matter_folder().is(MatterFolder::DocketFilings) || source != destination {
            pointer.folder = crate::document_layout::recorded_folder(
                &pointer.kind,
                MatterFolder::DocketFilings.into(),
            );
            if let Err(error) =
                crate::document_sync::write_pointer_atomically(&path, &pointer.to_yaml()?)
            {
                if source != destination && destination.exists() {
                    std::fs::rename(&destination, &source)
                        .context("restore filing after Pointer write failure")?;
                }
                return Err(error);
            }
        }
    }
    Ok(())
}

/// Every Pointer selecting Docket Filings, including documents awaiting their DKT name.
pub fn filings(root: &Path) -> Result<Vec<Filing>> {
    let manifest = crate::projects::manifest::read(root).ok_or_else(|| {
        anyhow::anyhow!(
            "navigator.yaml is missing or invalid; the agency-filing \
             exemption (LAW-310) cannot be evaluated"
        )
    })?;
    let mut filings = Vec::new();
    for (relative, pointer) in pointers(root)? {
        let slug = pointer_slug(&relative)?;
        let filename = slug.rsplit('/').next().unwrap_or(&slug);
        if pointer.matter_folder() == MatterFolder::DocketFilings
            || (pointer.folder.is_none() && ingest::docket_key(filename).is_some())
        {
            filings.push(Filing {
                asset_id: pointer.current_version.asset_id.to_string(),
                docket_exempt: is_docket_exempt(&pointer.kind, &manifest.dockets),
                slug,
            });
        }
    }
    Ok(filings)
}

/// The printable listing, ending with its totals.
#[must_use]
pub fn render(rows: &[Row]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for row in rows {
        let _ = match (&row.new_name, &row.reason) {
            (Some(new), _) => writeln!(out, "{} -> {new}", row.old_slug),
            (None, reason) if row.exempt => writeln!(
                out,
                "{} -> EXEMPT: {}",
                row.old_slug,
                reason.as_deref().unwrap_or("unknown")
            ),
            (None, reason) => writeln!(
                out,
                "{} -> UNRESOLVED: {}",
                row.old_slug,
                reason.as_deref().unwrap_or("unknown")
            ),
        };
    }
    let unresolved = rows
        .iter()
        .filter(|row| row.new_name.is_none() && !row.exempt)
        .count();
    let _ = writeln!(
        out,
        "{} filing(s), {unresolved} unresolved; nothing was renamed",
        rows.len()
    );
    out
}

async fn apply_names(
    coordinates: &entries::Coordinates,
    root: &Path,
    filings: &[Filing],
    listed: &[Value],
) -> Result<()> {
    let rows = manifest(filings, listed);
    let mut assets = std::collections::BTreeSet::new();
    let mut targets = std::collections::BTreeSet::new();
    for entry in listed {
        let Some(asset) = entry["document_asset_id"].as_str() else {
            continue;
        };
        anyhow::ensure!(
            assets.insert(asset.to_ascii_lowercase()),
            "multiple Docket Entries link one document; no names changed"
        );
        if number_pending(entry) {
            continue;
        }
        let number = entry["entry_number"]
            .as_str()
            .context("Docket Entry has no number")?;
        let title = entry["title"]
            .as_str()
            .context("Docket Entry has no title")?;
        let name = case_timeline::filing_name(number, title, "").map_err(anyhow::Error::msg)?;
        anyhow::ensure!(
            targets.insert(name.to_lowercase()),
            "Docket Entry names collide; no names changed"
        );
    }
    anyhow::ensure!(
        rows.iter()
            .filter(|row| !row.exempt)
            .all(|row| row.new_name.is_some()),
        "unresolved filings; no names changed\n{}",
        render(&rows)
    );
    for entry in listed {
        name_linked_document(coordinates, entry, root).await.context("reconciling docket names stopped; earlier successful names remain; retry after resolving this failure")?;
    }
    Ok(())
}

pub async fn run(host: Option<&str>, project: Option<&str>, apply: bool) -> ExitCode {
    let result: Result<String> = async {
        let filings = filings(Path::new("."))?;
        let coordinates = entries::coordinates(host, project).await?;
        let listed = entries::list_rows(&coordinates)
            .await
            .context("read docket entries")?;
        let rows = manifest(&filings, &listed);
        if !apply {
            return Ok(render(&rows));
        }
        apply_names(&coordinates, Path::new("."), &filings, &listed).await?;
        Ok("Docket Filings names reconciled\n".to_string())
    }
    .await;
    match result {
        Ok(listing) => {
            print!("{listing}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project docket renumber: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_linked_filing_with_a_pending_number_does_not_block_other_renames() {
        let filings = [
            Filing {
                slug: "2026.12.04_notice-of-hearing.pdf".into(),
                asset_id: "pending".into(),
                docket_exempt: false,
            },
            Filing {
                slug: "2026.12.04_order.pdf".into(),
                asset_id: "numbered".into(),
                docket_exempt: false,
            },
        ];
        let rows = manifest(
            &filings,
            &[
                json!({"entry_number": null, "title": "Notice of Hearing", "document_asset_id": "pending"}),
                json!({"entry_number": "4", "title": "Order", "document_asset_id": "numbered"}),
            ],
        );
        assert_eq!(
            rows[0].reason.as_deref(),
            Some("court entry number pending")
        );
        assert!(rows[0].exempt);
        assert_eq!(rows[1].new_name.as_deref(), Some("DKT 0004 - Order.pdf"));
    }
    use super::*;
    use serde_json::json;

    fn filing(slug: &str, asset: &str) -> Filing {
        Filing {
            slug: slug.into(),
            asset_id: asset.into(),
            docket_exempt: false,
        }
    }

    #[tokio::test]
    async fn renumber_refuses_unresolved_or_colliding_names_before_any_remote_write() {
        let server = wiremock::MockServer::start().await;
        let c = entries::Coordinates {
            base: server.uri(),
            token: "fixture".into(),
            project_id: uuid::Uuid::now_v7(),
            project_code: "sample".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        let listed = [
            json!({"entry_number":"4", "title":"Order", "document_asset_id":"a"}),
            json!({"entry_number":"4", "title":"Order", "document_asset_id":"b"}),
        ];
        let files = [filing("di-4-order.pdf", "a"), filing("di-5-order.pdf", "b")];
        let error = apply_names(&c, dir.path(), &files, &listed)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("no names changed"), "{error:#}");
        let error = apply_names(
            &c,
            dir.path(),
            &[filing("di-9-order.pdf", "missing")],
            &listed[..1],
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("UNRESOLVED"), "{error:#}");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn linking_a_document_uses_the_entries_number_and_title_at_the_remote_door() {
        use wiremock::{
            matchers::{body_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let project = uuid::Uuid::now_v7();
        let asset = uuid::Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!([{"id": project, "code":"sample"}])),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([{
                "id":asset, "byte_size":4, "sha256_hex":"a".repeat(64), "filename":"motion.pdf",
                "kind":"pleading", "visibility":"internal", "slug":"Docket Filings/motion.pdf",
                "inserted_at":"2026-01-01T00:00:00Z"
            }])))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project}/documents/{asset}"
            )))
            .and(body_json(
                json!({"slug":"Docket Filings/DKT 0029-1 - Motion re- Stay.pdf", "reslug":true, "dry_run":false}),
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(json!({"slug":"Docket Filings/DKT 0029-1 - Motion re- Stay.pdf"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        let c = entries::Coordinates {
            base: server.uri(),
            token: "fixture".into(),
            project_id: project,
            project_code: "sample".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        name_linked_document(
            &c,
            &json!({"entry_number":"29-1", "title":"Motion re: Stay", "document_asset_id":asset}),
            dir.path(),
        )
        .await
        .unwrap();
        assert!(
            !dir.path().join("blobs").exists(),
            "an unrelated checkout must stay untouched"
        );
    }

    #[tokio::test]
    async fn a_later_remote_refusal_preserves_successful_names_and_reports_partial_progress() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };
        let server = MockServer::start().await;
        let project = uuid::Uuid::now_v7();
        let first = uuid::Uuid::now_v7();
        let second = uuid::Uuid::now_v7();
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!([{"id":project,"code":"sample"}])),
            )
            .expect(2)
            .mount(&server)
            .await;
        let documents: Vec<_> = [first, second]
            .into_iter()
            .map(|id| {
                json!({
                    "id":id, "byte_size":4, "sha256_hex":"a".repeat(64), "filename":"motion.pdf",
                    "kind":"pleading", "visibility":"internal", "slug":format!("{id}.pdf"),
                    "inserted_at":"2026-01-01T00:00:00Z"
                })
            })
            .collect();
        Mock::given(method("GET"))
            .and(path(format!("/app/api/projects/{project}/documents")))
            .respond_with(ResponseTemplate::new(200).set_body_json(documents))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project}/documents/{first}"
            )))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"slug":"DKT 0001 - Order.pdf"})),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!(
                "/app/api/projects/{project}/documents/{second}"
            )))
            .respond_with(ResponseTemplate::new(409).set_body_string("target occupied"))
            .expect(1)
            .mount(&server)
            .await;
        let rows = [
            json!({"entry_number":"1","title":"Order","document_asset_id":first}),
            json!({"entry_number":"2","title":"Order","document_asset_id":second}),
        ];
        let c = entries::Coordinates {
            base: server.uri(),
            token: "fixture".into(),
            project_id: project,
            project_code: "sample".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        let error = apply_names(&c, dir.path(), &[], &rows).await.unwrap_err();
        let message = format!("{error:#}");
        assert!(
            message.contains("earlier successful names remain"),
            "{message}"
        );
        assert!(message.contains("409"), "{message}");
        assert_eq!(
            server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .filter(|request| request.method.as_str() == "PATCH")
                .count(),
            2
        );
    }

    #[test]
    fn an_orphan_or_nonconforming_file_is_refused_without_reading_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("documents/Docket Filings");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("DKT 0004 - Order.pdf"), b"synthetic").unwrap();
        let rows =
            [json!({"asset_id":"a", "slug":"DKT 0004 - Order.pdf", "docket_name_matches":true})];
        assert!(validate_checkout(dir.path(), &rows).is_ok());
        assert!(validate_checkout(dir.path(), &[]).is_err());
        std::fs::rename(
            folder.join("DKT 0004 - Order.pdf"),
            folder.join("order.pdf"),
        )
        .unwrap();
        assert!(validate_checkout(dir.path(), &rows).is_err());
    }

    #[test]
    fn an_unresolved_docket_link_keeps_the_filed_name_and_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("documents/Docket Filings");
        std::fs::create_dir_all(&folder).unwrap();
        let bytes = b"original bytes";
        std::fs::write(folder.join("receipt.pdf"), bytes).unwrap();
        let unresolved = json!({
            "asset_id": "a",
            "slug": "receipt.pdf",
            "docket_name_matches": false,
            "docket_link": "unresolved"
        });
        assert!(validate_checkout(dir.path(), std::slice::from_ref(&unresolved)).is_ok());
        assert!(validate_filing("receipt.pdf", "a", std::slice::from_ref(&unresolved)).is_ok());
        assert_eq!(std::fs::read(folder.join("receipt.pdf")).unwrap(), bytes);
        let disagrees = json!({
            "asset_id": "a",
            "slug": "receipt.pdf",
            "docket_name_matches": false,
            "docket_link": "disagrees"
        });
        assert!(validate_checkout(dir.path(), std::slice::from_ref(&disagrees)).is_err());
        assert!(validate_filing("receipt.pdf", "a", std::slice::from_ref(&disagrees)).is_err());
        assert_eq!(std::fs::read(folder.join("receipt.pdf")).unwrap(), bytes);
    }

    #[test]
    fn an_empty_sync_created_filing_folder_needs_no_live_docket_read() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("documents/Docket Filings")).unwrap();
        assert!(!has_filings(dir.path()).unwrap());
    }

    #[test]
    fn a_refiled_pleading_needs_folder_agreement_but_no_docket_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            "project: sample\ndockets: []\n",
        )
        .unwrap();
        let docs = dir.path().join("blobs");
        std::fs::create_dir_all(&docs).unwrap();
        let asset_id = uuid::Uuid::now_v7();
        let slug = "di-4-lodged-order.pdf";
        std::fs::write(docs.join(format!("{slug}.yaml")), format!(
            "kind: pleading\nvisibility: internal\nfolder: Work Product\ncurrent_version:\n  version: 1\n  asset_id: {asset_id}\n  created_at: 2026-11-13T00:00:00Z\n  sha256: {}\n  size_bytes: 9\n",
            "a".repeat(64)
        )).unwrap();
        let mut rows =
            [json!({"asset_id": asset_id, "slug": slug, "matter_folder": "Work Product"})];
        assert!(has_filings(dir.path()).unwrap(), "check live placement");
        assert!(validate_checkout(dir.path(), &rows).is_ok());
        assert!(
            filings(dir.path()).unwrap().is_empty(),
            "respect explicit refile"
        );
        rows[0]["matter_folder"] = json!("Docket Filings");
        let error = validate_checkout(dir.path(), &rows).unwrap_err();
        assert!(error.to_string().contains("reconcile its Matter Folder"));
    }

    #[test]
    fn a_rooted_filing_requires_the_integrity_row_for_its_linked_asset() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let id = uuid::Uuid::now_v7();
        let slug = "Docket Filings/DKT 0004 - Notice.pdf";
        let blob = root.join(format!("blobs/{slug}.yaml"));
        let bytes = root.join("documents").join(slug);
        for path in [&blob, &bytes] {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        }
        std::fs::write(&bytes, "synthetic").unwrap();
        let pointer = json!({
            "kind": "pleading",
            "visibility": "internal",
            "current_version": {
                "version": 1, "asset_id": id, "created_at": "2026-01-01T00:00:00Z",
                "sha256": "a".repeat(64), "size_bytes": 9
            }
        });
        std::fs::write(&blob, serde_yaml::to_string(&pointer).unwrap()).unwrap();
        let live = json!({
            "asset_id": id, "slug": slug, "matter_folder": "Docket Filings",
            "docket_name_matches": true, "docket_link": "verified"
        });
        assert!(validate_checkout(root, std::slice::from_ref(&live)).is_ok());

        let mut wrong = live.clone();
        wrong["asset_id"] = json!(uuid::Uuid::now_v7());
        assert!(validate_checkout(root, &[wrong]).is_err());
        assert!(validate_checkout(root, &[live.clone(), live]).is_err());
        assert_eq!(
            super::filing_slug("Docket Filings/old.pdf", "4", "Notice").unwrap(),
            slug
        );
    }

    #[test]
    fn every_filing_in_the_matter_folder_needs_its_linked_entry_name() {
        let entry = serde_json::json!({"asset_id":"a", "slug":"DKT 0004 - Order.pdf", "docket_name_matches":true});
        assert!(validate_filing("DKT 0004 - Order.pdf", "a", std::slice::from_ref(&entry)).is_ok());
        assert!(
            validate_filing("DKT 0004 - Wrong.pdf", "a", std::slice::from_ref(&entry)).is_err()
        );
        assert!(validate_filing("DKT 4 - Order.pdf", "a", std::slice::from_ref(&entry)).is_err());
        assert!(
            validate_filing("DKT 0004 - Order.pdf", "b", std::slice::from_ref(&entry)).is_err()
        );
        let mut invalid = entry.clone();
        invalid["docket_name_matches"] = json!(false);
        assert!(validate_filing("DKT 0004 - Order.pdf", "a", &[invalid]).is_err());
        let missing = json!({"asset_id":"a", "slug":"DKT 0004 - Order.pdf"});
        assert!(validate_filing("DKT 0004 - Order.pdf", "a", &[missing]).is_err());
        assert!(validate_filing("DKT 0004 - Order.pdf", "a", &[entry.clone(), entry]).is_err());
    }

    #[test]
    fn every_older_filing_is_listed_with_the_name_its_entry_gives_it() {
        let entries = vec![
            json!({"entry_number": "29", "title": "Motion re: Stay", "document_asset_id": "AAA"}),
            json!({"entry_number": "29-1", "title": "Exhibit A", "document_asset_id": "bbb"}),
        ];
        let rows = manifest(
            &[
                filing("docket/c/di-29-1-exhibit-a.pdf", "BBB"),
                filing("docket/c/di-29-motion.pdf", "aaa"),
            ],
            &entries,
        );
        assert_eq!(
            rows,
            vec![
                Row {
                    old_slug: "docket/c/di-29-1-exhibit-a.pdf".into(),
                    new_name: Some("DKT 0029-1 - Exhibit A.pdf".into()),
                    reason: None,
                    exempt: false
                },
                Row {
                    old_slug: "docket/c/di-29-motion.pdf".into(),
                    new_name: Some("DKT 0029 - Motion re- Stay.pdf".into()),
                    reason: None,
                    exempt: false
                },
            ]
        );
    }

    #[test]
    fn a_filing_no_entry_links_is_unresolved_not_dropped() {
        let rows = manifest(&[filing("docket/c/di-3-order.pdf", "zzz")], &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].new_name, None);
        assert!(rows[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("no Docket Entry"));
    }

    #[test]
    fn two_filings_that_would_share_a_name_are_both_unresolved() {
        let entries = vec![
            json!({"entry_number": "4", "title": "Order", "document_asset_id": "a"}),
            json!({"entry_number": "4", "title": "Order", "document_asset_id": "b"}),
        ];
        let rows = manifest(
            &[
                filing("docket/c/di-4-order.pdf", "a"),
                filing("docket/d/di-4-order.pdf", "b"),
            ],
            &entries,
        );
        assert!(rows.iter().all(|row| row.new_name.is_none()), "{rows:?}");
        assert!(rows[0].reason.as_deref().unwrap().contains("same name"));
    }

    #[test]
    fn the_listing_ends_with_totals_and_says_nothing_was_renamed() {
        let rows = manifest(&[filing("docket/c/di-3-order.pdf", "zzz")], &[]);
        let text = render(&rows);
        assert!(
            text.contains("docket/c/di-3-order.pdf -> UNRESOLVED:"),
            "{text}"
        );
        assert!(
            text.ends_with("1 filing(s), 1 unresolved; nothing was renamed\n"),
            "{text}"
        );
    }

    #[test]
    fn an_agency_filing_in_a_docketless_matter_is_exempt_not_unresolved() {
        let rows = manifest(
            &[Filing {
                slug: "2026.11.19_irs-receipt.pdf".into(),
                asset_id: "a".into(),
                docket_exempt: true,
            }],
            &[],
        );
        assert_eq!(rows.len(), 1);
        assert!(
            rows[0].reason.as_deref().unwrap().contains("agency filing"),
            "{rows:?}"
        );
        assert!(
            rows[0].reason.as_deref().unwrap().contains("no docket"),
            "{rows:?}"
        );
        let text = render(&rows);
        assert!(text.contains("EXEMPT"), "{text}");
        assert!(!text.contains("UNRESOLVED"), "{text}");
        assert!(
            text.ends_with("1 filing(s), 0 unresolved; nothing was renamed\n"),
            "{text}"
        );
    }

    #[tokio::test]
    async fn apply_does_not_refuse_a_docketless_matter_whose_only_filing_is_exempt() {
        let server = wiremock::MockServer::start().await;
        let c = entries::Coordinates {
            base: server.uri(),
            token: "fixture".into(),
            project_id: uuid::Uuid::now_v7(),
            project_code: "sample".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        let result = apply_names(
            &c,
            dir.path(),
            &[Filing {
                slug: "2026.11.19_irs-receipt.pdf".into(),
                asset_id: "a".into(),
                docket_exempt: true,
            }],
            &[],
        )
        .await;
        assert!(result.is_ok(), "an exempt agency filing blocks no rename");
        assert!(server.received_requests().await.unwrap().is_empty());
    }

    #[test]
    fn only_filing_documents_in_docketless_matters_are_exempt() {
        assert!(is_docket_exempt("filing", &[]));
        assert!(!is_docket_exempt("filing", &["9:26-cv-00042".to_string()]));
        assert!(!is_docket_exempt("pleading", &[]));
        assert!(!is_docket_exempt("order", &[]));
    }

    async fn docket_site(
        documents: Value,
        entries: Value,
    ) -> (
        wiremock::MockServer,
        crate::projects::test_login::Login,
        entries::Coordinates,
    ) {
        use crate::projects::test_login::{answer, site};
        let project = uuid::Uuid::now_v7();
        let (server, login) = site(json!([{"id": project, "code": "sample"}])).await;
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{project}/documents"),
            200,
            documents,
        )
        .await;
        answer(
            &server,
            "GET",
            &format!("/app/api/projects/{project}/docket"),
            200,
            json!({"entries": entries}),
        )
        .await;
        let c = entries::Coordinates {
            base: server.uri(),
            token: "test-token".into(),
            project_id: project,
            project_code: "sample".into(),
        };
        (server, login, c)
    }

    #[tokio::test]
    async fn a_named_filing_in_this_checkout_moves_into_docket_filings_with_its_pointer() {
        let asset = uuid::Uuid::now_v7();
        let target = "DKT 0001 - Order.pdf";
        let (server, _login, c) = docket_site(
            json!([{
                "id": asset, "byte_size": 4, "sha256_hex": "a".repeat(64), "filename": target,
                "kind": "letter", "visibility": "internal", "slug": target, "folder": "Docket Filings",
                "inserted_at": "2026-01-01T00:00:00Z"
            }]),
            json!([]),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("navigator.yaml"),
            format!("project:\n  host: {}\n  name: sample\n", server.uri()),
        )
        .unwrap();
        let source = root.join("documents/Correspondence (Served)").join(target);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"%PDF").unwrap();
        let pointer = root.join(format!("blobs/{target}.yaml"));
        std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        std::fs::write(
            &pointer,
            format!("kind: letter\nvisibility: internal\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 4\n  asset_id: {asset}\n", "a".repeat(64)),
        )
        .unwrap();
        name_linked_document(
            &c,
            &json!({"entry_number": "1", "title": "Order", "document_asset_id": asset}),
            root,
        )
        .await
        .unwrap();
        assert!(!source.exists());
        assert_eq!(
            std::fs::read(root.join("documents/Docket Filings").join(target)).unwrap(),
            b"%PDF"
        );
        let moved = crate::document_sync::read_pointer(&pointer)
            .unwrap()
            .unwrap();
        assert!(moved.matter_folder().is(MatterFolder::DocketFilings));
        assert!(
            server
                .received_requests()
                .await
                .unwrap()
                .iter()
                .all(|request| request.method.as_str() == "GET"),
            "a name the site already records needs no remote write"
        );
    }

    /// Linking can share the document on the server. The pointer in this
    /// checkout follows, so the gate has nothing left to rewrite.
    #[tokio::test]
    async fn linking_a_shared_document_leaves_a_pointer_the_gate_does_not_rewrite() {
        let asset = uuid::Uuid::now_v7();
        let target = "DKT 0001 - Order.pdf";
        let (server, _login, c) = docket_site(
            json!([{
                "id": asset, "byte_size": 4, "sha256_hex": "a".repeat(64), "filename": target,
                "kind": "order", "visibility": "client", "slug": target,
                "folder": "Docket Filings", "inserted_at": "2026-01-01T00:00:00Z"
            }]),
            json!([]),
        )
        .await;
        crate::projects::test_login::answer(
            &server,
            "GET",
            &format!("/app/api/projects/{}/documents/integrity", c.project_id),
            200,
            json!({"total": 1, "assets": [{
                "asset_id": asset, "slug": target, "filename": target, "kind": "order",
                "sha256": "a".repeat(64),
                "exists": true, "size_bytes": 4, "recorded_size": 4, "operative": true, "version": 1,
                "matter_folder": "Docket Filings",
                "revision": {
                    "version": 1, "asset_id": asset, "created_at": "2026-01-01T00:00:00Z",
                    "sha256": "a".repeat(64), "size_bytes": 4, "filename": target,
                    "visibility": "client", "operative": true
                }
            }]}),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(
            root.join("navigator.yaml"),
            format!("project:\n  host: {}\n  name: sample\n", server.uri()),
        )
        .unwrap();
        std::fs::write(root.join(".gitignore"), "documents/\nmail/\n").unwrap();
        let pointer = root.join(format!("blobs/{target}.yaml"));
        std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        std::fs::write(&pointer, pointer_yaml(asset).replace("letter", "order")).unwrap();
        let row = json!({"entry_number": "1", "title": "Order", "document_asset_id": asset});

        settle_linked_document(&c, &row, root).await.unwrap();

        let saved = crate::document_sync::read_pointer(&pointer)
            .unwrap()
            .unwrap();
        assert_eq!(saved.visibility, "client");
        let client = crate::remote::DocumentClient::with_credential(
            c.base.clone(),
            c.token.clone(),
            "sample",
        )
        .await
        .unwrap();
        let before = std::fs::read(&pointer).unwrap();
        let outcome = crate::projects::document_check::check_with(root, &client, None, true, false)
            .await
            .unwrap();
        assert!(outcome.fixes.is_empty(), "{outcome:?}");
        assert!(outcome.errors.is_empty(), "{outcome:?}");
        assert_eq!(std::fs::read(&pointer).unwrap(), before);
    }

    /// A numberless entry keeps its filename and still takes the visibility;
    /// another Project's checkout is never written.
    #[tokio::test]
    async fn the_recorded_visibility_needs_no_number_and_stays_in_its_own_checkout() {
        let asset = uuid::Uuid::now_v7();
        let (server, _login, c) = docket_site(
            json!([{
                "id": asset, "byte_size": 4, "sha256_hex": "a".repeat(64), "filename": "notice.pdf",
                "kind": "letter", "visibility": "client", "slug": "notice.pdf",
                "inserted_at": "2026-01-01T00:00:00Z"
            }]),
            json!([]),
        )
        .await;
        let row = json!({"entry_number": null, "number_pending": true, "title": "Notice", "document_asset_id": asset});
        for (project, expected) in [("another", "internal"), ("sample", "client")] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::write(
                root.join("navigator.yaml"),
                format!("project:\n  host: {}\n  name: {project}\n", server.uri()),
            )
            .unwrap();
            let pointer = root.join("blobs/notice.pdf.yaml");
            std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
            std::fs::write(&pointer, pointer_yaml(asset)).unwrap();
            settle_linked_document(&c, &row, root).await.unwrap();
            let saved = crate::document_sync::read_pointer(&pointer)
                .unwrap()
                .unwrap();
            assert_eq!(saved.visibility, expected, "{project}");
        }
    }

    fn pointer_yaml(asset: uuid::Uuid) -> String {
        format!("kind: letter\nvisibility: internal\ncurrent_version:\n  version: 1\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 4\n  asset_id: {asset}\n", "a".repeat(64))
    }

    #[test]
    fn a_pointer_with_an_older_docket_name_is_listed_before_it_records_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(super::filings(root).is_err());
        std::fs::write(
            root.join("navigator.yaml"),
            "project:\n  host: site.example.test\n  name: sample\n",
        )
        .unwrap();
        std::fs::create_dir(root.join("blobs")).unwrap();
        let asset = uuid::Uuid::now_v7();
        std::fs::write(root.join("blobs/di-1-order.pdf.yaml"), pointer_yaml(asset)).unwrap();
        std::fs::write(
            root.join("blobs/letter.pdf.yaml"),
            pointer_yaml(uuid::Uuid::now_v7()),
        )
        .unwrap();
        let found = super::filings(root).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].slug, "di-1-order.pdf");
        assert_eq!(found[0].asset_id, asset.to_string());
        assert!(!found[0].docket_exempt);
    }

    #[tokio::test]
    async fn an_unlinked_unnumbered_or_otherwise_foldered_entry_changes_no_name() {
        let asset = uuid::Uuid::now_v7();
        let slug = "Correspondence (Served)/letter.pdf";
        let (server, _login, c) = docket_site(
            json!([{
                "id": asset, "byte_size": 4, "sha256_hex": "a".repeat(64), "filename": "letter.pdf",
                "kind": "letter", "visibility": "internal", "slug": slug,
                "folder": "Correspondence (Served)", "inserted_at": "2026-01-01T00:00:00Z"
            }]),
            json!([]),
        )
        .await;
        let dir = tempfile::tempdir().unwrap();
        let before = server.received_requests().await.unwrap().len();
        for row in [
            json!({"entry_number": "1", "title": "Order"}),
            json!({"entry_number": null, "title": "Order", "document_asset_id": asset}),
        ] {
            name_linked_document(&c, &row, dir.path()).await.unwrap();
        }
        assert_eq!(server.received_requests().await.unwrap().len(), before);
        let row = json!({"entry_number": "1", "title": "Order", "document_asset_id": asset});
        name_linked_document(&c, &row, dir.path()).await.unwrap();
        let requests = server.received_requests().await.unwrap();
        assert!(requests.len() > before);
        assert!(requests
            .iter()
            .all(|request| request.method.as_str() == "GET"));
    }

    #[tokio::test]
    async fn the_renumber_command_lists_then_reconciles_from_the_checkout() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::the_renumber_command_lists_then_reconciles_from_the_checkout"
        )) {
            return;
        }
        let (server, _login, _c) = docket_site(json!([]), json!([])).await;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("navigator.yaml"),
            format!("project:\n  host: {}\n  name: sample\n", server.uri()),
        )
        .unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        assert_eq!(run(None, None, false).await, ExitCode::SUCCESS);
        assert_eq!(run(None, Some("sample"), true).await, ExitCode::SUCCESS);
        assert_eq!(run(None, Some("absent"), false).await, ExitCode::FAILURE);
    }

    #[test]
    fn a_checkout_with_an_unreadable_filing_folder_is_not_read_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert!(!has_filings(root).unwrap());
        std::fs::create_dir(root.join("documents")).unwrap();
        let folder = root.join("documents/Docket Filings");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join(".DS_Store"), b"x").unwrap();
        assert!(!has_filings(root).unwrap());
        std::fs::create_dir(root.join("blobs")).unwrap();
        let asset = uuid::Uuid::now_v7();
        std::fs::write(root.join("blobs/letter.pdf.yaml"), pointer_yaml(asset)).unwrap();
        assert!(!has_filings(root).unwrap());
        let filed = pointer_yaml(asset).replace("kind: letter", "kind: pleading");
        std::fs::write(root.join("blobs/letter.pdf.yaml"), filed).unwrap();
        assert!(has_filings(root).unwrap());
        std::fs::write(folder.join("order.pdf"), b"%PDF").unwrap();
        assert!(has_filings(root).unwrap());
    }

    #[test]
    fn a_resolved_filing_prints_its_new_name() {
        let row = |new_name: Option<&str>, exempt| Row {
            old_slug: "di-1-order.pdf".into(),
            new_name: new_name.map(str::to_owned),
            reason: None,
            exempt,
        };
        let text = render(&[
            row(Some("DKT 0001 - Order.pdf"), false),
            row(None, true),
            row(None, false),
        ]);
        assert_eq!(
            text.lines().collect::<Vec<_>>(),
            [
                "di-1-order.pdf -> DKT 0001 - Order.pdf",
                "di-1-order.pdf -> EXEMPT: unknown",
                "di-1-order.pdf -> UNRESOLVED: unknown",
                "3 filing(s), 1 unresolved; nothing was renamed",
            ]
        );
    }

    #[tokio::test]
    async fn linking_a_document_in_its_checkout_renames_refiles_and_refuses_an_occupied_name() {
        use crate::projects::test_login::answer;
        let asset = uuid::Uuid::now_v7();
        let target = "DKT 0001 - Order.pdf";
        let document = |slug: Value, folder: Value| {
            json!([{
                "id": asset, "byte_size": 4, "sha256_hex": "a".repeat(64), "filename": "order.pdf",
                "kind": "letter", "visibility": "internal", "slug": slug, "folder": folder,
                "inserted_at": "2026-01-01T00:00:00Z"
            }])
        };
        let row = json!({"entry_number": "1", "title": "Order", "document_asset_id": asset});
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let (_server, login, c) = docket_site(document(json!(null), json!(null)), json!([])).await;
        let error = name_linked_document(&c, &row, root).await.unwrap_err();
        assert!(
            error.to_string().contains("no Document Identity"),
            "{error:#}"
        );
        let other = json!({"entry_number": "1", "title": "Order", "document_asset_id": "absent"});
        let error = name_linked_document(&c, &other, root).await.unwrap_err();
        assert!(
            error.to_string().contains("absent from Project"),
            "{error:#}"
        );
        drop(login);

        // Outside its checkout the document is renamed and refiled on the site alone.
        let (server, login, c) =
            docket_site(document(json!("order.pdf"), json!(null)), json!([])).await;
        let unnumbered =
            json!({"entry_number": "II", "title": "Order", "document_asset_id": asset});
        assert!(name_linked_document(&c, &unnumbered, root).await.is_err());
        let route = format!("/app/api/projects/{}/documents/{asset}", c.project_id);
        answer(&server, "PATCH", &route, 200, json!({"slug": target})).await;
        name_linked_document(&c, &row, root).await.unwrap();
        let sent = server.received_requests().await.unwrap();
        let patched = sent
            .iter()
            .filter(|request| request.method.as_str() == "PATCH")
            .count();
        assert_eq!(patched, 2, "one rename and one folder change");
        drop(login);

        // In its checkout an occupied destination stops the move.
        let (server, login, c) =
            docket_site(document(json!(target), json!("Docket Filings")), json!([])).await;
        let manifest = format!("project:\n  host: {}\n  name: sample\n", server.uri());
        std::fs::write(root.join("navigator.yaml"), manifest).unwrap();
        name_linked_document(&c, &row, root).await.unwrap();
        std::fs::create_dir(root.join("blobs")).unwrap();
        let pointer = root.join(format!("blobs/{target}.yaml"));
        std::fs::write(&pointer, pointer_yaml(asset)).unwrap();
        let filed = root.join("documents/Docket Filings").join(target);
        std::fs::create_dir_all(filed.parent().unwrap()).unwrap();
        std::fs::write(&filed, b"older").unwrap();
        let error = name_linked_document(&c, &row, root).await.unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error:#}");
        assert_eq!(std::fs::read(&filed).unwrap(), b"older");
        std::fs::remove_file(&filed).unwrap();
        name_linked_document(&c, &row, root).await.unwrap();
        let moved = crate::document_sync::read_pointer(&pointer)
            .unwrap()
            .unwrap();
        assert!(moved.matter_folder().is(MatterFolder::DocketFilings));
        name_linked_document(&c, &row, root).await.unwrap();

        // A linked document under its first name is renamed with its Pointer.
        drop((server, login));
        let live = document(json!("order.pdf"), json!("Docket Filings"));
        let (server, _login, c) = docket_site(live, json!([])).await;
        let manifest = format!("project:\n  host: {}\n  name: sample\n", server.uri());
        std::fs::write(root.join("navigator.yaml"), manifest).unwrap();
        std::fs::rename(&pointer, root.join("blobs/order.pdf.yaml")).unwrap();
        let route = format!("/app/api/projects/{}/documents/{asset}", c.project_id);
        let renamed = json!({"slug": target, "previous_slug": "order.pdf"});
        answer(&server, "PATCH", &route, 200, renamed).await;
        name_linked_document(&c, &row, root).await.unwrap();
        assert!(pointer.is_file());
        assert!(!root.join("blobs/order.pdf.yaml").exists());
    }

    /// A filing whose Pointer cannot record its new folder goes back to where
    /// it was, so the checkout never disagrees with its own Pointer.
    #[tokio::test]
    async fn a_filing_returns_when_its_pointer_cannot_be_rewritten() {
        use std::os::unix::fs::PermissionsExt as _;
        let asset = uuid::Uuid::from_u128(1);
        let target = "DKT 0001 - Order.pdf";
        let documents = json!([{
            "id": asset, "byte_size": 4, "sha256_hex": "a".repeat(64), "filename": "order.pdf",
            "kind": "letter", "visibility": "internal", "slug": target,
            "folder": "Docket Filings", "inserted_at": "2026-01-01T00:00:00Z"
        }]);
        let row = json!({"entry_number": "1", "title": "Order", "document_asset_id": asset});
        let (server, _login, c) = docket_site(documents, json!([])).await;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let manifest = format!("project:\n  host: {}\n  name: sample\n", server.uri());
        std::fs::write(root.join("navigator.yaml"), manifest).unwrap();
        let blobs = root.join("blobs");
        std::fs::create_dir(&blobs).unwrap();
        let path = blobs.join(format!("{target}.yaml"));
        std::fs::write(&path, pointer_yaml(asset)).unwrap();
        let pointer = crate::document_sync::read_pointer(&path).unwrap().unwrap();
        let source =
            crate::document_layout::document_path(root, std::path::Path::new(target), &pointer);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, b"filed").unwrap();
        std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = name_linked_document(&c, &row, root).await;
        std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert_eq!(std::fs::read(&source).unwrap(), b"filed");
        let filed = root.join("documents/Docket Filings").join(target);
        assert!(!filed.exists());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), pointer_yaml(asset));

        // Without local bytes there is nothing to move back.
        std::fs::remove_file(&source).unwrap();
        std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = name_linked_document(&c, &row, root).await;
        std::fs::set_permissions(&blobs, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(result.is_err());
        assert!(!filed.exists() && !source.exists());

        // A Pointer that records its own checkout path keeps its bytes there.
        let placed = format!("{}checkout_path: Letters/order.pdf\n", pointer_yaml(asset));
        std::fs::write(&path, placed).unwrap();
        name_linked_document(&c, &row, root).await.unwrap();
        let kept = crate::document_sync::read_pointer(&path).unwrap().unwrap();
        assert!(kept.checkout_path.is_some());
        assert!(kept.matter_folder().is(MatterFolder::DocketFilings));
    }

    #[tokio::test]
    async fn entries_without_a_document_or_a_number_leave_a_reconcile_clean() {
        let (_server, _login, c) = docket_site(json!([]), json!([])).await;
        let dir = tempfile::tempdir().unwrap();
        let asset = uuid::Uuid::now_v7();
        let rows = [
            json!({"entry_number": "1", "title": "Order"}),
            json!({"entry_number": null, "title": "Motion", "document_asset_id": asset}),
        ];
        apply_names(&c, dir.path(), &[], &rows).await.unwrap();
        let twice = [rows[1].clone(), rows[1].clone()];
        let error = apply_names(&c, dir.path(), &[], &twice).await.unwrap_err();
        assert!(error.to_string().contains("link one document"), "{error:#}");
    }

    const PROJECT: &str = "0192f0a0-0000-7000-8000-000000000001";
    const ASSET: &str = "0192f0a0-0000-7000-8000-0000000000aa";

    fn linked_checkout(visibility: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("navigator.yaml"), "project: sample\n").unwrap();
        std::fs::create_dir(dir.path().join("blobs")).unwrap();
        for (name, asset) in [("a-other.pdf", PROJECT), ("order.pdf", ASSET)] {
            let yaml = format!(
                "kind: filing\nvisibility: {visibility}\ncurrent_version:\n  version: 1\n  asset_id: {asset}\n  created_at: '2026-01-01T00:00:00Z'\n  sha256: {}\n  size_bytes: 4\n",
                "a".repeat(64)
            );
            std::fs::write(dir.path().join(format!("blobs/{name}.yaml")), yaml).unwrap();
        }
        dir
    }

    /// The Pointer records what the site says about the linked document, in
    /// either direction, and an unlinked or already agreeing one is not rewritten.
    #[tokio::test]
    async fn a_linked_pointer_follows_the_live_visibility_both_ways() {
        use crate::projects::test_login::answer;
        for (recorded, live) in [
            ("internal", "client"),
            ("client", "internal"),
            ("internal", "internal"),
        ] {
            let server = wiremock::MockServer::start().await;
            let projects = json!([{"id": PROJECT, "code": "sample"}]);
            answer(&server, "GET", "/app/api/projects", 200, projects).await;
            let documents = json!([{
                "id": ASSET, "byte_size": 4, "sha256_hex": "a".repeat(64), "filename": "order.pdf",
                "kind": "filing", "visibility": live, "slug": "order.pdf",
                "inserted_at": "2026-01-01T00:00:00Z"
            }]);
            let route = format!("/app/api/projects/{PROJECT}/documents");
            answer(&server, "GET", &route, 200, documents).await;
            let c = entries::Coordinates {
                base: server.uri(),
                token: "fixture".into(),
                project_id: PROJECT.parse().unwrap(),
                project_code: "sample".into(),
            };
            let dir = linked_checkout(recorded);
            let read = |name: &str| {
                std::fs::read_to_string(dir.path().join(format!("blobs/{name}.yaml"))).unwrap()
            };
            let other = read("a-other.pdf");
            let linked = json!({"document_asset_id": ASSET});
            record_live_visibility(&c, &linked, dir.path())
                .await
                .unwrap();
            assert!(read("order.pdf").contains(&format!("visibility: {live}\n")));
            assert_eq!(read("a-other.pdf"), other);

            let asked = server.received_requests().await.unwrap().len();
            let absent = json!({"document_asset_id": uuid::Uuid::nil()});
            record_live_visibility(&c, &absent, dir.path())
                .await
                .unwrap();
            assert_eq!(server.received_requests().await.unwrap().len(), asked);
        }
    }

    /// A folder that cannot be walked is an error, never "no filings here".
    #[test]
    fn a_checkout_is_searched_for_filings_in_files_and_pointers() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!has_filings(dir.path()).unwrap());
        assert!(has_filings(linked_checkout("internal").path()).unwrap());
        let folder = dir.path().join("documents/Docket Filings");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join(".DS_Store"), b"x").unwrap();
        assert!(!has_filings(dir.path()).unwrap());
        std::fs::write(folder.join("order.pdf"), b"x").unwrap();
        assert!(has_filings(dir.path()).unwrap());
    }
}
