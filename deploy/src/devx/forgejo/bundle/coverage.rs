//! Read-only verification of a Firm's Forgejo bundle coverage.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use chrono::{DateTime, TimeDelta, Utc};
use cloud::{gcs::ArchiveObject, StorageService};
use serde::Deserialize;
use uuid::Uuid;

use super::{archive_storage, verify_receipt, BundleReceipt};

const MAX_AGE: TimeDelta = TimeDelta::hours(26);
const RECEIPT_SUFFIX: &str = ".receipt.json";

#[derive(Deserialize)]
struct InventoryPage {
    projects: Vec<Project>,
    next: Option<Uuid>,
}

#[derive(Deserialize)]
struct Project {
    project_id: Uuid,
    disposition: Disposition,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Disposition {
    BundleRequired,
    Empty,
    GithubSource,
    Unprovisioned,
    MissingRepository,
    Unavailable,
}

fn canonical_id(raw: &str) -> Option<Uuid> {
    let id: Uuid = raw.parse().ok()?;
    (raw == id.hyphenated().encode_lower(&mut Uuid::encode_buffer())).then_some(id)
}

pub(super) fn project_key(key: &str) -> Option<(Uuid, Uuid)> {
    let mut parts = key.split('/');
    if parts.next()? != "forgejo" {
        return None;
    }
    let firm = canonical_id(parts.next()?)?;
    let project = canonical_id(parts.next()?)?;
    canonical_id(parts.next()?.strip_suffix(".bundle")?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((firm, project))
}

pub(super) async fn publish(storage: &dyn StorageService, receipt: &BundleReceipt) -> Result<()> {
    let key = format!("{}{RECEIPT_SUFFIX}", receipt.object);
    let bytes = serde_json::to_vec(receipt)?;
    if storage
        .put_immutable(&key, &bytes, "application/json")
        .await
        .is_err()
    {
        ensure!(
            storage
                .get(&key)
                .await
                .is_ok_and(|stored| stored.bytes == bytes),
            "publish immutable bundle receipt"
        );
    }
    Ok(())
}

pub(in crate::devx) fn verify_backups(host: &str, firm: Uuid) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let projects = inventory(host, firm).await?;
        let storage = archive_storage().await?;
        ensure!(
            storage.retention_locked().await.is_ok_and(|locked| locked),
            "Git bundle archive bucket must have locked retention"
        );
        let objects = storage
            .archive_objects_for_verifier(&format!("forgejo/{firm}/"))
            .await
            .map_err(|_| anyhow::anyhow!("read Git bundle archive inventory"))?;
        let (summary, gaps) = report(&storage, firm, &projects, &objects, Utc::now()).await;
        println!("{}", serde_json::to_string_pretty(&summary)?);
        ensure!(!gaps, "Forgejo backup coverage requires attention");
        Ok(())
    })
}

async fn inventory(host: &str, firm: Uuid) -> Result<BTreeMap<Uuid, Disposition>> {
    let (base, token) = cli::remote::resolve(Some(host))?;
    let http = cli::remote::authenticated_client_builder(&base)?
        .timeout(Duration::from_secs(30))
        .build()?;
    let endpoint = format!("{base}/app/api/firms/{firm}/forgejo-parity");
    let mut projects = BTreeMap::new();
    let mut after = None;
    loop {
        let mut request = http
            .get(&endpoint)
            .bearer_auth(&token)
            .query(&[("backup_inventory", "true")]);
        if let Some(cursor) = after {
            request = request.query(&[("after", cursor)]);
        }
        let page: InventoryPage = request
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(|_| anyhow::anyhow!("read authorized Firm Project inventory"))?
            .json()
            .await
            .context("parse authorized Firm Project inventory")?;
        for entry in page.projects {
            ensure!(
                projects
                    .insert(entry.project_id, entry.disposition)
                    .is_none(),
                "duplicate Project in backup inventory"
            );
        }
        let Some(next) = page.next else {
            return Ok(projects);
        };
        ensure!(
            Some(next) > after && projects.last_key_value().is_some_and(|(id, _)| *id == next),
            "invalid Project inventory cursor"
        );
        after = Some(next);
    }
}

pub(super) async fn report(
    storage: &dyn StorageService,
    firm: Uuid,
    projects: &BTreeMap<Uuid, Disposition>,
    objects: &[ArchiveObject],
    now: DateTime<Utc>,
) -> (BTreeMap<&'static str, usize>, bool) {
    let objects: HashMap<_, _> = objects.iter().map(|obj| (obj.key.as_str(), obj)).collect();
    let mut latest = HashMap::<Uuid, &ArchiveObject>::new();
    for object in objects.values() {
        let Some((owner, project)) = object
            .key
            .strip_suffix(RECEIPT_SUFFIX)
            .and_then(project_key)
        else {
            continue;
        };
        if owner != firm {
            continue;
        }
        let receipt = latest.entry(project).or_insert(object);
        if (object.created_at, &object.key) > (receipt.created_at, &receipt.key) {
            *receipt = object;
        }
    }

    let mut counts = BTreeMap::new();
    let mut gaps = false;
    for (project, disposition) in projects {
        let outcome = match disposition {
            Disposition::BundleRequired => match latest.get(project) {
                Some(receipt) => verify_candidate(storage, receipt, &objects, now).await,
                None => "missing_bundle",
            },
            Disposition::Empty => "empty",
            Disposition::GithubSource => "github_source",
            Disposition::Unprovisioned => "unprovisioned",
            Disposition::MissingRepository => "missing_repository",
            Disposition::Unavailable => "inventory_unavailable",
        };
        gaps |= !matches!(
            outcome,
            "verified" | "empty" | "unprovisioned" | "github_source"
        );
        *counts.entry(outcome).or_default() += 1;
    }
    let unexpected = latest
        .iter()
        .filter(|(id, receipt)| !projects.contains_key(id) && now - receipt.created_at <= MAX_AGE)
        .count();
    if unexpected > 0 {
        counts.insert("unexpected_receipt", unexpected);
        gaps = true;
    }
    (counts, gaps)
}

async fn verify_candidate(
    storage: &dyn StorageService,
    candidate: &ArchiveObject,
    objects: &HashMap<&str, &ArchiveObject>,
    now: DateTime<Utc>,
) -> &'static str {
    let Some(key) = candidate.key.strip_suffix(RECEIPT_SUFFIX) else {
        return "invalid_receipt";
    };
    let Some(bundle) = objects.get(key) else {
        return "missing_bundle";
    };
    if bundle.created_at > candidate.created_at || candidate.created_at > now {
        return "invalid_receipt";
    }
    if now - bundle.created_at > MAX_AGE {
        return "stale_bundle";
    }
    let Ok(read) = storage
        .get_generation(&candidate.key, candidate.generation)
        .await
    else {
        return "invalid_receipt";
    };
    let Ok(receipt) = serde_json::from_slice::<BundleReceipt>(&read.object.bytes) else {
        return "invalid_receipt";
    };
    if read.generation != candidate.generation
        || receipt.object != key
        || receipt.generation != bundle.generation
    {
        return "invalid_receipt";
    }
    let Ok(scratch) = tempfile::tempdir() else {
        return "verification_failed";
    };
    if verify_receipt(&receipt, storage, scratch.path())
        .await
        .is_err()
    {
        return "verification_failed";
    }
    "verified"
}
