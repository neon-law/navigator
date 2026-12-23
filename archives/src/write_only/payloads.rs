//! Non-table bytes are referenced by rows, not magically included in Parquet.
use anyhow::{Context, Result};
use arrow::array::{Array as _, Int64Array, RecordBatch, StringArray};
use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub(crate) struct Dependencies {
    /// Only genuine external bytes copied and verified would belong here. This lane copies none.
    pub copied_external_payloads: Vec<store::project_archives::ArchiveItem>,
    pub referenced: Vec<Reference>,
    /// Opaque/provider references and all key dependencies require their own inventory/drill.
    pub references_exhaustive: bool,
    #[serde(rename = "missing_recovery_dependencies")]
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(crate) struct Reference {
    pub data_file: String,
    pub row: usize,
    pub column: String,
    pub object_or_repository: String,
    pub expected_sha256: Option<String>,
    pub expected_size: Option<u64>,
    /// Existing Git receipt, preserved as a reference; no Git bytes are fetched here.
    pub source_backup: Option<store::project_archives::SourceBackupReference>,
}

impl Dependencies {
    pub(crate) fn required() -> Self {
        Self {
            missing: vec![
                "Asset/document/attachment/Notation bytes and archive item payloads are referenced, not copied".into(),
                "Git repositories, bundles and LFS payloads need their separate verified backup".into(),
                "Source/destination KMS keys, recovery IAM/credentials and provider dependencies are not included".into(),
                "Physical PITR, sequence reconciliation, cross-database consistency and restore activation require separate acceptance".into(),
            ],
            ..Self::default()
        }
    }

    /// Read only the actual frozen Parquet. No fresh source-side query or remote blob API.
    pub(crate) fn observe(&mut self, relation: &str, key: &str, parquet: &[u8]) -> Result<()> {
        let columns: &[&str] = match relation {
            "asset" => &["storage_key", "secondary_storage_key"],
            "project" => &["repository_url"],
            "project_archive_generation" => &["manifest_key", "source_backup"],
            "project_archive_item" => &["object_key", "source_key"],
            _ => return Ok(()),
        };
        let reader =
            ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(parquet))?
                .build()?;
        let mut offset = 0;
        for batch in reader {
            let batch = batch?;
            for row in 0..batch.num_rows() {
                for column in columns {
                    let Some(value) = text(&batch, column, row)? else {
                        continue;
                    };
                    let source_backup = if *column == "source_backup" {
                        let Ok(receipt) = serde_json::from_str::<
                            store::project_archives::SourceBackupReference,
                        >(&value) else {
                            self.missing.push("A frozen Project source-backup receipt is malformed; its original row remains in Parquet".into());
                            continue;
                        };
                        Some(receipt)
                    } else {
                        None
                    };
                    let object = source_backup
                        .as_ref()
                        .map_or_else(|| value.clone(), |reference| reference.object.clone());
                    self.referenced.push(Reference {
                        data_file: key.to_owned(),
                        row: offset + row,
                        column: (*column).to_owned(),
                        object_or_repository: object,
                        expected_sha256: if let Some(receipt) = &source_backup {
                            Some(receipt.sha256.clone())
                        } else {
                            text(
                                &batch,
                                match relation {
                                    "asset" => "sha256_hex",
                                    "project_archive_generation" => "manifest_sha256",
                                    _ => "sha256",
                                },
                                row,
                            )?
                        },
                        expected_size: source_backup
                            .as_ref()
                            .map(|receipt| receipt.size_bytes)
                            .or_else(|| {
                                size(
                                    &batch,
                                    match relation {
                                        "asset" => "byte_size",
                                        "project_archive_generation" => "manifest_size_bytes",
                                        _ => "size_bytes",
                                    },
                                    row,
                                )
                            }),
                        source_backup,
                    });
                }
            }
            offset += batch.num_rows();
        }
        Ok(())
    }
}

fn text(batch: &RecordBatch, column: &str, row: usize) -> Result<Option<String>> {
    let Some(array) = batch.column_by_name(column) else {
        return Ok(None);
    };
    if array.is_null(row) {
        return Ok(None);
    }
    let array = array
        .as_any()
        .downcast_ref::<StringArray>()
        .context("frozen payload reference must retain its declared text/JSON type")?;
    Ok(Some(array.value(row).to_owned()))
}

fn size(batch: &RecordBatch, column: &str, row: usize) -> Option<u64> {
    let array = batch
        .column_by_name(column)?
        .as_any()
        .downcast_ref::<Int64Array>()?;
    if array.is_null(row) {
        None
    } else {
        u64::try_from(array.value(row)).ok()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use arrow::array::{ArrayRef, Int64Array, RecordBatch, StringArray};

    use super::Dependencies;

    fn parquet(columns: Vec<(&str, ArrayRef)>) -> Vec<u8> {
        crate::parquet_io::encode_parquet(&RecordBatch::try_from_iter(columns).unwrap()).unwrap()
    }

    #[test]
    fn frozen_rows_name_the_bytes_they_reference_and_their_expected_digests() {
        let receipt = serde_json::json!({
            "format": 1,
            "object": "backups/synthetic.bundle",
            "generation": 7,
            "size_bytes": 42,
            "sha256": "b".repeat(64),
            "head": "c".repeat(40),
            "refs": "refs/heads/main",
        })
        .to_string();
        let generation = parquet(vec![
            (
                "manifest_key",
                Arc::new(StringArray::from(vec![
                    Some("manifests/one.json"),
                    None,
                    None,
                ])) as ArrayRef,
            ),
            (
                "source_backup",
                Arc::new(StringArray::from(vec![
                    None,
                    Some(receipt.as_str()),
                    Some("{not json"),
                ])) as ArrayRef,
            ),
            (
                "manifest_sha256",
                Arc::new(StringArray::from(vec![Some("a".repeat(64)), None, None])) as ArrayRef,
            ),
            (
                "manifest_size_bytes",
                Arc::new(Int64Array::from(vec![Some(9), None, Some(-1)])) as ArrayRef,
            ),
        ]);
        let mut dependencies = Dependencies::default();
        dependencies
            .observe(
                "project_archive_generation",
                "data/generation.parquet",
                &generation,
            )
            .unwrap();
        let referenced: Vec<_> = dependencies
            .referenced
            .iter()
            .map(|r| {
                (
                    r.row,
                    r.column.as_str(),
                    r.object_or_repository.as_str(),
                    r.expected_size,
                    r.source_backup.is_some(),
                )
            })
            .collect();
        assert_eq!(
            referenced,
            [
                (0, "manifest_key", "manifests/one.json", Some(9), false),
                (
                    1,
                    "source_backup",
                    "backups/synthetic.bundle",
                    Some(42),
                    true
                ),
            ]
        );
        assert_eq!(
            dependencies.referenced[1].expected_sha256,
            Some("b".repeat(64))
        );
        assert_eq!(
            dependencies.missing.len(),
            1,
            "the malformed receipt is named, not followed"
        );

        let mut ignored = Dependencies::default();
        ignored
            .observe("person", "data/person.parquet", &generation)
            .unwrap();
        assert!(ignored.referenced.is_empty());

        let retyped = parquet(vec![(
            "storage_key",
            Arc::new(Int64Array::from(vec![1])) as ArrayRef,
        )]);
        assert!(Dependencies::default()
            .observe("asset", "data/asset.parquet", &retyped)
            .is_err());
        assert_eq!(Dependencies::required().missing.len(), 4);
    }

    /// An archive item names its digest and size in its own columns, and a
    /// row without them is referenced with nothing to verify against.
    #[test]
    fn an_archive_item_reference_carries_its_digest_and_size_only_when_recorded() {
        let item = parquet(vec![
            (
                "object_key",
                Arc::new(StringArray::from(vec!["objects/one", "objects/two"])) as ArrayRef,
            ),
            (
                "sha256",
                Arc::new(StringArray::from(vec![Some("a".repeat(64)), None])) as ArrayRef,
            ),
            (
                "size_bytes",
                Arc::new(Int64Array::from(vec![Some(9), None])) as ArrayRef,
            ),
        ]);
        let mut dependencies = Dependencies::default();
        dependencies
            .observe("project_archive_item", "data/item.parquet", &item)
            .unwrap();
        let expected: Vec<_> = dependencies
            .referenced
            .iter()
            .map(|r| (r.expected_sha256.clone(), r.expected_size))
            .collect();
        assert_eq!(expected, [(Some("a".repeat(64)), Some(9)), (None, None)]);

        let retyped = parquet(vec![
            (
                "object_key",
                Arc::new(StringArray::from(vec!["objects/one"])) as ArrayRef,
            ),
            ("sha256", Arc::new(Int64Array::from(vec![1])) as ArrayRef),
        ]);
        assert!(Dependencies::default()
            .observe("project_archive_item", "data/item.parquet", &retyped)
            .is_err());
    }
}
