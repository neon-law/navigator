//! `navigator project service add|list|show` — a Project's
//! [Service](../../../docs/glossary/service.md) records through the portal
//! API, and [`certificate_for`], the certificate of service a pleading
//! render composes from the committed `service:` list on the served
//! document's pointer.
//!
//! The Project comes from `navigator.yaml` the way `project deadline` reads
//! it. `add --dry-run` prints the request and sends nothing; every write
//! prints the row the store read back.

use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::{
    projects::{manifest, surfaces},
    remote,
};

async fn coordinates(host: Option<&str>, project: Option<&str>) -> Result<(String, String, Uuid)> {
    let local = manifest::read(Path::new("."));
    let project = project
        .or_else(|| local.as_ref().and_then(|m| m.project.as_deref()))
        .ok_or_else(|| anyhow!("pass --project or run from a Project checkout"))?;
    let host = host.or_else(|| local.as_ref().and_then(|m| m.host.as_deref()));
    let (base, token) = remote::resolve(host)?;
    let id = surfaces::resolve_project_id(&base, &token, project).await?;
    Ok((base, token, id))
}

async fn call(request: reqwest::RequestBuilder, action: &str) -> Result<Value> {
    let response = request
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .with_context(|| format!("{action} service record"))?;
    let status = response.status();
    let body = response.text().await.context("read service response")?;
    if !status.is_success() {
        return Err(anyhow!("service {action} refused: {status} {body}"));
    }
    serde_json::from_str(&body).context("parse service response")
}

fn finish(result: Result<Value>) -> ExitCode {
    match result {
        Ok(row) => {
            println!("{row}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project service: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn list(host: Option<&str>, project: Option<&str>) -> ExitCode {
    finish(records(host, project).await)
}

pub(super) async fn records(host: Option<&str>, project: Option<&str>) -> Result<Value> {
    let (base, token, id) = coordinates(host, project).await?;
    call(
        reqwest::Client::new()
            .get(format!("{base}/app/api/projects/{id}/service"))
            .bearer_auth(token),
        "list",
    )
    .await
}

pub async fn show(host: Option<&str>, project: Option<&str>, id: Uuid) -> ExitCode {
    finish(
        async {
            let (base, token, project_id) = coordinates(host, project).await?;
            call(
                reqwest::Client::new()
                    .get(format!("{base}/app/api/projects/{project_id}/service/{id}"))
                    .bearer_auth(token),
                "show",
            )
            .await
        }
        .await,
    )
}

/// What `navigator project service add` records.
#[derive(Debug, Clone, Default)]
pub struct NewService {
    pub document: Option<Uuid>,
    pub slug: Option<String>,
    pub recipient: String,
    pub recipient_person: Option<Uuid>,
    pub recipient_entity: Option<Uuid>,
    pub counsel_for: Option<String>,
    pub method: String,
    pub served_on: String,
    pub address: String,
    pub declarant: String,
    pub declarant_person: Option<Uuid>,
    pub letter: Option<Uuid>,
    pub sent_email: Option<Uuid>,
}

fn add_body(new: &NewService) -> Result<Value> {
    let mut body = json!({
        "recipient": new.recipient,
        "method": new.method,
        "served_on": new.served_on,
        "address": new.address,
        "declarant": new.declarant,
    });
    match (new.document, new.slug.as_deref()) {
        (Some(id), _) => body["document_id"] = json!(id),
        (None, Some(slug)) => body["slug"] = json!(slug),
        (None, None) => {
            return Err(anyhow!(
                "pass --document <asset id> or --slug <path below documents/>"
            ))
        }
    }
    if let Some(counsel_for) = &new.counsel_for {
        body["counsel_for"] = json!(counsel_for);
    }
    let ids = [
        ("recipient_person_id", new.recipient_person),
        ("recipient_entity_id", new.recipient_entity),
        ("declarant_person_id", new.declarant_person),
        ("letter_id", new.letter),
        ("sent_email_id", new.sent_email),
    ];
    for (key, value) in ids {
        if let Some(value) = value {
            body[key] = json!(value);
        }
    }
    Ok(body)
}

pub async fn add(
    host: Option<&str>,
    project: Option<&str>,
    new: NewService,
    dry_run: bool,
) -> ExitCode {
    finish(
        async {
            let body = add_body(&new)?;
            if dry_run {
                eprintln!(
                    "dry run: `navigator project service add` would send this and write nothing"
                );
                return Ok(body);
            }
            record(host, project, &new).await
        }
        .await,
    )
}

/// Write one Service record and return the row the site stored.
pub async fn record(host: Option<&str>, project: Option<&str>, new: &NewService) -> Result<Value> {
    let body = add_body(new)?;
    let (base, token, id) = coordinates(host, project).await?;
    call(
        reqwest::Client::new()
            .post(format!("{base}/app/api/projects/{id}/service"))
            .bearer_auth(token)
            .json(&body),
        "add",
    )
    .await
}

/// The frontmatter key that names the served document's slug.
pub const SERVED_DOCUMENT_KEY: &str = "served_document";

/// The certificate of service for the pleading at `file` whose source is
/// `contents`, composed from the `service:` list on the committed pointer of
/// the document its frontmatter names as `served_document:`.
///
/// Returns `Ok(None)` when the pleading names no served document. With a
/// named document and no records, a preview omits the certificate
/// (`Ok(None)`) and a final render is refused by name.
///
/// # Errors
///
/// A message naming the pointer that is missing or carries no records, or
/// the manifest field the declarant block needs.
pub fn certificate_for(
    file: &Path,
    contents: &str,
    preview: bool,
) -> Result<Option<String>, String> {
    let served_document = rules::frontmatter::extract(contents)
        .and_then(|fm| rules::frontmatter::field(fm, SERVED_DOCUMENT_KEY))
        .map(|value| {
            let value = value.trim();
            value
                .strip_prefix("blobs/")
                .or_else(|| value.strip_prefix("documents/"))
                .unwrap_or(value)
                .to_string()
        })
        .filter(|value| !value.is_empty());
    let Some(slug) = served_document else {
        return Ok(None);
    };
    let manifest_path = super::matter::find_manifest(file).ok_or_else(|| {
        format!(
            "no {} found above this pleading; `{SERVED_DOCUMENT_KEY}:` is read relative to it",
            manifest::FILE
        )
    })?;
    let root = manifest_path
        .parent()
        .expect("invariant: find_manifest names a file inside a directory");
    let pointer_path = crate::document_sync::pointer_path_for_slug(root, Path::new(&slug));
    let pointer = match std::fs::read_to_string(&pointer_path) {
        Ok(raw) => model::document_pointers::DocumentPointer::from_yaml(&raw)
            .map_err(|error| format!("{}: {error}", pointer_path.display()))?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "`{SERVED_DOCUMENT_KEY}: {slug}` names no committed pointer at {}; file the \
                 document and run `navigator project sync`",
                pointer_path.display()
            ))
        }
        Err(error) => return Err(format!("read {}: {error}", pointer_path.display())),
    };
    if pointer.service.is_empty() {
        if preview {
            return Ok(None);
        }
        return Err(format!(
            "no service is recorded for documents/{slug}: its pointer {} carries no `service:` \
             records, so the certificate of service cannot be composed; record each recipient \
             with `navigator project service add` and run `navigator project sync`",
            pointer_path.display()
        ));
    }
    let matter = super::matter::read(&manifest_path, &super::matter::jurisdiction_of(contents))?;
    let filing = super::matter::filing_from(contents);
    let title = if filing.caption_title.trim().is_empty() {
        slug.clone()
    } else {
        filing.caption_title.clone()
    };
    Ok(model::pleading::certificate(
        &title,
        &matter,
        &pointer.service,
    ))
}

#[cfg(test)]
mod tests {
    use super::{add_body, NewService};

    #[test]
    fn the_add_body_names_the_document_once_and_carries_only_set_ids() {
        let body = add_body(&NewService {
            slug: Some("pleadings/motion.pdf".into()),
            recipient: "Example Counsel".into(),
            method: "mail".into(),
            served_on: "2026-03-05".into(),
            address: "200 Sample Street".into(),
            declarant: "Pat Sample".into(),
            counsel_for: Some("Defendant".into()),
            ..NewService::default()
        })
        .unwrap();
        assert_eq!(body["slug"], "pleadings/motion.pdf");
        assert_eq!(body["counsel_for"], "Defendant");
        assert!(body.get("document_id").is_none());
        assert!(body.get("letter_id").is_none());
        assert!(add_body(&NewService::default()).is_err());
        let (document, letter) = (uuid::Uuid::max(), uuid::Uuid::nil());
        let body = add_body(&NewService {
            document: Some(document),
            slug: Some("pleadings/motion.pdf".into()),
            letter: Some(letter),
            ..NewService::default()
        })
        .unwrap();
        assert_eq!(body["document_id"], document.to_string());
        assert_eq!(body["letter_id"], letter.to_string());
        assert!(body.get("slug").is_none());
        assert!(body.get("sent_email_id").is_none());
    }

    fn matter_tree(served: &str) -> (tempfile::TempDir, std::path::PathBuf, String) {
        let dir = tempfile::tempdir().unwrap();
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/synthetic_washington_matter/navigator.yaml");
        std::fs::copy(fixture, dir.path().join("navigator.yaml")).unwrap();
        let notice = dir.path().join("notice.md");
        let contents = format!(
            "---\nkind: pleading\njurisdiction: WA\ncaption_title: NOTICE OF APPEARANCE\n\
             served_document: {served}\n---\n\n# NOTICE\n"
        );
        std::fs::write(&notice, &contents).unwrap();
        (dir, notice, contents)
    }

    fn write_pointer(root: &std::path::Path, service: &str) {
        let pointer = root.join("blobs/pleadings/motion.pdf.yaml");
        std::fs::create_dir_all(pointer.parent().unwrap()).unwrap();
        std::fs::write(
            pointer,
            format!(
                "kind: pleading\nvisibility: internal\ncurrent_version:\n  version: 1\n  \
                 asset_id: 01990000-0000-7000-8000-000000000001\n  created_at: '2026-01-01T00:00:00Z'\n  \
                 sha256: '{}'\n  size_bytes: 5\n{service}",
                "a".repeat(64)
            ),
        )
        .unwrap();
    }

    #[test]
    fn a_pleading_without_a_served_document_carries_no_certificate() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notice.md");
        assert_eq!(
            super::certificate_for(&file, "---\nkind: pleading\n---\n", false),
            Ok(None)
        );
        let orphan = super::certificate_for(
            &file,
            "---\nserved_document: documents/pleadings/motion.pdf\n---\n",
            false,
        )
        .unwrap_err();
        assert!(orphan.contains("no navigator.yaml found"), "{orphan}");
    }

    #[test]
    fn the_certificate_needs_a_committed_pointer_with_service_records() {
        let (dir, notice, contents) = matter_tree("blobs/pleadings/motion.pdf");
        let missing = super::certificate_for(&notice, &contents, true).unwrap_err();
        assert!(missing.contains("names no committed pointer"), "{missing}");

        write_pointer(dir.path(), "service: not-a-list\n");
        let malformed = super::certificate_for(&notice, &contents, true).unwrap_err();
        assert!(malformed.contains("motion.pdf.yaml"), "{malformed}");

        write_pointer(dir.path(), "");
        assert_eq!(super::certificate_for(&notice, &contents, true), Ok(None));
        let unrecorded = super::certificate_for(&notice, &contents, false).unwrap_err();
        assert!(
            unrecorded.contains("no service is recorded"),
            "{unrecorded}"
        );

        write_pointer(
            dir.path(),
            "service:\n- recipient: Example Counsel\n  counsel_for: Petitioner\n  method: mail\n  \
             served_on: 2026-03-05\n  address: 200 Sample Street, Sampleton\n  declarant: Pat Sample\n",
        );
        let certificate = super::certificate_for(&notice, &contents, false)
            .unwrap()
            .unwrap();
        assert!(certificate.contains("Example Counsel"));
        assert!(certificate.contains("200 Sample Street"));

        // A pleading with no caption title is named by the document it serves.
        let untitled = contents.replace("caption_title: NOTICE OF APPEARANCE\n", "");
        let certificate = super::certificate_for(&notice, &untitled, false)
            .unwrap()
            .unwrap();
        assert!(!certificate.contains("NOTICE OF APPEARANCE"));
        assert!(certificate.contains("Example Counsel"));

        // A pointer path that cannot be read is named, not treated as absent.
        let pointer = dir.path().join("blobs/pleadings/motion.pdf.yaml");
        std::fs::remove_file(&pointer).unwrap();
        std::fs::create_dir(&pointer).unwrap();
        let unreadable = super::certificate_for(&notice, &contents, false).unwrap_err();
        assert!(unreadable.starts_with("read "), "{unreadable}");
    }

    #[tokio::test]
    async fn a_checkout_supplies_the_project_and_host_for_service_records() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_checkout_supplies_the_project_and_host_for_service_records"
        )) {
            return;
        }
        let id = uuid::Uuid::from_u128(1);
        let (server, _login) = site(serde_json::json!([{"id": id, "code": "acme"}])).await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let error = super::records(None, None).await.unwrap_err();
        assert!(error.to_string().contains("pass --project"), "{error}");

        let manifest = format!("host: {}\nproject: acme\n", server.uri());
        std::fs::write("navigator.yaml", manifest).unwrap();
        assert_eq!(
            super::list(None, None).await,
            std::process::ExitCode::FAILURE
        );
        let route = format!("/app/api/projects/{id}/service");
        let rows = serde_json::json!([{"recipient": "Example Counsel"}]);
        answer(&server, "GET", &route, 200, rows.clone()).await;
        assert_eq!(super::records(None, None).await.unwrap(), rows);
        assert_eq!(
            super::list(None, None).await,
            std::process::ExitCode::SUCCESS
        );

        let client = reqwest::Client::new();
        let error = super::call(client.get("http://127.0.0.1:1/"), "list").await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("list service record"), "{error}");
        assert_eq!(
            super::finish(Err(anyhow::anyhow!("no service record"))),
            std::process::ExitCode::FAILURE
        );
    }

    #[test]
    fn a_certificate_names_the_pointer_or_manifest_it_cannot_read() {
        let dir = tempfile::tempdir().unwrap();
        let pleading = dir.path().join("certificate.md");
        let contents = "---\nserved_document: documents/motion.pdf\n---\nText\n";
        std::fs::write(&pleading, contents).unwrap();
        let certificate = |contents: &str| super::certificate_for(&pleading, contents, false);
        let error = certificate(contents).unwrap_err();
        assert!(error.contains("found above this pleading"), "{error}");
        assert_eq!(
            certificate("---\nserved_document: documents/\n---\n"),
            Ok(None)
        );

        std::fs::write(dir.path().join("navigator.yaml"), "project: acme\n").unwrap();
        let slug = std::path::Path::new("motion.pdf");
        let pointer = crate::document_sync::pointer_path_for_slug(dir.path(), slug);
        std::fs::create_dir_all(&pointer).unwrap();
        let error = certificate(contents).unwrap_err();
        assert!(error.contains("blobs/motion.pdf.yaml: "), "{error}");
        std::fs::remove_dir(&pointer).unwrap();
        std::fs::write(&pointer, "- not a pointer\n").unwrap();
        let error = certificate(contents).unwrap_err();
        assert!(error.contains("blobs/motion.pdf.yaml: "), "{error}");
    }
}
