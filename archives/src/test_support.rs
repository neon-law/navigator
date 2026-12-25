//! Storage test doubles for the archives crate.
//!
//! [`CollisionStorage`] reproduces a retention-locked bucket: create-only,
//! with plain writes and deletes as panics, because no archive code path may
//! reach them. Its `retention_locked` reports the lock, driving the
//! destination choice the way a real GCS bucket policy does.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;

use cloud::{
    ImmutableObject, ObjectHead, ObjectListing, StorageError, StorageService, StoredObject,
};

#[derive(Clone, Default)]
pub struct CollisionStorage {
    objects: Arc<Mutex<BTreeMap<String, Vec<u8>>>>,
    unlistable: bool,
    unwritable: bool,
}

impl CollisionStorage {
    /// A retention-locked bucket: `put_immutable` is create-only, and
    /// reaching for a plain `put` or a `delete` panics.
    #[must_use]
    pub fn locked() -> Arc<Self> {
        Arc::default()
    }

    /// The same bucket, refusing to be listed.
    #[must_use]
    pub fn unlistable() -> Self {
        Self {
            unlistable: true,
            ..Self::default()
        }
    }

    /// The same objects behind a bucket that refuses every write.
    #[must_use]
    pub fn unwritable(&self) -> Self {
        Self {
            unwritable: true,
            ..self.clone()
        }
    }

    /// Whether `key` is present — one step above probing the inner map in
    /// every assertion that names keys.
    #[must_use]
    pub fn contains(&self, key: &str) -> bool {
        self.objects.lock().unwrap().contains_key(key)
    }
}

#[async_trait]
impl StorageService for CollisionStorage {
    async fn put(&self, key: &str, _bytes: &[u8], _content_type: &str) -> Result<(), StorageError> {
        panic!("plain write to a retention-locked bucket: {key}");
    }

    async fn get(&self, key: &str) -> Result<StoredObject, StorageError> {
        self.objects
            .lock()
            .unwrap()
            .get(key)
            .cloned()
            .map(|bytes| StoredObject {
                modified: None,
                key: key.to_string(),
                bytes,
                content_type: "application/octet-stream".into(),
            })
            .ok_or_else(|| StorageError::NotFound(key.to_string()))
    }

    async fn put_immutable(
        &self,
        key: &str,
        bytes: &[u8],
        _content_type: &str,
    ) -> Result<ImmutableObject, StorageError> {
        if self.unwritable {
            return Err(StorageError::Unsupported("write"));
        }
        let mut objects = self.objects.lock().unwrap();
        if objects.contains_key(key) {
            return Err(StorageError::Unsupported(
                "create-only collision: object already exists",
            ));
        }
        objects.insert(key.to_string(), bytes.to_vec());
        Ok(ImmutableObject {
            generation: 1,
            size_bytes: bytes.len() as u64,
        })
    }

    /// No archive code path may delete on either lane — the double panics
    /// so a delete is a test failure at the call site.
    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        panic!("delete called on the archive test double: {key}");
    }

    /// Mirrors [`cloud::FsStorage`]: the double has no signing surface.
    async fn signed_url(
        &self,
        key: &str,
        _ttl: std::time::Duration,
    ) -> Result<String, StorageError> {
        let _ = key;
        Err(StorageError::Unsupported("signed URLs"))
    }

    async fn list(&self, prefix: &str) -> Result<Vec<ObjectListing>, StorageError> {
        if self.unlistable {
            return Err(StorageError::Unsupported("list"));
        }
        let objects = self.objects.lock().unwrap();
        Ok(objects
            .range(prefix.to_string()..)
            .take_while(|(key, _)| key.starts_with(prefix))
            .map(|(key, bytes)| ObjectListing {
                key: key.clone(),
                size_bytes: bytes.len() as u64,
            })
            .collect())
    }

    async fn head(&self, key: &str) -> Result<Option<ObjectHead>, StorageError> {
        Ok(self
            .objects
            .lock()
            .unwrap()
            .get(key)
            .map(|bytes| ObjectHead {
                size_bytes: bytes.len() as u64,
            }))
    }

    async fn retention_locked(&self) -> Result<bool, StorageError> {
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::CollisionStorage;
    use cloud::{StorageError, StorageService};

    #[tokio::test]
    async fn the_locked_double_is_create_only_reports_sizes_and_signs_nothing() {
        let storage = CollisionStorage::locked();
        storage
            .put_immutable("a/key", b"abc", "text/plain")
            .await
            .unwrap();
        assert!(storage
            .put_immutable("a/key", b"abcd", "text/plain")
            .await
            .is_err());
        assert_eq!(storage.head("a/key").await.unwrap().unwrap().size_bytes, 3);
        assert!(storage.head("a/other").await.unwrap().is_none());
        let unsigned = storage
            .signed_url("a/key", std::time::Duration::from_secs(1))
            .await;
        assert!(matches!(
            unsigned,
            Err(StorageError::Unsupported("signed URLs"))
        ));
    }

    #[tokio::test]
    #[should_panic(expected = "plain write to a retention-locked bucket: a/key")]
    async fn the_locked_double_panics_on_a_plain_write() {
        let _ = CollisionStorage::locked().put("a/key", b"", "").await;
    }

    #[tokio::test]
    #[should_panic(expected = "delete called on the archive test double: a/key")]
    async fn the_locked_double_panics_on_a_delete() {
        let _ = CollisionStorage::locked().delete("a/key").await;
    }
}
