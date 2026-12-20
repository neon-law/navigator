//! Google Cloud Storage backend for [`StorageService`](crate::StorageService).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use google_cloud_storage::client::{Client as GcsClient, ClientConfig};
use google_cloud_storage::http::buckets::get::GetBucketRequest;
use google_cloud_storage::http::objects::delete::DeleteObjectRequest;
use google_cloud_storage::http::objects::download::Range;
use google_cloud_storage::http::objects::get::GetObjectRequest;
use google_cloud_storage::http::objects::list::ListObjectsRequest;
use google_cloud_storage::http::objects::patch::PatchObjectRequest;
use google_cloud_storage::http::objects::upload::{Media, UploadObjectRequest, UploadType};
use google_cloud_storage::http::objects::Object;
use google_cloud_storage::http::Error as GcsHttpError;
use google_cloud_storage::sign::SignedURLOptions;
use tokio::io::AsyncReadExt as _;

use crate::{ImmutableObject, StorageError, StorageService, StoredObject, VersionedObject};

mod archive_identity;

/// Configuration for the GCS backend. The bucket name is resolved from
/// `NAVIGATOR_DOCUMENTS_BUCKET` (preferred) falling back to
/// `NAVIGATOR_STORAGE_BUCKET`; the endpoint override is
/// `NAVIGATOR_STORAGE_ENDPOINT`. ADC-based auth picks up
/// `GOOGLE_APPLICATION_CREDENTIALS` (the GCP convention) automatically.
#[derive(Debug, Clone)]
pub struct GcsStorageConfig {
    pub bucket: String,
    /// Override endpoint for emulators (a Rust-local test endpoint). `None`
    /// uses the real GCS endpoint and ADC auth.
    pub endpoint: Option<String>,
}

impl GcsStorageConfig {
    pub fn from_env() -> Result<Self, StorageError> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Exports-lane variant: resolves the bucket from
    /// `NAVIGATOR_STORAGE_BUCKET` ONLY, never `NAVIGATOR_DOCUMENTS_BUCKET`.
    ///
    /// The Archives snapshot workflow writes to the dedicated exports
    /// bucket and must stay there even on a pod that also carries
    /// `NAVIGATOR_DOCUMENTS_BUCKET` for its document-render lane (the
    /// `workflows-service` worker does both). Using [`from_env`] there
    /// would silently follow the documents-bucket preference and land
    /// nightly Parquet in the documents bucket.
    pub fn exports_from_env() -> Result<Self, StorageError> {
        Self::exports_from_lookup(|k| std::env::var(k).ok())
    }

    /// Iceberg-archive variant. Every deployment names the dedicated
    /// analytical archive bucket explicitly, with no fallback to
    /// `NAVIGATOR_STORAGE_BUCKET` on either backend: KIND provisions its
    /// own dedicated `SeaweedFS` bucket for this lane, so there is no
    /// single-bucket topology to fall back to. See ENG-209/ENG-214.
    pub fn archives_from_env() -> Result<Self, StorageError> {
        Self::archives_from_lookup(|k| std::env::var(k).ok())
    }

    /// Git repository archives use an explicit bucket and never fall back to the
    /// documents, general storage, or analytical archive lanes.
    pub fn forgejo_archives_from_env() -> Result<Self, StorageError> {
        Self::forgejo_archives_from_lookup(|k| std::env::var(k).ok())
    }

    pub fn forgejo_archives_from_lookup<F: Fn(&str) -> Option<String>>(
        get: F,
    ) -> Result<Self, StorageError> {
        let bucket = get("NAVIGATOR_FORGEJO_ARCHIVES_BUCKET")
            .filter(|value| !value.trim().is_empty())
            .ok_or(StorageError::MissingEnv(
                "NAVIGATOR_FORGEJO_ARCHIVES_BUCKET",
            ))?;
        Ok(Self {
            bucket,
            endpoint: Self::endpoint(&get),
        })
    }

    /// The private archived-projects lane: Project Recovery Archive
    /// generations and soft-deleted document revisions. It names its own
    /// bucket and never falls back to the documents, exports, assets,
    /// applications, or analytical archive lanes.
    pub fn archived_projects_from_lookup<F: Fn(&str) -> Option<String>>(
        get: F,
    ) -> Result<Self, StorageError> {
        let bucket = crate::archived_projects_bucket(&get)?;
        Ok(Self {
            bucket,
            endpoint: Self::endpoint(&get),
        })
    }

    pub fn from_lookup<F: Fn(&str) -> Option<String>>(get: F) -> Result<Self, StorageError> {
        // Bucket name resolution has a precedence chain so a single
        // workload can name its bucket specifically without disturbing
        // the others that share `cloud::from_env()`:
        //
        // 1. `NAVIGATOR_DOCUMENTS_BUCKET` — the private documents bucket
        //    `web` (and the worker's `generate_pdf__*` render lane) write
        //    client documents to their Project-scoped storage keys. Set on
        //    the `web` pod and the `workflows-service` worker.
        // 2. `NAVIGATOR_STORAGE_BUCKET` — the generic fallback. The
        //    `archives` exports lane (via `exports_from_env`) points it at
        //    the exports bucket; tests may point it at a Rust-local endpoint.
        //
        // The split keeps client documents out of the public `-assets`
        // bucket: the documents var gives `web` + the worker's render lane
        // their own private bucket, and the fallback serves every other
        // caller.
        let bucket = get("NAVIGATOR_DOCUMENTS_BUCKET")
            .or_else(|| get("NAVIGATOR_STORAGE_BUCKET"))
            .ok_or(StorageError::MissingEnv(
                "NAVIGATOR_DOCUMENTS_BUCKET or NAVIGATOR_STORAGE_BUCKET",
            ))?;
        Ok(Self {
            bucket,
            endpoint: Self::endpoint(&get),
        })
    }

    /// Resolve the bucket from `NAVIGATOR_STORAGE_BUCKET` only — the
    /// exports lane. See [`exports_from_env`](Self::exports_from_env).
    pub fn exports_from_lookup<F: Fn(&str) -> Option<String>>(
        get: F,
    ) -> Result<Self, StorageError> {
        let bucket = get("NAVIGATOR_STORAGE_BUCKET")
            .ok_or(StorageError::MissingEnv("NAVIGATOR_STORAGE_BUCKET"))?;
        Ok(Self {
            bucket,
            endpoint: Self::endpoint(&get),
        })
    }

    /// See [`archives_from_env`](Self::archives_from_env).
    pub fn archives_from_lookup<F: Fn(&str) -> Option<String>>(
        get: F,
    ) -> Result<Self, StorageError> {
        let bucket = get("NAVIGATOR_ARCHIVES_BUCKET")
            .filter(|value| !value.is_empty())
            .ok_or(StorageError::MissingEnv("NAVIGATOR_ARCHIVES_BUCKET"))?;
        Ok(Self {
            bucket,
            endpoint: Self::endpoint(&get),
        })
    }

    /// Assets-lane variant: resolves the bucket from
    /// `NAVIGATOR_ASSETS_BUCKET` (the public `<project>-assets` bucket)
    /// falling back to `NAVIGATOR_STORAGE_BUCKET` — the single-bucket
    /// test topology, where one bucket may carry every lane.
    /// `NAVIGATOR_DOCUMENTS_BUCKET` is deliberately NOT in
    /// this chain: the private documents bucket must never shadow the
    /// public assets one.
    pub fn assets_from_env() -> Result<Self, StorageError> {
        Self::assets_from_lookup(|k| std::env::var(k).ok())
    }

    /// See [`assets_from_env`](Self::assets_from_env).
    pub fn assets_from_lookup<F: Fn(&str) -> Option<String>>(get: F) -> Result<Self, StorageError> {
        let bucket = get("NAVIGATOR_ASSETS_BUCKET")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| get("NAVIGATOR_STORAGE_BUCKET"))
            .ok_or(StorageError::MissingEnv(
                "NAVIGATOR_ASSETS_BUCKET or NAVIGATOR_STORAGE_BUCKET",
            ))?;
        Ok(Self {
            bucket,
            endpoint: Self::endpoint(&get),
        })
    }

    /// Applications-lane variant: resolves the bucket from
    /// `NAVIGATOR_APPLICATIONS_BUCKET` (the private, per-deployment
    /// `<project>-applications` bucket) falling back to
    /// `NAVIGATOR_STORAGE_BUCKET` — the single-bucket test/KIND topology.
    ///
    /// The bundle lane is private, but `web` streams its bytes rather than
    /// signing a URL, so this handle stays a plain read lane like the
    /// others. `NAVIGATOR_DOCUMENTS_BUCKET` is deliberately NOT in this
    /// chain: a Project's published portal must never shadow the private
    /// matter-documents bucket.
    pub fn applications_from_env() -> Result<Self, StorageError> {
        Self::applications_from_lookup(|k| std::env::var(k).ok())
    }

    /// See [`applications_from_env`](Self::applications_from_env).
    pub fn applications_from_lookup<F: Fn(&str) -> Option<String>>(
        get: F,
    ) -> Result<Self, StorageError> {
        let bucket = get("NAVIGATOR_APPLICATIONS_BUCKET")
            .filter(|s| !s.trim().is_empty())
            .or_else(|| get("NAVIGATOR_STORAGE_BUCKET"))
            .ok_or(StorageError::MissingEnv(
                "NAVIGATOR_APPLICATIONS_BUCKET or NAVIGATOR_STORAGE_BUCKET",
            ))?;
        Ok(Self {
            bucket,
            endpoint: Self::endpoint(&get),
        })
    }

    /// The emulator endpoint override, treating an empty string as unset.
    ///
    /// A Kubernetes env var declared with no `value:` arrives as `""`, and
    /// `std::env::var` returns `Ok("")` for it — not absent. If we kept
    /// that as `Some("")`, `new_from_config` would take the emulator
    /// branch with a host-less `storage_endpoint`, and every GCS request
    /// would fail to build a URL ("builder error") before reaching the
    /// network. Only a real, non-empty test endpoint selects that branch.
    fn endpoint<F: Fn(&str) -> Option<String>>(get: &F) -> Option<String> {
        get("NAVIGATOR_STORAGE_ENDPOINT").filter(|s| !s.is_empty())
    }
}

/// Google Cloud Storage backend.
#[derive(Clone)]
pub struct GcsStorage {
    client: Arc<GcsClient>,
    bucket: Arc<String>,
    /// True when an endpoint override (emulator) is configured. The
    /// anonymous emulator client has no signing identity, so
    /// [`StorageService::signed_url`] reports `Unsupported` and callers
    /// fall back to streaming the bytes through the app.
    emulator: bool,
}

/// Which identity the GCS client presents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GcsCredentials {
    /// An endpoint override is configured (emulator): no auth at all, and
    /// no signing identity.
    Anonymous,
    /// Application Default Credentials, discovered by `google-cloud-auth`.
    Adc,
    /// `gcloud auth print-access-token`, because `google-cloud-auth`
    /// refused the ambient credential shape. See [`crate::gcloud`].
    GcloudCli,
}

/// Immutable object coordinates and creation time reported by GCS to an archive verifier.
pub struct ArchiveObject {
    pub key: String,
    pub generation: u64,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

impl GcsStorage {
    async fn objects(&self, prefix: &str) -> Result<Vec<Object>, StorageError> {
        // Page through every object under `prefix` (GCS caps a page at ~1000,
        // and a busy day's telemetry can exceed that).
        let mut out = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let resp = self
                .client
                .list_objects(&ListObjectsRequest {
                    bucket: (*self.bucket).clone(),
                    prefix: Some(prefix.to_string()),
                    page_token: page_token.clone(),
                    ..Default::default()
                })
                .await
                .map_err(|e| StorageError::Gcs {
                    key: prefix.to_string(),
                    message: e.to_string(),
                })?;
            if let Some(items) = resp.items {
                out.extend(items);
            }
            match resp.next_page_token {
                Some(t) if !t.is_empty() => page_token = Some(t),
                _ => break,
            }
        }
        Ok(out)
    }

    /// Enumerate archive objects with trusted storage creation times and generation tokens.
    pub async fn archive_objects_for_verifier(
        &self,
        prefix: &str,
    ) -> Result<Vec<ArchiveObject>, StorageError> {
        self.objects(prefix)
            .await?
            .into_iter()
            .map(|object| {
                let metadata_error =
                    || StorageError::Unsupported("archive verifier object metadata is invalid");
                let generation = u64::try_from(object.generation)
                    .ok()
                    .filter(|generation| *generation > 0)
                    .ok_or_else(metadata_error)?;
                let time = object.time_created.ok_or_else(metadata_error)?;
                let created_at =
                    chrono::DateTime::from_timestamp(time.unix_timestamp(), time.nanosecond())
                        .ok_or_else(metadata_error)?;
                Ok(ArchiveObject {
                    key: object.name,
                    generation,
                    created_at,
                })
            })
            .collect()
    }

    /// Reader/control-plane operation. Never call from a create-only writer.
    /// Returns bucket metadata for independent project/UBLA/retention verification.
    pub async fn archive_policy_for_verifier(&self) -> Result<serde_json::Value, StorageError> {
        let bucket = self
            .client
            .get_bucket(&GetBucketRequest {
                bucket: (*self.bucket).clone(),
                ..Default::default()
            })
            .await
            .map_err(|_| {
                StorageError::Unsupported("archive verifier bucket metadata unavailable")
            })?;
        serde_json::to_value(bucket)
            .map_err(|_| StorageError::Unsupported("archive verifier bucket metadata is invalid"))
    }

    /// Resolve a known immutable attempt key using verifier credentials only.
    pub async fn archive_generation_for_verifier(&self, key: &str) -> Result<u64, StorageError> {
        let object = self
            .client
            .get_object(&GetObjectRequest {
                bucket: (*self.bucket).clone(),
                object: key.to_owned(),
                ..Default::default()
            })
            .await
            .map_err(|_| StorageError::Unsupported("archive verifier inventory unavailable"))?;
        u64::try_from(object.generation)
            .ok()
            .filter(|generation| *generation > 0)
            .ok_or(StorageError::Unsupported(
                "archive verifier generation invalid",
            ))
    }

    /// Strict archive operations honor ADC failure instead of switching to an
    /// ambient operator gcloud identity. Writer/verifier use separate ADC bindings.
    pub async fn archive_from_adc(bucket: String) -> Result<Self, StorageError> {
        let client_config = ClientConfig::default().with_auth().await.map_err(|_| {
            StorageError::Unsupported("archive ADC unavailable; identity fallback is forbidden")
        })?;
        Ok(Self {
            client: Arc::new(GcsClient::new(client_config)),
            bucket: Arc::new(bucket),
            emulator: false,
        })
    }

    /// GKE source identity uses only the metadata server; ADC files and CLI fallback are excluded.
    pub async fn archive_from_gke_metadata(bucket: String) -> Result<Self, StorageError> {
        Ok(Self {
            client: Arc::new(GcsClient::new(archive_identity::configuration().await?)),
            bucket: Arc::new(bucket),
            emulator: false,
        })
    }

    /// Explicit source-store credentials; never changes process ADC or falls back to gcloud.
    pub async fn archive_from_credentials(
        bucket: String,
        path: &std::path::Path,
    ) -> Result<Self, StorageError> {
        let refused = || StorageError::Unsupported("sealed source credentials unavailable");
        if !path.is_absolute()
            || std::fs::metadata(path).map_err(|_| refused())?.len() > 1024 * 1024
        {
            return Err(refused());
        }
        if std::env::var_os("GOOGLE_APPLICATION_CREDENTIALS").is_some_and(|writer| {
            std::fs::canonicalize(writer).ok() == std::fs::canonicalize(path).ok()
        }) {
            return Err(StorageError::Unsupported(
                "source and destination credential files must differ",
            ));
        }
        let file = tokio::fs::File::open(path).await.map_err(|_| refused())?;
        let mut bytes = Vec::new();
        file.take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| refused())?;
        if bytes.len() > 1024 * 1024 {
            return Err(refused());
        }
        let credentials: google_cloud_auth::credentials::CredentialsFile =
            serde_json::from_slice(&bytes).map_err(|_| refused())?;
        let config = ClientConfig::default()
            .with_credentials(credentials)
            .await
            .map_err(|_| refused())?;
        Ok(Self {
            client: Arc::new(GcsClient::new(config)),
            bucket: Arc::new(bucket),
            emulator: false,
        })
    }

    /// Query the permissions effective for this client, including inherited grants.
    pub async fn archive_object_permissions(&self) -> Result<Vec<String>, StorageError> {
        use google_cloud_storage::http::buckets::test_iam_permissions::TestIamPermissionsRequest;
        let request = TestIamPermissionsRequest {
            resource: self.bucket.to_string(),
            permissions: [
                "create", "get", "list", "update", "delete", "move", "restore",
            ]
            .map(|action| format!("storage.objects.{action}"))
            .to_vec(),
        };
        self.client
            .test_iam_permissions(&request)
            .await
            .map(|result| result.permissions)
            .map_err(|_| {
                StorageError::Unsupported("could not verify effective Git archive permissions")
            })
    }

    /// Source/verifier read: reject oversized metadata before downloading an exact generation.
    pub async fn archive_read_bounded(
        &self,
        key: &str,
        generation: Option<u64>,
        limit: usize,
    ) -> Result<VersionedObject, StorageError> {
        let refused = || StorageError::Unsupported("bounded archive source read refused");
        let requested = generation
            .map(i64::try_from)
            .transpose()
            .map_err(|_| refused())?;
        if requested.is_some_and(|value| value <= 0) {
            return Err(refused());
        }
        let mut request = GetObjectRequest {
            bucket: (*self.bucket).clone(),
            object: key.to_owned(),
            generation: requested,
            ..Default::default()
        };
        let metadata = self
            .client
            .get_object(&request)
            .await
            .map_err(|error| map_gcs_error(&error, key))?;
        let size = usize::try_from(metadata.size).map_err(|_| refused())?;
        let generation = u64::try_from(metadata.generation).map_err(|_| refused())?;
        if size > limit
            || generation == 0
            || requested.is_some_and(|value| value != metadata.generation)
        {
            return Err(refused());
        }
        request.generation = Some(metadata.generation);
        let bytes = self
            .client
            .download_object(&request, &Range::default())
            .await
            .map_err(|error| map_gcs_error(&error, key))?;
        if bytes.len() != size || bytes.len() > limit {
            return Err(refused());
        }
        Ok(VersionedObject {
            object: StoredObject {
                modified: None,
                key: key.to_owned(),
                bytes,
                content_type: metadata
                    .content_type
                    .unwrap_or_else(|| "application/octet-stream".into()),
            },
            generation,
        })
    }

    pub async fn new_from_config(cfg: GcsStorageConfig) -> Result<Self, StorageError> {
        // If an endpoint override is set (emulator), skip auth entirely —
        // this branch must never touch ADC discovery or the metadata
        // server. Otherwise authenticate, ADC first.
        let (client_config, credentials) = if let Some(endpoint) = cfg.endpoint.clone() {
            (
                ClientConfig {
                    storage_endpoint: endpoint,
                    ..ClientConfig::default()
                }
                .anonymous(),
                GcsCredentials::Anonymous,
            )
        } else {
            let adc = ClientConfig::default()
                .with_auth()
                .await
                .map_err(|e| e.to_string());
            authenticated_config(adc, crate::gcloud::probe)?
        };

        Ok(Self {
            client: Arc::new(GcsClient::new(client_config)),
            bucket: Arc::new(cfg.bucket),
            emulator: credentials == GcsCredentials::Anonymous,
        })
    }
}

/// Pick the authenticated client config: ADC first, the `gcloud` CLI second.
///
/// `google-cloud-auth` rejects the `external_account` credential file that
/// Workload Identity Federation writes, which is how every
/// `publish-cli-archives` job in release 26.8.12 failed with `unsupported
/// account external_account` — in a job that had already authenticated
/// `gcloud` from that same file. When ADC refuses, ask `gcloud` for the
/// bearer it is holding instead of failing the command.
///
/// Both inputs are parameters rather than calls so the selection is
/// testable without ambient GCP credentials: `adc` is the outcome of
/// `ClientConfig::with_auth`, and `gcloud_probe` reports whether the CLI
/// can mint a token right now.
fn authenticated_config(
    adc: Result<ClientConfig, String>,
    gcloud_probe: impl FnOnce() -> anyhow::Result<()>,
) -> Result<(ClientConfig, GcsCredentials), StorageError> {
    let adc_error = match adc {
        Ok(config) => return Ok((config, GcsCredentials::Adc)),
        Err(adc_error) => adc_error,
    };
    // Probe rather than trust: an absent or logged-out `gcloud` must
    // surface here, with the ADC error still attached, instead of as an
    // opaque 401 on the first upload.
    gcloud_probe().map_err(|gcloud_error| StorageError::Gcs {
        key: "<auth>".into(),
        message: format!(
            "{adc_error}; `gcloud auth print-access-token` is not usable either: {gcloud_error:#}"
        ),
    })?;
    eprintln!(
        "==> Application Default Credentials unavailable ({adc_error}); \
         using `gcloud auth print-access-token` instead"
    );
    Ok((
        ClientConfig {
            // A token-only identity: `default_sign_by` and
            // `default_google_access_id` stay unset, so this client can call
            // the JSON API but cannot locally sign a V4 URL. Every caller on
            // this path is an upload, and the alternative here is no client at
            // all.
            token_source_provider: Some(Box::new(crate::gcloud::GcloudTokenSourceProvider)),
            ..ClientConfig::default()
        },
        GcsCredentials::GcloudCli,
    ))
}

#[async_trait]
impl StorageService for GcsStorage {
    async fn put(&self, key: &str, bytes: &[u8], content_type: &str) -> Result<(), StorageError> {
        let mut media = Media::new(key.to_string());
        media.content_type = content_type.to_string().into();
        self.client
            .upload_object(
                &UploadObjectRequest {
                    bucket: (*self.bucket).clone(),
                    ..Default::default()
                },
                bytes.to_vec(),
                &UploadType::Simple(media),
            )
            .await
            .map_err(|e| StorageError::Gcs {
                key: key.to_string(),
                message: e.to_string(),
            })?;
        Ok(())
    }

    async fn put_cached(
        &self,
        key: &str,
        bytes: &[u8],
        content_type: &str,
        cache_control: &str,
    ) -> Result<(), StorageError> {
        // A `Simple` upload (`Media`) carries no place for the
        // `Cache-Control` header. The crate's `Multipart` upload would,
        // but in google-cloud-storage 0.24 it sends the request as
        // `multipart/form-data` (reqwest's default), which the GCS JSON
        // upload API rejects — verified against a real bucket. So upload
        // the bytes via the proven simple path, then PATCH the object's
        // metadata to set `Cache-Control`. The brief window where the
        // object carries GCS's default cache directive is harmless for a
        // deploy that re-uploads the whole tree.
        self.put(key, bytes, content_type).await?;
        match self
            .client
            .patch_object(&PatchObjectRequest {
                bucket: (*self.bucket).clone(),
                object: key.to_string(),
                metadata: Some(Object {
                    cache_control: Some(cache_control.to_string()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .await
        {
            Ok(_) => Ok(()),
            // The crate decodes the PATCH body only after a 2xx status
            // check, so a decode failure means the server accepted the
            // request — only the response shape was unexpected.
            // a test endpoint answers with its internal object shape
            // (no `etag`, `selfLink`, …), which the typed `Object`
            // decode rejects; real GCS returns a full `storage#object`
            // and never takes this branch. "Accepted" is not proof the
            // directive landed, so read the metadata back (GET
            // responses decode against both servers) and require the
            // requested `Cache-Control` before reporting success.
            Err(GcsHttpError::HttpClient(e)) if e.is_decode() => {
                let object = self
                    .client
                    .get_object(&GetObjectRequest {
                        bucket: (*self.bucket).clone(),
                        object: key.to_string(),
                        ..Default::default()
                    })
                    .await
                    .map_err(|e| map_gcs_error(&e, key))?;
                if object.cache_control.as_deref() == Some(cache_control) {
                    Ok(())
                } else {
                    Err(StorageError::Gcs {
                        key: key.to_string(),
                        message: format!(
                            "metadata PATCH returned 2xx with an undecodable body and the \
                             read-back shows cache-control {:?}, not the requested {cache_control:?}",
                            object.cache_control
                        ),
                    })
                }
            }
            Err(e) => Err(StorageError::Gcs {
                key: key.to_string(),
                message: e.to_string(),
            }),
        }
    }

    async fn get(&self, key: &str) -> Result<StoredObject, StorageError> {
        let metadata = self
            .client
            .get_object(&GetObjectRequest {
                bucket: (*self.bucket).clone(),
                object: key.to_string(),
                ..Default::default()
            })
            .await
            .map_err(|e| map_gcs_error(&e, key))?;
        let bytes = self
            .client
            .download_object(
                &GetObjectRequest {
                    bucket: (*self.bucket).clone(),
                    object: key.to_string(),
                    ..Default::default()
                },
                &Range::default(),
            )
            .await
            .map_err(|e| map_gcs_error(&e, key))?;
        Ok(StoredObject {
            modified: metadata.updated.map(std::time::SystemTime::from),
            key: key.to_string(),
            bytes,
            content_type: metadata
                .content_type
                .unwrap_or_else(|| "application/octet-stream".into()),
        })
    }

    async fn put_immutable(
        &self,
        key: &str,
        bytes: &[u8],
        content_type: &str,
    ) -> Result<ImmutableObject, StorageError> {
        let mut media = Media::new(key.to_string());
        media.content_type = content_type.to_string().into();
        media.content_length = Some(u64::try_from(bytes.len()).map_err(|_| StorageError::Gcs {
            key: key.to_string(),
            message: "object size exceeds supported range".into(),
        })?);
        let object = self
            .client
            .upload_object(
                &UploadObjectRequest {
                    bucket: (*self.bucket).clone(),
                    if_generation_match: Some(0),
                    ..Default::default()
                },
                bytes.to_vec(),
                &UploadType::Simple(media),
            )
            .await
            .map_err(|e| map_gcs_error(&e, key))?;
        let generation = u64::try_from(object.generation).map_err(|_| StorageError::Gcs {
            key: key.to_string(),
            message: "create-only upload returned no valid generation".into(),
        })?;
        if generation == 0 {
            return Err(StorageError::Gcs {
                key: key.to_string(),
                message: "create-only upload returned a zero generation".into(),
            });
        }
        let size_bytes = u64::try_from(object.size).map_err(|_| StorageError::Gcs {
            key: key.to_string(),
            message: "create-only upload returned no valid object size".into(),
        })?;
        if size_bytes != bytes.len() as u64 {
            return Err(StorageError::Gcs {
                key: key.to_string(),
                message: "create-only upload returned a mismatched object size".into(),
            });
        }
        Ok(ImmutableObject {
            generation,
            size_bytes,
        })
    }

    async fn get_generation(
        &self,
        key: &str,
        generation: u64,
    ) -> Result<VersionedObject, StorageError> {
        if generation == 0 {
            return Err(StorageError::Gcs {
                key: key.to_string(),
                message: "object generation must be positive".into(),
            });
        }
        let generation_i64 = i64::try_from(generation).map_err(|_| StorageError::Gcs {
            key: key.to_string(),
            message: "object generation exceeds supported range".into(),
        })?;
        let request = GetObjectRequest {
            bucket: (*self.bucket).clone(),
            object: key.to_string(),
            generation: Some(generation_i64),
            ..Default::default()
        };
        let metadata = self
            .client
            .get_object(&request)
            .await
            .map_err(|e| map_gcs_error(&e, key))?;
        if metadata.generation != generation_i64 {
            return Err(StorageError::Gcs {
                key: key.to_string(),
                message: "generation-pinned read returned a different generation".into(),
            });
        }
        let bytes = self
            .client
            .download_object(&request, &Range::default())
            .await
            .map_err(|e| map_gcs_error(&e, key))?;
        if u64::try_from(metadata.size).ok() != Some(bytes.len() as u64) {
            return Err(StorageError::Gcs {
                key: key.to_string(),
                message: "generation-pinned read returned a truncated object".into(),
            });
        }
        Ok(VersionedObject {
            object: StoredObject {
                modified: None,
                key: key.to_string(),
                bytes,
                content_type: metadata
                    .content_type
                    .unwrap_or_else(|| "application/octet-stream".into()),
            },
            generation,
        })
    }

    /// Probe the bucket's retention policy through the JSON API's
    /// bucket-get (`Client` derefs to the raw [`google_cloud_storage::http::StorageClient`]).
    /// A bucket with a locked policy cannot replace or delete its objects —
    /// including by a compromised credential — so every writer on this
    /// handle must be create-only. An absent policy reads as unlocked; a
    /// failed probe propagates and fails the run (never silently unlocked).
    async fn retention_locked(&self) -> Result<bool, StorageError> {
        let bucket = self
            .client
            .get_bucket(&GetBucketRequest {
                bucket: (*self.bucket).clone(),
                ..Default::default()
            })
            .await
            .map_err(|e| StorageError::Gcs {
                key: "<bucket-policy>".into(),
                message: format!("probe the bucket retention policy: {e}"),
            })?;
        Ok(bucket
            .retention_policy
            .is_some_and(|policy| policy.is_locked.unwrap_or(false)))
    }

    /// The bucket's owning project number, from the same bucket-get the
    /// retention probe uses. GCS reports the number only — never the
    /// project id — to a storage-scoped credential, which is why
    /// [`crate::archives_project`] compares numbers (or contrasts against
    /// the deployment project's number) instead of ids.
    async fn bucket_project_number(&self) -> Result<i64, StorageError> {
        let bucket = self
            .client
            .get_bucket(&GetBucketRequest {
                bucket: (*self.bucket).clone(),
                ..Default::default()
            })
            .await
            .map_err(|e| StorageError::Gcs {
                key: "<archive-project>".into(),
                message: format!("probe the bucket's owning project: {e}"),
            })?;
        Ok(bucket.project_number)
    }

    async fn head(&self, key: &str) -> Result<Option<crate::ObjectHead>, StorageError> {
        match self
            .client
            .get_object(&GetObjectRequest {
                bucket: (*self.bucket).clone(),
                object: key.to_string(),
                ..Default::default()
            })
            .await
        {
            Ok(object) => Ok(Some(crate::ObjectHead {
                size_bytes: u64::try_from(object.size).unwrap_or(0),
            })),
            Err(error) => match map_gcs_error(&error, key) {
                StorageError::NotFound(_) => Ok(None),
                other => Err(other),
            },
        }
    }

    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.client
            .delete_object(&DeleteObjectRequest {
                bucket: (*self.bucket).clone(),
                object: key.to_string(),
                ..Default::default()
            })
            .await
            .map_err(|e| StorageError::Gcs {
                key: key.to_string(),
                message: e.to_string(),
            })?;
        Ok(())
    }

    async fn list(&self, prefix: &str) -> Result<Vec<crate::ObjectListing>, StorageError> {
        Ok(self
            .objects(prefix)
            .await?
            .into_iter()
            .map(|object| crate::ObjectListing {
                key: object.name,
                size_bytes: u64::try_from(object.size).unwrap_or(0),
            })
            .collect())
    }

    async fn signed_url(&self, key: &str, expires_in: Duration) -> Result<String, StorageError> {
        // The anonymous emulator client (a test endpoint) has no
        // signing identity; report `Unsupported` so callers stream
        // the bytes through the app instead of failing the request.
        if self.emulator {
            return Err(StorageError::Unsupported(
                "signed URLs against an emulator endpoint",
            ));
        }
        // V4 signed URL caps at 7 days; the caller picks the window.
        let opts = SignedURLOptions {
            expires: expires_in,
            ..SignedURLOptions::default()
        };
        self.client
            .signed_url(&self.bucket, key, None, None, opts)
            .await
            .map_err(|e| StorageError::Gcs {
                key: key.to_string(),
                message: e.to_string(),
            })
    }
}

/// Translate a `google_cloud_storage::http::Error` into `StorageError`.
/// 404 / "No such object" → `NotFound`; everything else → `Gcs`.
/// The string fallback covers proxy / emulator paths that may surface
/// the response code only in the `message` field of the
/// `ErrorResponse` rather than the structured `.code` field.
fn map_gcs_error(e: &GcsHttpError, key: &str) -> StorageError {
    if let GcsHttpError::Response(resp) = e {
        if resp.code == 404 {
            return StorageError::NotFound(key.to_string());
        }
    }
    let msg = e.to_string();
    if msg.contains("No such object") || msg.contains("404") {
        return StorageError::NotFound(key.to_string());
    }
    StorageError::Gcs {
        key: key.to_string(),
        message: msg,
    }
}

#[cfg(test)]
mod tests {
    use super::{authenticated_config, ClientConfig, GcsCredentials, GcsStorage, GcsStorageConfig};
    use crate::{StorageError, StorageService};
    use std::time::Duration;

    /// The exact message `google-cloud-auth` 0.17 produces for the
    /// `external_account` credential file `google-github-actions/auth`
    /// writes for Workload Identity Federation.
    const WIF_REJECTION: &str = "unsupported account external_account";

    #[test]
    fn working_adc_is_used_as_is() {
        // The ordinary path — a GKE pod's metadata server, a developer's
        // `application-default login`. Nothing shells out.
        let (_config, credentials) = authenticated_config(Ok(ClientConfig::default()), || {
            panic!("gcloud must not be probed when ADC succeeded")
        })
        .unwrap();
        assert_eq!(credentials, GcsCredentials::Adc);
    }

    #[test]
    fn a_wif_credential_falls_back_to_the_gcloud_cli() {
        // Every `publish-cli-archives` job in release 26.8.12 died here.
        // `gcloud` in that job is authenticated from the very file ADC
        // refused, so the fallback is a credential that already works.
        let (config, credentials) =
            authenticated_config(Err(WIF_REJECTION.into()), || Ok(())).unwrap();
        assert_eq!(credentials, GcsCredentials::GcloudCli);
        assert!(
            config.token_source_provider.is_some(),
            "the fallback client must carry a token source, not go anonymous"
        );
        assert_eq!(
            config.storage_endpoint,
            ClientConfig::default().storage_endpoint,
            "the fallback changes the credential only, never the endpoint"
        );
    }

    #[test]
    fn both_credentials_failing_names_both_causes() {
        // A developer box with neither ADC nor a logged-in `gcloud`. The
        // error has to name both, or the fallback turns a legible ADC
        // failure into a mystery.
        let err = authenticated_config(Err(WIF_REJECTION.into()), || {
            Err(anyhow::anyhow!(
                "You do not currently have an active account"
            ))
        })
        .unwrap_err();
        let StorageError::Gcs { key, message } = &err else {
            panic!("got {err:?}")
        };
        assert_eq!(key, "<auth>");
        assert!(message.contains(WIF_REJECTION), "got {message}");
        assert!(
            message.contains("You do not currently have an active account"),
            "got {message}"
        );
    }

    #[tokio::test]
    async fn an_endpoint_override_stays_anonymous() {
        // The emulator branch must not consult ADC or `gcloud` at all —
        // the KIND tier has no GCP credentials and must not wait on a
        // metadata-server probe.
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some("http://localhost:30443".into()),
        })
        .await
        .unwrap();
        assert!(
            storage.emulator,
            "an endpoint override selects the anonymous, unsigned client"
        );
    }

    #[test]
    fn gcs_config_reports_missing_bucket() {
        let err = GcsStorageConfig::from_lookup(|_| None).unwrap_err();
        assert!(
            matches!(
                err,
                StorageError::MissingEnv("NAVIGATOR_DOCUMENTS_BUCKET or NAVIGATOR_STORAGE_BUCKET")
            ),
            "got {err:?}",
        );
    }

    #[test]
    fn gcs_config_reads_endpoint_override() {
        use std::collections::HashMap;
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_STORAGE_BUCKET", "navigator"),
            ("NAVIGATOR_STORAGE_ENDPOINT", "http://test-storage:4443"),
        ]);
        let cfg = GcsStorageConfig::from_lookup(|k| map.get(k).map(|s| (*s).to_string())).unwrap();
        assert_eq!(cfg.bucket, "navigator");
        assert_eq!(cfg.endpoint.as_deref(), Some("http://test-storage:4443"));
    }

    #[test]
    fn empty_endpoint_is_treated_as_unset() {
        use std::collections::HashMap;
        // A K8s env var declared with no `value:` arrives as `""`. It
        // must NOT select the emulator branch — otherwise the GCS
        // backend builds host-less URLs and every request fails with a
        // reqwest "builder error" before hitting the network.
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_DOCUMENTS_BUCKET", "proj-documents"),
            ("NAVIGATOR_STORAGE_ENDPOINT", ""),
        ]);
        let cfg = GcsStorageConfig::from_lookup(|k| map.get(k).map(|s| (*s).to_string())).unwrap();
        assert_eq!(cfg.endpoint, None, "empty endpoint must resolve to None");
    }

    #[test]
    fn documents_bucket_takes_precedence_over_storage_bucket() {
        use std::collections::HashMap;
        // `web` sets both vars (the generic one may linger from a
        // previous config); the documents-specific one must win so
        // client blobs never land in whatever `STORAGE_BUCKET` named.
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_DOCUMENTS_BUCKET", "proj-documents"),
            ("NAVIGATOR_STORAGE_BUCKET", "proj-assets"),
        ]);
        let cfg = GcsStorageConfig::from_lookup(|k| map.get(k).map(|s| (*s).to_string())).unwrap();
        assert_eq!(cfg.bucket, "proj-documents");
    }

    #[test]
    fn falls_back_to_storage_bucket_when_documents_unset() {
        use std::collections::HashMap;
        // `archives` / KIND / the `navigator` CLI sets only the generic var; the
        // fallback keeps them resolving their own bucket unchanged.
        let map: HashMap<&str, &str> =
            HashMap::from([("NAVIGATOR_STORAGE_BUCKET", "proj-exports")]);
        let cfg = GcsStorageConfig::from_lookup(|k| map.get(k).map(|s| (*s).to_string())).unwrap();
        assert_eq!(cfg.bucket, "proj-exports");
    }

    #[test]
    fn assets_lane_prefers_assets_bucket_and_ignores_documents_bucket() {
        use std::collections::HashMap;
        // The fill path pulls blank government forms from the PUBLIC
        // assets bucket; the private documents bucket must never shadow
        // it, even on a pod that sets all three vars.
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_ASSETS_BUCKET", "proj-assets"),
            ("NAVIGATOR_DOCUMENTS_BUCKET", "proj-documents"),
            ("NAVIGATOR_STORAGE_BUCKET", "navigator"),
        ]);
        let cfg =
            GcsStorageConfig::assets_from_lookup(|k| map.get(k).map(|s| (*s).to_string())).unwrap();
        assert_eq!(cfg.bucket, "proj-assets");
        // KIND/dev single-bucket topology: only the generic var is set.
        let map: HashMap<&str, &str> = HashMap::from([("NAVIGATOR_STORAGE_BUCKET", "navigator")]);
        let cfg =
            GcsStorageConfig::assets_from_lookup(|k| map.get(k).map(|s| (*s).to_string())).unwrap();
        assert_eq!(cfg.bucket, "navigator");
        let err = GcsStorageConfig::assets_from_lookup(|_| None).unwrap_err();
        assert!(matches!(
            err,
            StorageError::MissingEnv("NAVIGATOR_ASSETS_BUCKET or NAVIGATOR_STORAGE_BUCKET")
        ));
    }

    #[test]
    fn exports_lane_ignores_documents_bucket_on_a_shared_pod() {
        use std::collections::HashMap;
        // The worker carries BOTH vars: DOCUMENTS for the render lane,
        // STORAGE for the exports lane. The exports resolver must pin to
        // STORAGE_BUCKET so nightly Parquet never follows the document
        // preference into the documents bucket. (The default `from_lookup`
        // on the same map resolves to documents — proving the two lanes
        // split.)
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_DOCUMENTS_BUCKET", "proj-documents"),
            ("NAVIGATOR_STORAGE_BUCKET", "proj-exports"),
        ]);
        let lookup = |k: &str| map.get(k).map(|s| (*s).to_string());
        let exports = GcsStorageConfig::exports_from_lookup(lookup).unwrap();
        assert_eq!(exports.bucket, "proj-exports");
        let documents = GcsStorageConfig::from_lookup(lookup).unwrap();
        assert_eq!(documents.bucket, "proj-documents");
    }

    /// A minimal but fully decodable `storage#object` resource — every
    /// field the crate's typed `Object` requires on deserialize
    /// (`selfLink`, `mediaLink`, `name`, `id`, `bucket`, and the
    /// string-encoded int64s `generation`/`metageneration`).
    fn object_json(key: &str, cache_control: Option<&str>) -> serde_json::Value {
        let mut obj = serde_json::json!({
            "kind": "storage#object",
            "selfLink": format!("http://mock/storage/v1/b/navigator/o/{key}"),
            "mediaLink": format!("http://mock/download/storage/v1/b/navigator/o/{key}?alt=media"),
            "name": key,
            "id": format!("navigator/{key}/1"),
            "bucket": "navigator",
            "generation": "1",
            "metageneration": "1",
            "size": "4",
        });
        if let Some(cc) = cache_control {
            obj["cacheControl"] = cc.into();
        }
        obj
    }

    #[tokio::test]
    async fn immutable_upload_is_create_only_and_returns_the_generation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let mut response = object_json("archive.bundle", None);
        response["generation"] = "17".into();
        Mock::given(method("POST"))
            .and(path("/upload/storage/v1/b/navigator/o"))
            .and(query_param("ifGenerationMatch", "0"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        let created = storage
            .put_immutable("archive.bundle", b"data", "application/x-git-bundle")
            .await?;
        assert_eq!(created.generation, 17);
        assert_eq!(created.size_bytes, 4);
        Ok(())
    }

    #[tokio::test]
    async fn generation_read_pins_both_metadata_and_bytes_to_the_requested_version(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path, query_param, query_param_is_missing};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let mut old = object_json("archive.bundle", None);
        old["generation"] = "17".into();
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/archive.bundle"))
            .and(query_param("generation", "17"))
            .and(query_param_is_missing("alt"))
            .respond_with(ResponseTemplate::new(200).set_body_json(old))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/archive.bundle"))
            .and(query_param("generation", "17"))
            .and(query_param("alt", "media"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"data".to_vec()))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        let downloaded = storage.get_generation("archive.bundle", 17).await?;
        assert_eq!(downloaded.generation, 17);
        assert_eq!(downloaded.object.bytes, b"data");
        Ok(())
    }

    #[tokio::test]
    async fn immutable_collision_fails_without_an_overwriting_request() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/upload/storage/v1/b/navigator/o"))
            .and(query_param("ifGenerationMatch", "0"))
            .respond_with(ResponseTemplate::new(412))
            .expect(1)
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await
        .expect("anonymous fake endpoint config");
        assert!(storage
            .put_immutable("archive.bundle", b"data", "application/x-git-bundle")
            .await
            .is_err());
    }

    #[tokio::test]
    async fn generation_read_rejects_truncated_bytes() -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path, query_param, query_param_is_missing};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let mut metadata = object_json("archive.bundle", None);
        metadata["generation"] = "17".into();
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/archive.bundle"))
            .and(query_param("generation", "17"))
            .and(query_param_is_missing("alt"))
            .respond_with(ResponseTemplate::new(200).set_body_json(metadata))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/archive.bundle"))
            .and(query_param("generation", "17"))
            .and(query_param("alt", "media"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"dat".to_vec()))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        assert!(storage.get_generation("archive.bundle", 17).await.is_err());
        Ok::<(), Box<dyn std::error::Error>>(())
    }

    #[tokio::test]
    async fn generation_read_rejects_missing_generation_and_zero_without_fallback(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path, query_param, query_param_is_missing};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let mut metadata = object_json("archive.bundle", None);
        metadata
            .as_object_mut()
            .expect("JSON object")
            .remove("generation");
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/archive.bundle"))
            .and(query_param("generation", "17"))
            .and(query_param_is_missing("alt"))
            .respond_with(ResponseTemplate::new(200).set_body_json(metadata))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        assert!(storage.get_generation("archive.bundle", 17).await.is_err());
        assert!(storage.get_generation("archive.bundle", 0).await.is_err());
        assert_eq!(
            server.received_requests().await.unwrap_or_default().len(),
            1,
            "zero must be rejected before any unpinned request"
        );
        Ok(())
    }

    /// A complete typed-`Bucket` body: the probe deserializes through
    /// `gcloud_storage`'s model, whose required fields (`id`,
    /// `projectNumber`, `metageneration`, `location`, `locationType`,
    /// `storageClass`, `etag`, `requesterPays`) mirror the JSON API's
    /// bucket resource.
    fn bucket_body(retention: Option<serde_json::Value>) -> serde_json::Value {
        let mut body = serde_json::json!({
            "id": "navigator",
            "name": "navigator",
            "projectNumber": "123456789",
            "metageneration": "1",
            "location": "US",
            "locationType": "multi-region",
            "storageClass": "STANDARD",
            "etag": "CAE=",
            "requesterPays": false,
        });
        if let Some(policy) = retention {
            body["retentionPolicy"] = policy;
        }
        body
    }

    /// A bucket with a locked retention policy answers `retention_locked`
    /// true — the condition that selects create-only writes upstream.
    #[tokio::test]
    async fn retention_probe_reports_a_locked_bucket_policy(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator"))
            .respond_with(ResponseTemplate::new(200).set_body_json(bucket_body(Some(
                serde_json::json!({
                    "retentionPeriod": "788940000",
                    "isLocked": true
                }),
            ))))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        assert!(storage.retention_locked().await?);
        Ok(())
    }

    /// A policy that exists but is not yet locked still admits the
    /// overwrite lane — locking is what makes replacement impossible.
    #[tokio::test]
    async fn retention_probe_reports_an_unlocked_policy_as_unlocked(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator"))
            .respond_with(ResponseTemplate::new(200).set_body_json(bucket_body(Some(
                serde_json::json!({
                    "retentionPeriod": "3600",
                    "isLocked": false
                }),
            ))))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        assert!(!storage.retention_locked().await?);
        Ok(())
    }

    /// No policy at all — the documented in-project shape — reads as
    /// unlocked, preserving the existing overwrite semantics.
    #[tokio::test]
    async fn retention_probe_reports_an_absent_policy_as_unlocked(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator"))
            .respond_with(ResponseTemplate::new(200).set_body_json(bucket_body(None)))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        assert!(!storage.retention_locked().await?);
        Ok(())
    }

    /// A failed probe is an error, never a silent "unlocked": overwriting
    /// on an unprobeable locked bucket is the failure this seam exists to
    /// prevent.
    #[tokio::test]
    async fn retention_probe_fails_closed_on_a_policy_error(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator"))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await?;
        assert!(storage.retention_locked().await.is_err());
        Ok(())
    }

    /// A mock GCS endpoint whose metadata PATCH answers 2xx with a body
    /// the typed decode rejects (the a test endpoint shape), and whose object
    /// GET reports `cache_control` — the two halves of `put_cached`'s
    /// tolerate-then-verify branch.
    async fn mock_gcs_with_undecodable_patch(
        cache_control_on_read: Option<&str>,
    ) -> wiremock::MockServer {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/upload/storage/v1/b/navigator/o"))
            .respond_with(ResponseTemplate::new(200).set_body_json(object_json("blank.pdf", None)))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/storage/v1/b/navigator/o/blank.pdf"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "name": "blank.pdf" })),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/blank.pdf"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(object_json("blank.pdf", cache_control_on_read)),
            )
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn put_cached_tolerates_undecodable_patch_when_read_back_confirms() {
        let server = mock_gcs_with_undecodable_patch(Some("public, max-age=60")).await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await
        .unwrap();
        storage
            .put_cached(
                "blank.pdf",
                b"%PDF",
                "application/pdf",
                "public, max-age=60",
            )
            .await
            .expect("2xx PATCH with undecodable body + confirming read-back is success");
    }

    #[tokio::test]
    async fn put_cached_fails_when_undecodable_patch_did_not_apply() {
        // Same undecodable 2xx PATCH, but the read-back shows the
        // directive never landed — `put_cached` must NOT claim success.
        let server = mock_gcs_with_undecodable_patch(None).await;
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await
        .unwrap();
        let err = storage
            .put_cached(
                "blank.pdf",
                b"%PDF",
                "application/pdf",
                "public, max-age=60",
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err, StorageError::Gcs { message, .. } if message.contains("read-back")),
            "got {err:?}"
        );
    }

    #[tokio::test]
    async fn signed_url_is_unsupported_against_an_emulator_endpoint() {
        // The KIND dev loop runs the GCS backend against a test endpoint,
        // which has no signing identity. `signed_url` must report
        // `Unsupported` (so `web` streams the bytes) instead of a signer
        // error the caller treats as a 500.
        let storage = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some("http://localhost:30443".into()),
        })
        .await
        .unwrap();
        let err = storage
            .signed_url("notations/x/document.pdf", Duration::from_mins(1))
            .await
            .unwrap_err();
        assert!(matches!(err, StorageError::Unsupported(_)), "got {err:?}");
    }

    #[test]
    fn archives_lane_resolves_its_dedicated_bucket() {
        use std::collections::HashMap;
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_ARCHIVES_BUCKET", "example-archives-staging"),
            ("NAVIGATOR_STORAGE_BUCKET", "worktree-exports"),
        ]);
        let cfg = GcsStorageConfig::archives_from_lookup(|key| {
            map.get(key).map(|value| (*value).to_string())
        })
        .unwrap();
        assert_eq!(cfg.bucket, "example-archives-staging");
    }

    #[test]
    fn archives_lane_requires_its_dedicated_bucket_with_no_fallback() {
        use std::collections::HashMap;
        // Even with the generic bucket AND the documents bucket set, the
        // archives lane must not borrow either — KIND provisions its own
        // dedicated bucket (ENG-214), so there is no confidentiality
        // boundary this lane may cross by falling back.
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_DOCUMENTS_BUCKET", "proj-documents"),
            ("NAVIGATOR_STORAGE_BUCKET", "worktree-exports"),
        ]);
        let error = GcsStorageConfig::archives_from_lookup(|key| {
            map.get(key).map(|value| (*value).to_string())
        })
        .unwrap_err();
        assert!(matches!(
            error,
            StorageError::MissingEnv("NAVIGATOR_ARCHIVES_BUCKET")
        ));
    }

    #[test]
    fn archives_lane_treats_the_empty_string_as_absent() {
        use std::collections::HashMap;
        let map: HashMap<&str, &str> = HashMap::from([
            ("NAVIGATOR_ARCHIVES_BUCKET", ""),
            ("NAVIGATOR_STORAGE_BUCKET", "worktree-exports"),
        ]);
        let error = GcsStorageConfig::archives_from_lookup(|key| {
            map.get(key).map(|value| (*value).to_string())
        })
        .unwrap_err();
        assert!(matches!(
            error,
            StorageError::MissingEnv("NAVIGATOR_ARCHIVES_BUCKET")
        ));
    }

    #[test]
    fn exports_lane_requires_storage_bucket() {
        // With only DOCUMENTS set, the exports lane has no bucket to fall
        // back to — it must error rather than silently borrow documents.
        let err = GcsStorageConfig::exports_from_lookup(|k| {
            (k == "NAVIGATOR_DOCUMENTS_BUCKET").then(|| "proj-documents".to_string())
        })
        .unwrap_err();
        assert!(matches!(err, StorageError::MissingEnv(_)), "got {err:?}");
    }
    #[tokio::test]
    async fn archive_source_read_bounds_before_download_and_pins_observed_generation() {
        use wiremock::matchers::{method, path, query_param, query_param_is_missing};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        let mut metadata = object_json("sealed.parquet", None);
        metadata["generation"] = "17".into();
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/sealed.parquet"))
            .and(query_param_is_missing("alt"))
            .respond_with(ResponseTemplate::new(200).set_body_json(metadata))
            .expect(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/storage/v1/b/navigator/o/sealed.parquet"))
            .and(query_param("alt", "media"))
            .and(query_param("generation", "17"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"data".to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let source = GcsStorage::new_from_config(GcsStorageConfig {
            bucket: "navigator".into(),
            endpoint: Some(server.uri()),
        })
        .await
        .unwrap();
        let object = source
            .archive_read_bounded("sealed.parquet", None, 4)
            .await
            .unwrap();
        assert_eq!(object.object.bytes, b"data");
        assert_eq!(object.generation, 17);
        assert!(source
            .archive_read_bounded("sealed.parquet", Some(17), 3)
            .await
            .is_err());
        assert!(source
            .archive_read_bounded("sealed.parquet", Some(0), 4)
            .await
            .is_err());
    }
    #[tokio::test]
    async fn archive_source_accepts_projected_token_federation_without_a_private_key() {
        use wiremock::matchers::{body_string_contains, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/synthetic-sts"))
            .and(body_string_contains("subject_token=synthetic-projected-jwt"))
            .and(body_string_contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "access_token":"synthetic-source-access-token","token_type":"Bearer","expires_in":3600
            })))
            .expect(1)
            .mount(&server).await;
        let storage = tempfile::tempdir().unwrap();
        let token = storage.path().join("projected-token");
        tokio::fs::write(&token, b"synthetic-projected-jwt")
            .await
            .unwrap();
        let credentials = storage.path().join("external-account.json");
        let configuration = serde_json::json!({
            "type":"external_account",
            "audience":"identitynamespace:synthetic-pool:synthetic-provider",
            "subject_token_type":"urn:ietf:params:oauth:token-type:jwt",
            "token_url":format!("{}/synthetic-sts",server.uri()),
            "credential_source":{"file":token,"format":{"type":"text"}}
        });
        tokio::fs::write(&credentials, serde_json::to_vec(&configuration).unwrap())
            .await
            .unwrap();
        assert!(
            GcsStorage::archive_from_credentials("example-sealed-source".into(), &credentials)
                .await
                .is_ok()
        );
        // A missing projected token must not become an ambient ADC identity.
        tokio::fs::remove_file(token).await.unwrap();
        let error =
            GcsStorage::archive_from_credentials("example-sealed-source".into(), &credentials)
                .await
                .err()
                .unwrap();
        assert_eq!(error.to_string(),"operation not supported on this storage backend: sealed source credentials unavailable");
    }

    #[tokio::test]
    async fn archive_source_credentials_are_explicit_bounded_and_never_fall_back() {
        let storage = tempfile::tempdir().unwrap();
        let path = storage.path().join("synthetic-source.json");
        tokio::fs::write(&path, b"synthetic invalid credential material")
            .await
            .unwrap();
        let error = GcsStorage::archive_from_credentials("example-sealed-source".into(), &path)
            .await
            .err()
            .unwrap();
        assert_eq!(error.to_string(),"operation not supported on this storage backend: sealed source credentials unavailable");
        tokio::fs::write(&path, vec![b'x'; 1024 * 1024 + 1])
            .await
            .unwrap();
        assert!(
            GcsStorage::archive_from_credentials("example-sealed-source".into(), &path)
                .await
                .is_err()
        );
        assert!(GcsStorage::archive_from_credentials(
            "example-sealed-source".into(),
            std::path::Path::new("relative-source.json")
        )
        .await
        .is_err());
    }
}

#[cfg(test)]
mod archive_identity_tests {
    use std::os::unix::fs::PermissionsExt as _;

    /// Invalid explicit ADC must not become a working, broader gcloud identity.
    #[tokio::test]
    async fn invalid_explicit_archive_adc_never_uses_an_available_operator_gcloud() {
        const CHILD: &str = "NAVIGATOR_ARCHIVE_ADC_CHILD";
        const TEST: &str = "gcs::archive_identity_tests::invalid_explicit_archive_adc_never_uses_an_available_operator_gcloud";
        if std::env::var_os(CHILD).is_some() {
            assert!(
                super::GcsStorage::archive_from_adc("synthetic-archive".into())
                    .await
                    .is_err()
            );
            return;
        }
        let root = tempfile::tempdir().unwrap();
        let credentials = root.path().join("invalid-adc.json");
        std::fs::write(&credentials, b"{synthetic-invalid-adc").unwrap();
        let gcloud = root.path().join("gcloud");
        std::fs::write(&gcloud, b"#!/bin/sh\nprintf invoked > \"$NAVIGATOR_GCLOUD_SENTINEL\"\nprintf 'synthetic-not-a-credential\\n'\n").unwrap();
        std::fs::set_permissions(&gcloud, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sentinel = root.path().join("operator-identity-used");
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .env_clear()
            // A coverage run measures the isolated child as well.
            .envs(std::env::vars_os().filter(|(key, _)| key == "LLVM_PROFILE_FILE"))
            .args(["--exact", TEST, "--nocapture"])
            .current_dir(root.path())
            .kill_on_drop(true)
            .env(CHILD, "1")
            .env("PATH", root.path())
            .env("GOOGLE_APPLICATION_CREDENTIALS", &credentials)
            .env("NAVIGATOR_GCLOUD_SENTINEL", &sentinel)
            .env("NAVIGATOR_FORBID_SURREAL", "1")
            .env("RUST_MIN_STACK", "33554432");
        let output = tokio::time::timeout(std::time::Duration::from_secs(10), child.output())
            .await
            .unwrap()
            .unwrap();
        assert!(
            output.status.success(),
            "isolated ADC rejection failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !sentinel.exists(),
            "archive auth must not probe/use the operator gcloud identity"
        );
    }
}
