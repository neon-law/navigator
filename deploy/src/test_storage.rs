//! An in-memory object store that never overwrites, for the archive and asset tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use cloud::{ObjectListing, StorageError, StorageService, StoredObject};

#[derive(Clone)]
pub(crate) struct MemoryStorage {
    pub(crate) bytes: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    /// The generation every object is created at.
    pub(crate) generation: u64,
    /// When set, a read answers for any requested generation and reports this one.
    pub(crate) reported_generation: Option<u64>,
    pub(crate) corrupt_read: bool,
}

impl MemoryStorage {
    pub(crate) fn at(generation: u64) -> Self {
        Self {
            bytes: Arc::default(),
            generation,
            reported_generation: None,
            corrupt_read: false,
        }
    }

    pub(crate) fn holding<'a>(keys: impl IntoIterator<Item = &'a str>, bytes: &[u8]) -> Self {
        let storage = Self::at(1);
        for key in keys {
            storage.insert(key, bytes.to_vec());
        }
        storage
    }

    pub(crate) fn insert(&self, key: &str, bytes: Vec<u8>) {
        self.bytes.lock().unwrap().insert(key.to_owned(), bytes);
    }
}

#[async_trait::async_trait]
impl StorageService for MemoryStorage {
    async fn put(&self, _: &str, _: &[u8], _: &str) -> Result<(), StorageError> {
        Err(StorageError::Unsupported("overwrite put"))
    }

    async fn get(&self, key: &str) -> Result<StoredObject, StorageError> {
        let bytes = self.bytes.lock().unwrap().get(key).cloned();
        Ok(StoredObject {
            modified: None,
            key: key.into(),
            bytes: bytes.ok_or_else(|| StorageError::NotFound(key.into()))?,
            content_type: "application/octet-stream".into(),
        })
    }

    async fn delete(&self, _: &str) -> Result<(), StorageError> {
        Err(StorageError::Unsupported("delete"))
    }

    async fn signed_url(&self, _: &str, _: std::time::Duration) -> Result<String, StorageError> {
        Err(StorageError::Unsupported("signed_url"))
    }

    async fn list(&self, prefix: &str) -> Result<Vec<ObjectListing>, StorageError> {
        let objects = self.bytes.lock().unwrap();
        let held = objects.iter().filter(|(key, _)| key.starts_with(prefix));
        Ok(held
            .map(|(key, bytes)| ObjectListing {
                key: key.clone(),
                size_bytes: bytes.len() as u64,
            })
            .collect())
    }

    async fn put_immutable(
        &self,
        key: &str,
        bytes: &[u8],
        _: &str,
    ) -> Result<cloud::ImmutableObject, StorageError> {
        if self.bytes.lock().unwrap().contains_key(key) {
            return Err(StorageError::Gcs {
                key: key.into(),
                message: "precondition failed".into(),
            });
        }
        self.insert(key, bytes.to_vec());
        Ok(cloud::ImmutableObject {
            generation: self.generation,
            size_bytes: bytes.len() as u64,
        })
    }

    async fn get_generation(
        &self,
        key: &str,
        generation: u64,
    ) -> Result<cloud::VersionedObject, StorageError> {
        if self.reported_generation.is_none() && generation != self.generation {
            return Err(StorageError::NotFound(key.into()));
        }
        let mut object = self.get(key).await?;
        if self.corrupt_read {
            object.bytes[0] ^= 1;
        }
        Ok(cloud::VersionedObject {
            object,
            generation: self.reported_generation.unwrap_or(generation),
        })
    }
}

/// The archive bucket's identities create and read; nothing they hold replaces or removes an object.
#[tokio::test]
async fn the_store_refuses_to_replace_remove_or_share_an_object() {
    let storage = MemoryStorage::holding(["key"], b"kept");
    let minute = std::time::Duration::from_secs(60);
    assert!(storage.put("key", b"new", "text/plain").await.is_err());
    assert!(storage
        .put_immutable("key", b"new", "text/plain")
        .await
        .is_err());
    assert!(storage.delete("key").await.is_err());
    assert!(storage.signed_url("key", minute).await.is_err());
    assert_eq!(storage.get("key").await.unwrap().bytes, b"kept");
}
