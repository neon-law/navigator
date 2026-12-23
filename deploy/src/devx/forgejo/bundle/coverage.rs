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

pub(in crate::devx) fn verify_backups(host: &str, firm: Uuid) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let projects = inventory(host, firm).await?;
        verify_archive(&archive_storage().await?, firm, &projects).await
    })
}

/// Refuse an archive bucket without locked retention, then report every Project's bundle.
async fn verify_archive(
    storage: &cloud::GcsStorage,
    firm: Uuid,
    projects: &BTreeMap<Uuid, Disposition>,
) -> Result<()> {
    ensure!(
        storage.retention_locked().await.is_ok_and(|locked| locked),
        "Git bundle archive bucket must have locked retention"
    );
    let objects = storage
        .archive_objects_for_verifier(&format!("forgejo/{firm}/"))
        .await
        .map_err(|_| anyhow::anyhow!("read Git bundle archive inventory"))?;
    let (summary, gaps) = report(storage, firm, projects, &objects, Utc::now()).await;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    ensure!(!gaps, "Forgejo backup coverage requires attention");
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{TimeDelta, Utc};
    use cloud::gcs::ArchiveObject;
    use cloud::git_bundle::publish;
    use cloud::StorageService;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use uuid::Uuid;

    struct Mem {
        files: Mutex<HashMap<String, Vec<u8>>>,
        /// When set, a successful read reports this generation instead of the one requested.
        reported_generation: Option<u64>,
    }

    impl Mem {
        fn new() -> Self {
            Self {
                files: Mutex::new(HashMap::new()),
                reported_generation: None,
            }
        }

        fn insert(&self, key: &str, bytes: Vec<u8>) {
            self.files
                .lock()
                .expect("lock")
                .insert(key.to_owned(), bytes);
        }
    }

    #[async_trait::async_trait]
    impl StorageService for Mem {
        async fn put(
            &self,
            key: &str,
            _bytes: &[u8],
            _content_type: &str,
        ) -> Result<(), cloud::StorageError> {
            let _ = key;
            Err(cloud::StorageError::Unsupported("overwrite put"))
        }

        async fn get(&self, key: &str) -> Result<cloud::StoredObject, cloud::StorageError> {
            let files = self
                .files
                .lock()
                .map_err(|_| cloud::StorageError::Unsupported("lock"))?;
            let bytes = files
                .get(key)
                .cloned()
                .ok_or_else(|| cloud::StorageError::NotFound(key.into()))?;
            Ok(cloud::StoredObject {
                modified: None,
                key: key.into(),
                bytes,
                content_type: "application/json".into(),
            })
        }

        async fn delete(&self, key: &str) -> Result<(), cloud::StorageError> {
            let _ = key;
            Err(cloud::StorageError::Unsupported("delete"))
        }

        async fn signed_url(
            &self,
            _key: &str,
            _expires_in: std::time::Duration,
        ) -> Result<String, cloud::StorageError> {
            Err(cloud::StorageError::Unsupported("signed_url"))
        }

        async fn put_immutable(
            &self,
            key: &str,
            bytes: &[u8],
            _content_type: &str,
        ) -> Result<cloud::ImmutableObject, cloud::StorageError> {
            let mut files = self
                .files
                .lock()
                .map_err(|_| cloud::StorageError::Unsupported("lock"))?;
            if files.contains_key(key) {
                return Err(cloud::StorageError::Gcs {
                    key: key.into(),
                    message: "precondition failed".into(),
                });
            }
            files.insert(key.to_owned(), bytes.to_vec());
            Ok(cloud::ImmutableObject {
                generation: 7,
                size_bytes: bytes.len() as u64,
            })
        }

        async fn get_generation(
            &self,
            key: &str,
            generation: u64,
        ) -> Result<cloud::VersionedObject, cloud::StorageError> {
            if self.reported_generation.is_none() && generation != 7 {
                return Err(cloud::StorageError::NotFound(key.into()));
            }
            let object = self.get(key).await?;
            Ok(cloud::VersionedObject {
                object,
                generation: self.reported_generation.unwrap_or(generation),
            })
        }
    }

    fn receipt(object: &str) -> BundleReceipt {
        BundleReceipt {
            format: 1,
            object: object.to_owned(),
            generation: 7,
            size_bytes: 1,
            sha256: "00".into(),
            head: "refs/heads/main".into(),
            refs: String::new(),
        }
    }

    struct CredentialsFile {
        _dir: tempfile::TempDir,
        previous: Option<String>,
    }

    impl CredentialsFile {
        fn write(creds: &cli::credentials::Credentials) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("navigator.json");
            cli::credentials::save(&path, creds).unwrap();
            let previous = std::env::var("NAVIGATOR_CREDENTIALS_FILE").ok();
            std::env::set_var("NAVIGATOR_CREDENTIALS_FILE", &path);
            Self {
                _dir: dir,
                previous,
            }
        }

        fn empty() -> Self {
            Self::write(&cli::credentials::Credentials::default())
        }

        fn host(base: &str, expires_at: i64) -> Self {
            let mut creds = cli::credentials::Credentials::default();
            creds.set(
                base,
                cli::credentials::HostCredential {
                    token: "synthetic-operator".into(),
                    person_email: None,
                    role: None,
                    expires_at,
                },
            );
            Self::write(&creds)
        }
    }

    impl Drop for CredentialsFile {
        fn drop(&mut self) {
            match &self.previous {
                Some(value) => std::env::set_var("NAVIGATOR_CREDENTIALS_FILE", value),
                None => std::env::remove_var("NAVIGATOR_CREDENTIALS_FILE"),
            }
        }
    }

    struct QueryAfter(Option<String>);

    impl wiremock::Match for QueryAfter {
        fn matches(&self, request: &wiremock::Request) -> bool {
            let found = request
                .url
                .query_pairs()
                .find(|(key, _)| key == "after")
                .map(|(_, value)| value.into_owned());
            found == self.0
        }
    }

    #[test]
    fn project_keys_are_canonical_forgejo_bundle_objects() {
        let firm = Uuid::nil();
        let project = Uuid::from_u128(2);
        let bundle = Uuid::from_u128(3);
        let key = format!("forgejo/{firm}/{project}/{bundle}.bundle");
        assert_eq!(project_key(&key), Some((firm, project)));
        assert_eq!(project_key(&format!("{key}/extra")), None);
        assert_eq!(
            project_key(&format!("other/{firm}/{project}/{bundle}.bundle")),
            None
        );
        assert_eq!(
            project_key(&format!("forgejo/not-a-uuid/{project}/{bundle}.bundle")),
            None
        );
        assert_eq!(
            project_key(&format!(
                "forgejo/{}/{project}/{bundle}.bundle",
                firm.hyphenated().to_string().to_ascii_uppercase()
            )),
            Some((firm, project))
        );
        assert_eq!(
            project_key(&format!(
                "forgejo/{}/{project}/{bundle}.bundle",
                firm.simple()
            )),
            None
        );
        assert_eq!(
            project_key(&format!("forgejo/{firm}/{project}/{bundle}.git")),
            None
        );
        assert_eq!(project_key(&format!("forgejo/{firm}/{project}")), None);
        assert_eq!(project_key(""), None);
    }

    #[tokio::test]
    async fn publishing_a_receipt_is_idempotent_until_the_stored_bytes_differ() {
        let storage = Mem::new();
        let saved = receipt("forgejo/firm/project/object.bundle");
        publish(&storage, &storage, &saved).await.unwrap();
        let key = format!("{}{RECEIPT_SUFFIX}", saved.object);
        assert_eq!(
            storage.files.lock().unwrap().get(&key).unwrap(),
            &serde_json::to_vec(&saved).unwrap()
        );
        publish(&storage, &storage, &saved).await.unwrap();
        storage.files.lock().unwrap().get_mut(&key).unwrap()[0] ^= 1;
        let error = publish(&storage, &storage, &saved).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("immutable bundle receipt does not match"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn publishing_a_receipt_refuses_the_wrong_readback_generation() {
        let mut storage = Mem::new();
        storage.reported_generation = Some(8);
        let saved = receipt("forgejo/firm/project/object.bundle");
        let error = publish(&storage, &storage, &saved).await.unwrap_err();
        assert!(error
            .to_string()
            .contains("receipt generation does not match"));
    }

    #[tokio::test]
    async fn clear_dispositions_are_not_gaps_and_the_others_are() {
        let storage = Mem::new();
        let firm = Uuid::from_u128(9);
        let now = Utc::now();
        let clear = BTreeMap::from([
            (Uuid::from_u128(1), Disposition::Empty),
            (Uuid::from_u128(2), Disposition::GithubSource),
            (Uuid::from_u128(3), Disposition::Unprovisioned),
        ]);
        let (counts, gaps) = report(&storage, firm, &clear, &[], now).await;
        assert!(!gaps);
        assert_eq!(counts.get("empty"), Some(&1));
        assert_eq!(counts.get("github_source"), Some(&1));
        assert_eq!(counts.get("unprovisioned"), Some(&1));

        let gaps_only = BTreeMap::from([
            (Uuid::from_u128(4), Disposition::MissingRepository),
            (Uuid::from_u128(5), Disposition::Unavailable),
            (Uuid::from_u128(6), Disposition::BundleRequired),
        ]);
        let (counts, gaps) = report(&storage, firm, &gaps_only, &[], now).await;
        assert!(gaps);
        assert_eq!(counts.get("missing_repository"), Some(&1));
        assert_eq!(counts.get("inventory_unavailable"), Some(&1));
        assert_eq!(counts.get("missing_bundle"), Some(&1));
    }

    #[tokio::test]
    async fn the_newest_receipt_wins_and_foreign_or_stale_objects_are_ignored() {
        let storage = Mem::new();
        let firm = Uuid::from_u128(10);
        let other = Uuid::from_u128(99);
        let project = Uuid::from_u128(11);
        let unknown = Uuid::from_u128(12);
        let now = Utc::now();
        let older_bundle = Uuid::from_u128(20);
        let newer_bundle = Uuid::from_u128(21);
        let objects = vec![
            ArchiveObject {
                key: format!("forgejo/{firm}/{project}/{older_bundle}.bundle.receipt.json"),
                generation: 7,
                created_at: now - TimeDelta::hours(1),
            },
            ArchiveObject {
                key: format!("forgejo/{firm}/{project}/{older_bundle}.bundle"),
                generation: 7,
                created_at: now - TimeDelta::hours(27),
            },
            ArchiveObject {
                key: format!("forgejo/{firm}/{project}/{newer_bundle}.bundle.receipt.json"),
                generation: 7,
                created_at: now,
            },
            ArchiveObject {
                key: format!(
                    "forgejo/{other}/{project}/{}.bundle.receipt.json",
                    Uuid::from_u128(30)
                ),
                generation: 7,
                created_at: now,
            },
            ArchiveObject {
                key: format!(
                    "forgejo/{firm}/{unknown}/{}.bundle.receipt.json",
                    Uuid::from_u128(31)
                ),
                generation: 7,
                created_at: now - TimeDelta::hours(27),
            },
            ArchiveObject {
                key: format!(
                    "forgejo/{firm}/{}/{}.bundle.receipt.json",
                    Uuid::from_u128(40),
                    Uuid::from_u128(41)
                ),
                generation: 7,
                created_at: now - TimeDelta::minutes(1),
            },
            ArchiveObject {
                key: "notes.txt".into(),
                generation: 7,
                created_at: now,
            },
        ];
        let projects = BTreeMap::from([(project, Disposition::BundleRequired)]);
        let (counts, gaps) = report(&storage, firm, &projects, &objects, now).await;
        assert!(gaps);
        assert_eq!(counts.get("missing_bundle").copied(), Some(1));
        assert_eq!(counts.get("unexpected_receipt").copied(), Some(1));
        assert_eq!(counts.len(), 2);
    }

    fn object(key: &str, created_at: chrono::DateTime<Utc>) -> ArchiveObject {
        ArchiveObject {
            key: key.to_owned(),
            generation: 7,
            created_at,
        }
    }

    #[tokio::test]
    async fn a_candidate_is_named_by_what_failed() {
        let now = Utc::now();
        let storage = Mem::new();
        let bundle_key = "forgejo/firm/project/object.bundle";
        let bundle = object(bundle_key, now);
        let mut listed = HashMap::new();
        listed.insert(bundle.key.as_str(), &bundle);

        let bare = object(bundle_key, now);
        assert_eq!(
            verify_candidate(&storage, &bare, &listed, now).await,
            "invalid_receipt"
        );

        let missing = object("forgejo/firm/project/missing.bundle.receipt.json", now);
        assert_eq!(
            verify_candidate(&storage, &missing, &listed, now).await,
            "missing_bundle"
        );

        let future = object(
            &format!("{bundle_key}{RECEIPT_SUFFIX}"),
            now + TimeDelta::minutes(1),
        );
        assert_eq!(
            verify_candidate(&storage, &future, &listed, now).await,
            "invalid_receipt"
        );

        let late_bundle = object(bundle_key, now + TimeDelta::minutes(1));
        let mut late = HashMap::new();
        late.insert(late_bundle.key.as_str(), &late_bundle);
        let receipt_object = object(&format!("{bundle_key}{RECEIPT_SUFFIX}"), now);
        assert_eq!(
            verify_candidate(&storage, &receipt_object, &late, now).await,
            "invalid_receipt"
        );

        let stale_bundle = object(bundle_key, now - TimeDelta::hours(27));
        let mut stale = HashMap::new();
        stale.insert(stale_bundle.key.as_str(), &stale_bundle);
        assert_eq!(
            verify_candidate(&storage, &receipt_object, &stale, now).await,
            "stale_bundle"
        );

        let receipt_key = format!("{bundle_key}{RECEIPT_SUFFIX}");
        assert_eq!(
            verify_candidate(&storage, &receipt_object, &listed, now).await,
            "invalid_receipt"
        );

        storage.insert(&receipt_key, b"{".to_vec());
        assert_eq!(
            verify_candidate(&storage, &receipt_object, &listed, now).await,
            "invalid_receipt"
        );

        let mut mismatched = receipt(bundle_key);
        mismatched.object = "other".into();
        storage.insert(&receipt_key, serde_json::to_vec(&mismatched).unwrap());
        assert_eq!(
            verify_candidate(&storage, &receipt_object, &listed, now).await,
            "invalid_receipt"
        );

        let mut wrong_generation = receipt(bundle_key);
        wrong_generation.generation = 8;
        storage.insert(&receipt_key, serde_json::to_vec(&wrong_generation).unwrap());
        assert_eq!(
            verify_candidate(&storage, &receipt_object, &listed, now).await,
            "invalid_receipt"
        );

        let lying = Mem {
            files: Mutex::new(HashMap::from([(
                receipt_key.clone(),
                serde_json::to_vec(&receipt(bundle_key)).unwrap(),
            )])),
            reported_generation: Some(99),
        };
        assert_eq!(
            verify_candidate(&lying, &receipt_object, &listed, now).await,
            "invalid_receipt"
        );

        storage.insert(
            &receipt_key,
            serde_json::to_vec(&receipt(bundle_key)).unwrap(),
        );
        assert_eq!(
            verify_candidate(&storage, &receipt_object, &listed, now).await,
            "verification_failed"
        );
    }

    #[test]
    fn backup_verification_requires_a_current_login_for_the_named_host() {
        let _credentials = super::super::CREDENTIALS_ENV_LOCK.blocking_lock();
        let empty = CredentialsFile::empty();
        let error = verify_backups("http://127.0.0.1:9", Uuid::nil()).unwrap_err();
        assert!(format!("{error:#}").contains("not logged in"), "{error:#}");
        drop(empty);

        let _expired = CredentialsFile::host("http://127.0.0.1:9", 1);
        let error = verify_backups("http://127.0.0.1:9", Uuid::nil()).unwrap_err();
        assert!(format!("{error:#}").contains("expired"), "{error:#}");
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn inventory_pages_projects_and_refuses_a_bad_cursor_or_body() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let _credentials = super::super::CREDENTIALS_ENV_LOCK.lock().await;
        let server = MockServer::start().await;
        let login = CredentialsFile::host(&server.uri(), chrono::Utc::now().timestamp() + 3_600);
        let firm = Uuid::from_u128(7);
        let low = Uuid::from_u128(1);
        let high = Uuid::from_u128(2);
        let higher = Uuid::from_u128(3);
        let endpoint = format!("/app/api/firms/{firm}/forgejo-parity");
        Mock::given(method("GET"))
            .and(path(endpoint.clone()))
            .and(query_param("backup_inventory", "true"))
            .and(QueryAfter(None))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "projects": [
                    {"project_id": low, "disposition": "empty"},
                    {"project_id": high, "disposition": "bundle_required"}
                ],
                "next": high
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(endpoint.clone()))
            .and(query_param("backup_inventory", "true"))
            .and(QueryAfter(Some(high.to_string())))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "projects": [
                    {"project_id": higher, "disposition": "github_source"},
                    {"project_id": Uuid::from_u128(4), "disposition": "unprovisioned"},
                    {"project_id": Uuid::from_u128(5), "disposition": "missing_repository"},
                    {"project_id": Uuid::from_u128(6), "disposition": "unavailable"}
                ],
                "next": null
            })))
            .expect(1)
            .mount(&server)
            .await;
        let projects = inventory(&server.uri(), firm).await.unwrap();
        assert!(matches!(projects.get(&low), Some(Disposition::Empty)));
        assert!(matches!(
            projects.get(&high),
            Some(Disposition::BundleRequired)
        ));
        assert!(matches!(
            projects.get(&higher),
            Some(Disposition::GithubSource)
        ));
        assert!(matches!(
            projects.get(&Uuid::from_u128(4)),
            Some(Disposition::Unprovisioned)
        ));
        assert!(matches!(
            projects.get(&Uuid::from_u128(5)),
            Some(Disposition::MissingRepository)
        ));
        assert!(matches!(
            projects.get(&Uuid::from_u128(6)),
            Some(Disposition::Unavailable)
        ));
        assert_eq!(projects.len(), 6);

        drop(login);
        let duplicate = MockServer::start().await;
        let login = CredentialsFile::host(&duplicate.uri(), chrono::Utc::now().timestamp() + 3_600);
        let same = Uuid::from_u128(8);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/forgejo-parity")))
            .and(query_param("backup_inventory", "true"))
            .and(QueryAfter(None))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "projects": [{"project_id": same, "disposition": "empty"}],
                "next": same
            })))
            .expect(1)
            .mount(&duplicate)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/forgejo-parity")))
            .and(query_param("backup_inventory", "true"))
            .and(QueryAfter(Some(same.to_string())))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "projects": [{"project_id": same, "disposition": "empty"}],
                "next": null
            })))
            .expect(1)
            .mount(&duplicate)
            .await;
        let error = inventory(&duplicate.uri(), firm)
            .await
            .err()
            .expect("expected error");
        assert!(error.to_string().contains("duplicate Project"), "{error}");

        drop(login);
        let cursor = MockServer::start().await;
        let login = CredentialsFile::host(&cursor.uri(), chrono::Utc::now().timestamp() + 3_600);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/forgejo-parity")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "projects": [],
                "next": Uuid::from_u128(50)
            })))
            .expect(1)
            .mount(&cursor)
            .await;
        let error = inventory(&cursor.uri(), firm)
            .await
            .err()
            .expect("expected error");
        assert!(
            error
                .to_string()
                .contains("invalid Project inventory cursor"),
            "{error}"
        );

        drop(login);
        let refused = MockServer::start().await;
        let login = CredentialsFile::host(&refused.uri(), chrono::Utc::now().timestamp() + 3_600);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/forgejo-parity")))
            .respond_with(ResponseTemplate::new(503))
            .mount(&refused)
            .await;
        let error = inventory(&refused.uri(), firm)
            .await
            .err()
            .expect("expected error");
        assert!(
            format!("{error:#}").contains("read authorized Firm Project inventory"),
            "{error:#}"
        );

        drop(login);
        let malformed = MockServer::start().await;
        let _login =
            CredentialsFile::host(&malformed.uri(), chrono::Utc::now().timestamp() + 3_600);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{firm}/forgejo-parity")))
            .respond_with(ResponseTemplate::new(200).set_body_string("{"))
            .mount(&malformed)
            .await;
        let error = inventory(&malformed.uri(), firm)
            .await
            .err()
            .expect("expected error");
        assert!(
            format!("{error:#}").contains("parse authorized Firm Project inventory"),
            "{error:#}"
        );
    }

    /// Verification stops at an unlocked bucket and at an unreadable
    /// inventory, passes when nothing needs a bundle, and fails on a gap.
    #[tokio::test]
    async fn an_archive_is_verified_only_behind_locked_retention_and_a_readable_inventory() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let storage = cloud::GcsStorage::new_from_config(cloud::GcsStorageConfig {
            bucket: "sample-archive".into(),
            endpoint: Some(server.uri()),
        })
        .await
        .unwrap();
        let bucket = |locked: bool| {
            ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "storage#bucket", "selfLink": "", "id": "sample-archive",
                "name": "sample-archive", "projectNumber": "1", "metageneration": "1",
                "location": "US", "locationType": "multi-region", "storageClass": "STANDARD",
                "etag": "CAE=", "requesterPays": false,
                "retentionPolicy": {"retentionPeriod": "788940000", "isLocked": locked}
            }))
        };
        let firm = Uuid::from_u128(9);
        let clear = BTreeMap::from([(Uuid::from_u128(1), Disposition::Empty)]);
        let gap = BTreeMap::from([(Uuid::from_u128(1), Disposition::BundleRequired)]);
        let verify = |projects| {
            let storage = &storage;
            async move {
                verify_archive(storage, firm, projects)
                    .await
                    .map_err(|error| error.to_string())
            }
        };

        Mock::given(path("/storage/v1/b/sample-archive"))
            .respond_with(bucket(false))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        assert_eq!(
            verify(&clear).await.unwrap_err(),
            "Git bundle archive bucket must have locked retention"
        );
        Mock::given(path("/storage/v1/b/sample-archive"))
            .respond_with(bucket(true))
            .mount(&server)
            .await;
        assert_eq!(
            verify(&clear).await.unwrap_err(),
            "read Git bundle archive inventory"
        );
        Mock::given(path("/storage/v1/b/sample-archive/o"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "kind": "storage#objects"
            })))
            .mount(&server)
            .await;
        assert_eq!(verify(&clear).await, Ok(()));
        assert_eq!(
            verify(&gap).await.unwrap_err(),
            "Forgejo backup coverage requires attention"
        );
    }
}
