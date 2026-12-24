//! Immutable ordinary Parquet/CSV reference files, separate from recovery archives.

use crate::ephemeris_duckdb::{SnapshotTool, Tool};
use std::io::{Read, Seek, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{ensure, Context, Result};
use arrow::array::{
    Array, ArrayRef, Float64Array, Int32Array, Int64Array, RecordBatch, StringArray,
};
use arrow::datatypes::{DataType, Field, Schema};
use chrono::{Datelike, NaiveDate};
use ephemeris::{EphemerisManifest, EphemerisReferenceTable, EphemerisStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::ephemeris_download::{hex_digest, open_regular, verify_bundle};

pub(super) const MAX_FILE_BYTES: usize = 4_194_304;
pub(super) const MAX_MANIFEST_BYTES: usize = 65_536;
pub(super) const MANIFEST: &str = "derived-manifest.json";
const PARQUET: &str = "reference.parquet";
const CSV: &str = "reference.csv";
pub(super) const SOURCE: &str = "source-manifest.json";
// The encoder's pinned major version is part of the artifact byte-format identity.
const FORMAT: &str = "navigator-reference-parquet60-csv-v1";

/// Only generation can publish a missing bundle.
pub(crate) enum TableOperation<'a> {
    Generate(Option<&'a Path>),
    Measure(&'a Path),
    Verify(Option<&'a Path>),
}

pub(super) enum TableResult {
    Ready,
    Measured(Observation),
    Verified(VerifiedBundle),
}

#[derive(Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct VerifiedBundle {
    pub(super) snapshot_id: String,
    pub(super) from: NaiveDate,
    pub(super) to_exclusive: NaiveDate,
    pub(super) derived_sha256: String,
    pub(super) source_sha256: String,
    pub(super) iceberg_sha256: Option<String>,
    pub(super) duckdb_sha256: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Observation {
    reference_snapshot_id: String,
    context: ObservationContext,
    coverage_days: i64,
    row_count: usize,
    body_count: usize,
    storage: StorageObservation,
    native_queries: crate::ephemeris_duckdb::QueryObservations,
}

#[derive(Serialize)]
struct ObservationContext {
    navigator_release: &'static str,
    os: &'static str,
    architecture: &'static str,
    debug_assertions: bool,
    available_parallelism: Option<usize>,
}

#[derive(Serialize)]
struct StorageObservation {
    files: usize,
    parquet_bytes: u64,
    csv_bytes: u64,
    duckdb_bytes: u64,
    auxiliary_bytes: u64,
    parquet_row_groups: usize,
}

fn storage_observation(dir: &Path, parquet: &[u8], iceberg: bool) -> Result<StorageObservation> {
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    let reader = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::copy_from_slice(parquet))?;
    let size = |path: &Path, cap: usize| -> Result<u64> {
        let bytes = open_regular(path)?.metadata()?.len();
        ensure!(
            bytes <= u64::try_from(cap)?,
            "measurement artifact exceeds its bound"
        );
        Ok(bytes)
    };
    let mut files = 7;
    let mut auxiliary_bytes = 0;
    for name in [
        SOURCE,
        MANIFEST,
        crate::ephemeris_duckdb::RECEIPT,
        crate::ephemeris_duckdb::QUERY,
    ] {
        auxiliary_bytes += size(&dir.join(name), MAX_MANIFEST_BYTES)?;
    }
    if iceberg {
        auxiliary_bytes += size(
            &dir.join(crate::ephemeris_iceberg::RECEIPT),
            MAX_MANIFEST_BYTES,
        )?;
        let metadata = dir.join("metadata");
        ensure!(
            std::fs::symlink_metadata(&metadata)?.is_dir(),
            "measurement metadata directory differs"
        );
        let entries = std::fs::read_dir(&metadata)?
            .take(5)
            .collect::<std::io::Result<Vec<_>>>()?;
        ensure!(entries.len() == 4, "measurement metadata inventory differs");
        for entry in entries {
            auxiliary_bytes += size(&entry.path(), MAX_MANIFEST_BYTES)?;
        }
        files += 5;
    }
    Ok(StorageObservation {
        files,
        parquet_bytes: size(&dir.join(PARQUET), MAX_FILE_BYTES)?,
        csv_bytes: size(&dir.join(CSV), MAX_FILE_BYTES)?,
        duckdb_bytes: size(&dir.join(crate::ephemeris_duckdb::DATABASE), MAX_FILE_BYTES)?,
        auxiliary_bytes,
        parquet_row_groups: reader.metadata().num_row_groups(),
    })
}

struct PinnedSource {
    file: Mutex<std::fs::File>,
    bytes: u64,
}

impl EphemerisStore for PinnedSource {
    fn read(&self, name: &str) -> Result<Vec<u8>, ephemeris::EphemerisError> {
        let read = || -> std::io::Result<Vec<u8>> {
            if name != "de440.bsp" {
                return Err(std::io::Error::other(
                    "only the pinned DE440 source is eligible",
                ));
            }
            let mut file = self
                .file
                .lock()
                .map_err(|_| std::io::Error::other("source lock unavailable"))?;
            if file.metadata()?.len() != self.bytes {
                return Err(std::io::Error::other("source size differs from pin"));
            }
            file.rewind()?;
            let mut bytes = Vec::new();
            Read::by_ref(&mut *file)
                .take(self.bytes + 1)
                .read_to_end(&mut bytes)?;
            Ok(bytes)
        };
        read().map_err(|source| ephemeris::EphemerisError::Io {
            path: "de440.bsp".into(),
            source,
        })
    }
}

fn label(value: &impl serde::Serialize) -> Result<String> {
    serde_json::to_value(value)?
        .as_str()
        .map(str::to_owned)
        .context("reference label is not a string")
}

fn batch(rows: &[ephemeris::EphemerisReferenceRow]) -> Result<RecordBatch> {
    let arrays: Vec<ArrayRef> = vec![
        Arc::new(StringArray::from(
            rows.iter()
                .map(|r| r.reference_calendar.to_string())
                .collect::<Vec<_>>(),
        )),
        Arc::new(StringArray::from(
            rows.iter()
                .map(|r| label(&r.reference_scale))
                .collect::<Result<Vec<_>>>()?,
        )),
        Arc::new(Float64Array::from(
            rows.iter().map(|r| r.julian_day_utc).collect::<Vec<_>>(),
        )),
        Arc::new(Int64Array::from(
            rows.iter()
                .map(|r| r.tt_nanoseconds_since_j2000)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Int64Array::from(
            rows.iter()
                .map(|r| r.tdb_nanoseconds_since_j2000)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.spk_tdb_seconds_since_j2000)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.model_julian_day_ut1)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter().map(|r| r.delta_t_seconds).collect::<Vec<_>>(),
        )),
        Arc::new(StringArray::from(
            rows.iter()
                .map(|r| label(&r.delta_t_kind))
                .collect::<Result<Vec<_>>>()?,
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.delta_t_reported_error_seconds)
                .collect::<Vec<_>>(),
        )),
        Arc::new(StringArray::from(
            rows.iter().map(|r| r.position.body).collect::<Vec<_>>(),
        )),
        Arc::new(Int32Array::from(
            rows.iter()
                .map(|r| r.position.source_id)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.longitude_deg)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.latitude_deg)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.right_ascension_deg)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.declination_deg)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.distance_km)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.longitude_speed_deg_per_day)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.latitude_speed_deg_per_day)
                .collect::<Vec<_>>(),
        )),
        Arc::new(Float64Array::from(
            rows.iter()
                .map(|r| r.position.distance_speed_km_per_day)
                .collect::<Vec<_>>(),
        )),
    ];
    Ok(RecordBatch::try_new(schema(), arrays)?)
}

// Fixed field order/IDs belong to artifact schema v1; row JSON never infers physical types.
pub(super) fn schema() -> Arc<Schema> {
    let fields = [
        ("reference_calendar", DataType::Utf8, false),
        ("reference_scale", DataType::Utf8, false),
        ("julian_day_utc", DataType::Float64, true),
        ("tt_nanoseconds_since_j2000", DataType::Int64, false),
        ("tdb_nanoseconds_since_j2000", DataType::Int64, false),
        ("spk_tdb_seconds_since_j2000", DataType::Float64, false),
        ("model_julian_day_ut1", DataType::Float64, false),
        ("delta_t_seconds", DataType::Float64, false),
        ("delta_t_kind", DataType::Utf8, false),
        ("delta_t_reported_error_seconds", DataType::Float64, true),
        ("body", DataType::Utf8, false),
        ("source_id", DataType::Int32, true),
        ("longitude_deg", DataType::Float64, false),
        ("latitude_deg", DataType::Float64, false),
        ("right_ascension_deg", DataType::Float64, false),
        ("declination_deg", DataType::Float64, false),
        ("distance_km", DataType::Float64, true),
        ("longitude_speed_deg_per_day", DataType::Float64, false),
        ("latitude_speed_deg_per_day", DataType::Float64, false),
        ("distance_speed_km_per_day", DataType::Float64, true),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, ty, nullable))| {
        Field::new(name, ty, nullable).with_metadata(std::collections::HashMap::from([(
            "PARQUET:field_id".into(),
            (i + 1).to_string(),
        )]))
    })
    .collect::<Vec<_>>();
    Arc::new(Schema::new(fields))
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Column {
    name: String,
    #[serde(rename = "type")]
    data_type: String,
    nullable: bool,
    field_id: String,
}

fn schema_description() -> Vec<Column> {
    schema()
        .fields()
        .iter()
        .map(|field| Column {
            name: field.name().clone(),
            data_type: field.data_type().to_string(),
            nullable: field.is_nullable(),
            field_id: field.metadata()["PARQUET:field_id"].clone(),
        })
        .collect()
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct FileIdentity {
    name: String,
    bytes: usize,
    sha256: String,
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Content {
    format: String,
    row_schema_version: u32,
    from: NaiveDate,
    to_exclusive: NaiveDate,
    row_count: usize,
    metadata: Value,
    columns: Vec<Column>,
    source_manifest_sha256: String,
    csv_null: String,
    files: Vec<FileIdentity>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DerivedManifest {
    snapshot_id: String,
    generated_at: chrono::DateTime<chrono::Utc>,
    content: Content,
}

fn cell(array: &dyn Array, row: usize) -> Result<String> {
    if array.is_null(row) {
        return Ok(String::new());
    }
    macro_rules! value {
        ($ty:ty) => {
            array
                .as_any()
                .downcast_ref::<$ty>()
                .context("reference column type mismatch")?
                .value(row)
                .to_string()
        };
    }
    Ok(match array.data_type() {
        DataType::Utf8 => value!(StringArray),
        DataType::Int64 => value!(Int64Array),
        DataType::Int32 => value!(Int32Array),
        DataType::Float64 => value!(Float64Array),
        _ => anyhow::bail!("unsupported reference column type"),
    })
}

fn csv_bytes(batch: &RecordBatch) -> Result<Vec<u8>> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record(batch.schema().fields().iter().map(|f| f.name()))?;
    for row in 0..batch.num_rows() {
        let record = batch
            .columns()
            .iter()
            .map(|array| cell(array.as_ref(), row))
            .collect::<Result<Vec<_>>>()?;
        writer.write_record(record)?;
    }
    Ok(writer.into_inner()?)
}

pub(super) fn read_bounded(path: &Path, cap: usize) -> Result<Vec<u8>> {
    let file = open_regular(path)?;
    ensure!(
        file.metadata()?.len() <= cap as u64,
        "bundle file exceeds byte bound"
    );
    let mut bytes = Vec::new();
    file.take((cap + 1) as u64).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= cap, "bundle file exceeds byte bound");
    Ok(bytes)
}

pub(super) fn digest(bytes: &[u8]) -> String {
    hex_digest(&Sha256::digest(bytes))
}

fn existing_manifest(
    dir: &Path,
    from: NaiveDate,
    to: NaiveDate,
    source: &[u8],
    iceberg: bool,
    duckdb: bool,
) -> Result<Option<(DerivedManifest, String)>> {
    match std::fs::symlink_metadata(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
        Ok(metadata) => ensure!(
            metadata.is_dir(),
            "table bundle is not an ordinary directory"
        ),
    }
    let entries = 4 + usize::from(iceberg) * 2 + usize::from(duckdb) * 3;
    let mut names = std::fs::read_dir(dir)?
        .take(entries + 1)
        .map(|e| e.map(|e| e.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    names.sort();
    let mut expected: Vec<_> = [MANIFEST, SOURCE, PARQUET, CSV]
        .map(std::ffi::OsString::from)
        .into();
    if iceberg {
        expected.extend([
            std::ffi::OsString::from("metadata"),
            std::ffi::OsString::from(crate::ephemeris_iceberg::RECEIPT),
        ]);
    }
    if duckdb {
        expected.extend(
            [
                crate::ephemeris_duckdb::DATABASE,
                crate::ephemeris_duckdb::RECEIPT,
                crate::ephemeris_duckdb::QUERY,
            ]
            .map(std::ffi::OsString::from),
        );
    }
    expected.sort();
    ensure!(
        names == expected,
        "existing path is not a complete reference bundle"
    );
    let bytes = read_bounded(&dir.join(MANIFEST), MAX_MANIFEST_BYTES)?;
    let saved: DerivedManifest = serde_json::from_slice(&bytes)?;
    let content = &saved.content;
    ensure!(
        saved.snapshot_id == content_digest(content)?
            && content.format == FORMAT
            && content.row_schema_version == 1
            && content.from == from
            && content.to_exclusive == to
            && content.columns == schema_description()
            && content.metadata["provider_version"] == env!("CARGO_PKG_VERSION")
            && content.source_manifest_sha256 == digest(source),
        "existing bundle semantics or identity differ from the requested table"
    );
    Ok(Some((saved, digest(&bytes))))
}

pub(super) fn valid_coverage(from: NaiveDate, to: NaiveDate) -> bool {
    from.year() >= 1900
        && (to.year() < 2050 || (to.year() == 2050 && to.ordinal() == 1))
        && (1..=ephemeris::MAX_REFERENCE_BATCH_DAYS)
            .contains(&to.signed_duration_since(from).num_days())
}

/// Called only after the canonical protected catalogue has authorized the operator.
pub(crate) async fn publish(
    source_dir: &Path,
    manifest: &EphemerisManifest,
    from: NaiveDate,
    to: NaiveDate,
    dir: &Path,
    iceberg: bool,
    operation: TableOperation<'_>,
) -> Result<TableResult> {
    let duckdb_bin = match operation {
        TableOperation::Generate(path) | TableOperation::Verify(path) => path,
        TableOperation::Measure(path) => Some(path),
    };
    ensure!(
        valid_coverage(from, to),
        "invalid bounded reference interval"
    );
    let duckdb: Option<Box<dyn SnapshotTool>> = match duckdb_bin {
        Some(path) => Some(Box::new(Tool::verified(path)?)),
        None => None,
    };
    let tool = duckdb.as_deref();
    let calculate = || calculate_table(source_dir, manifest, from, to);
    let source = serde_json::to_vec_pretty(manifest)?;
    publish_calculated(
        (from, to),
        source,
        dir,
        iceberg,
        tool,
        &operation,
        calculate,
    )
    .await
}

/// Checks the destination for the operation, then calculates the table and publishes or verifies it.
async fn publish_calculated(
    (from, to): (NaiveDate, NaiveDate),
    source: Vec<u8>,
    dir: &Path,
    iceberg: bool,
    duckdb: Option<&dyn SnapshotTool>,
    operation: &TableOperation<'_>,
    calculate: impl FnOnce() -> Result<EphemerisReferenceTable>,
) -> Result<TableResult> {
    let location = iceberg
        .then(|| crate::ephemeris_iceberg::location(dir))
        .transpose()?;
    let saved = existing_manifest(dir, from, to, &source, iceberg, duckdb.is_some())?;
    let complete = saved.is_some();
    match operation {
        TableOperation::Generate(_) => {}
        TableOperation::Measure(_) => {
            ensure!(complete, "measurement requires an existing complete bundle");
        }
        TableOperation::Verify(_) => {
            ensure!(complete, "promotion requires an existing complete bundle");
        }
    }
    let table = calculate()?;
    publish_table(dir, &table, source, saved, location, duckdb, operation).await
}

/// Encodes, verifies against an existing bundle, or publishes an already calculated table.
async fn publish_table(
    dir: &Path,
    table: &EphemerisReferenceTable,
    source: Vec<u8>,
    saved: Option<(DerivedManifest, String)>,
    location: Option<String>,
    duckdb: Option<&dyn SnapshotTool>,
    operation: &TableOperation<'_>,
) -> Result<TableResult> {
    let (from, to) = (table.from, table.to_exclusive);
    let iceberg = location.is_some();
    let batch = batch(&table.rows)?;
    let files = [
        (SOURCE, source),
        (PARQUET, archives::parquet_io::encode_parquet(&batch)?),
        (CSV, csv_bytes(&batch)?),
    ];
    ensure!(
        files.iter().all(|(_, bytes)| bytes.len() <= MAX_FILE_BYTES),
        "reference artifact exceeds byte bound"
    );
    let content = describe_content(table, &files, batch.num_rows(), from, to)?;
    if let Some((saved, derived_sha256)) = saved {
        ensure!(
            saved.content == content,
            "existing bundle settings or file identities differ"
        );
        verify_existing_files(dir, &files)?;
        let iceberg_sha256 = if let Some(location) = &location {
            Some(crate::ephemeris_iceberg::verify(dir, location, &saved.snapshot_id, &batch).await?)
        } else {
            None
        };
        let duckdb_sha256 = if let Some(tool) = duckdb {
            let manifest = serde_json::to_vec_pretty(&saved)?;
            let reference = crate::ephemeris_duckdb::Reference {
                snapshot_id: &saved.snapshot_id,
                manifest: &manifest,
                source: &files[0].1,
                batch: &batch,
                from,
                to,
            };
            if matches!(operation, TableOperation::Measure(_)) {
                let native_queries = tool.measure(dir, &reference).await?;
                let parquet = &files[1].1;
                return observation(dir, &saved, &batch, parquet, iceberg, native_queries)
                    .map(TableResult::Measured);
            }
            Some(tool.verify(dir, &reference).await?)
        } else {
            None
        };
        return Ok(if matches!(operation, TableOperation::Verify(_)) {
            TableResult::Verified(VerifiedBundle {
                snapshot_id: saved.snapshot_id,
                from,
                to_exclusive: to,
                derived_sha256,
                source_sha256: content.source_manifest_sha256,
                iceberg_sha256,
                duckdb_sha256,
            })
        } else {
            TableResult::Ready
        });
    }
    publish_new(dir, &files, content, &batch, location.as_deref(), duckdb).await?;
    Ok(TableResult::Ready)
}

fn verify_existing_files(dir: &Path, files: &[(&str, Vec<u8>)]) -> Result<()> {
    for (name, expected) in files {
        ensure!(
            read_bounded(&dir.join(name), MAX_FILE_BYTES)? == *expected,
            "existing bundle data differs from its checksum"
        );
    }
    Ok(())
}

fn calculate_table(
    source_dir: &Path,
    manifest: &EphemerisManifest,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<EphemerisReferenceTable> {
    verify_bundle(source_dir, manifest)?;
    let pin = manifest
        .files
        .first()
        .context("eligible source pin missing")?;
    let store = PinnedSource {
        file: Mutex::new(open_regular(&source_dir.join("de440.bsp"))?),
        bytes: pin.bytes,
    };
    // The evaluator re-verifies the bytes read from this same descriptor, not a reopened path.
    Ok(EphemerisReferenceTable::calculate(&store, from, to)?)
}

fn describe_content(
    table: &EphemerisReferenceTable,
    files: &[(&str, Vec<u8>)],
    row_count: usize,
    from: NaiveDate,
    to: NaiveDate,
) -> Result<Content> {
    let mut metadata = serde_json::to_value(&table.metadata)?;
    metadata
        .as_object_mut()
        .context("reference metadata object")?
        .remove("source_manifest");
    let content = Content {
        format: FORMAT.into(),
        row_schema_version: table.schema_version,
        from,
        to_exclusive: to,
        row_count,
        metadata,
        columns: schema_description(),
        source_manifest_sha256: digest(&files[0].1),
        csv_null: "empty field".into(),
        files: files
            .iter()
            .map(|(name, bytes)| FileIdentity {
                name: (*name).into(),
                bytes: bytes.len(),
                sha256: digest(bytes),
            })
            .collect(),
    };
    Ok(content)
}

fn observation(
    dir: &Path,
    saved: &DerivedManifest,
    batch: &RecordBatch,
    parquet: &[u8],
    iceberg: bool,
    native_queries: crate::ephemeris_duckdb::QueryObservations,
) -> Result<Observation> {
    let bodies = batch
        .column_by_name("body")
        .context("reference body missing")?
        .as_any()
        .downcast_ref::<StringArray>()
        .context("reference body type")?;
    Ok(Observation {
        reference_snapshot_id: saved.snapshot_id.clone(),
        context: ObservationContext {
            navigator_release: env!("CARGO_PKG_VERSION"),
            os: std::env::consts::OS,
            architecture: std::env::consts::ARCH,
            debug_assertions: cfg!(debug_assertions),
            available_parallelism: std::thread::available_parallelism()
                .ok()
                .map(std::num::NonZeroUsize::get),
        },
        coverage_days: saved
            .content
            .to_exclusive
            .signed_duration_since(saved.content.from)
            .num_days(),
        row_count: batch.num_rows(),
        body_count: (0..bodies.len())
            .map(|i| bodies.value(i))
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        storage: storage_observation(dir, parquet, iceberg)?,
        native_queries,
    })
}

async fn publish_new(
    dir: &Path,
    files: &[(&str, Vec<u8>)],
    content: Content,
    batch: &RecordBatch,
    location: Option<&str>,
    duckdb: Option<&dyn SnapshotTool>,
) -> Result<()> {
    let from = content.from;
    let to = content.to_exclusive;
    let name = dir
        .file_name()
        .context("choose a new table bundle directory")?;
    let parent = dir
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .canonicalize()?;
    let destination = parent.join(name);
    if let Some(expected_location) = location {
        ensure!(
            crate::ephemeris_iceberg::location(&destination)? == expected_location,
            "Iceberg output location changed before staging"
        );
    }
    let stage = tempfile::Builder::new()
        .prefix(".navigator-reference-")
        .tempdir_in(&parent)?;
    for (name, bytes) in files {
        write_new(&stage.path().join(name), bytes)?;
    }
    let receipt = DerivedManifest {
        snapshot_id: content_digest(&content)?,
        generated_at: chrono::Utc::now(),
        content,
    };
    let receipt_bytes = serde_json::to_vec_pretty(&receipt)?;
    ensure!(
        receipt_bytes.len() <= MAX_MANIFEST_BYTES,
        "derived manifest exceeds byte bound"
    );
    write_new(&stage.path().join(MANIFEST), &receipt_bytes)?;
    if let Some(location) = location {
        crate::ephemeris_iceberg::author(
            stage.path(),
            location,
            &receipt.snapshot_id,
            receipt.generated_at.timestamp_millis(),
            batch,
        )
        .await?;
    }
    if let Some(tool) = duckdb {
        let reference = crate::ephemeris_duckdb::Reference {
            snapshot_id: &receipt.snapshot_id,
            manifest: &receipt_bytes,
            source: &files[0].1,
            batch,
            from,
            to,
        };
        tool.author(stage.path(), &reference).await?;
    }
    let (verified, _) = existing_manifest(
        stage.path(),
        from,
        to,
        &files[0].1,
        location.is_some(),
        duckdb.is_some(),
    )?
    .context("staged receipt missing")?;
    ensure!(
        verified.content == receipt.content && verified.snapshot_id == receipt.snapshot_id,
        "staged receipt differs"
    );
    for (name, bytes) in files {
        ensure!(
            read_bounded(&stage.path().join(name), MAX_FILE_BYTES)? == *bytes,
            "staged artifact verification failed"
        );
    }
    validate_readers(stage.path(), batch)?;
    if let Some(location) = location {
        crate::ephemeris_iceberg::verify(stage.path(), location, &receipt.snapshot_id, batch)
            .await?;
    }
    if let Some(tool) = duckdb {
        let reference = crate::ephemeris_duckdb::Reference {
            snapshot_id: &receipt.snapshot_id,
            manifest: &receipt_bytes,
            source: &files[0].1,
            batch,
            from,
            to,
        };
        tool.verify(stage.path(), &reference).await?;
    }
    std::fs::File::open(stage.path())?.sync_all()?;
    crate::atomic_directory::publish_no_clobber(stage.path(), &destination)?;
    let _published = stage.keep();
    std::fs::File::open(parent)?.sync_all()?;
    Ok(())
}

pub(super) fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn validate_readers(dir: &Path, expected: &RecordBatch) -> Result<()> {
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;
    let reader = ParquetRecordBatchReaderBuilder::try_new(open_regular(&dir.join(PARQUET))?)?;
    ensure!(
        reader.schema() == &expected.schema(),
        "Parquet schema or field IDs differ"
    );
    let mut offset = 0;
    for actual in reader.build()? {
        let actual = actual?;
        ensure!(
            offset + actual.num_rows() <= expected.num_rows(),
            "Parquet contains extra rows"
        );
        let slice = expected.slice(offset, actual.num_rows());
        ensure!(
            actual
                .columns()
                .iter()
                .zip(slice.columns())
                .all(|(a, b)| a.to_data() == b.to_data()),
            "Parquet values or nulls differ"
        );
        offset += actual.num_rows();
    }
    ensure!(offset == expected.num_rows(), "Parquet rows are missing");
    let mut csv = csv::Reader::from_reader(open_regular(&dir.join(CSV))?);
    ensure!(
        csv.headers()?
            .iter()
            .eq(expected.schema().fields().iter().map(|f| f.name().as_str())),
        "CSV columns differ"
    );
    let mut row = 0;
    for record in csv.records() {
        let record = record?;
        ensure!(row < expected.num_rows(), "CSV contains extra rows");
        ensure!(
            record.len() == expected.num_columns(),
            "CSV column count differs"
        );
        for (column, value) in record.iter().enumerate() {
            ensure!(
                value == cell(expected.column(column).as_ref(), row)?,
                "CSV value or null differs"
            );
        }
        row += 1;
    }
    ensure!(row == expected.num_rows(), "CSV rows are missing");
    Ok(())
}

fn content_digest(content: &Content) -> Result<String> {
    // Normalize object ordering through serde_json before hashing; generated_at is outside content.
    let normalized = serde_json::to_value(content)?;
    Ok(digest(&serde_json::to_vec(&normalized)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_descriptor_does_not_follow_a_replaced_source_path() {
        use std::os::unix::fs::symlink;
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("de440.bsp");
        std::fs::write(&path, b"original source").unwrap();
        let store = PinnedSource {
            file: Mutex::new(open_regular(&path).unwrap()),
            bytes: 15,
        };
        std::fs::remove_file(&path).unwrap();
        let other = parent.path().join("other");
        std::fs::write(&other, b"changed source!").unwrap();
        symlink(&other, &path).unwrap();
        assert_eq!(store.read("de440.bsp").unwrap(), b"original source");
        assert!(store.read("../other").is_err());
        assert!(open_regular(&path).is_err());
    }
}

#[cfg(test)]
mod artifact_tests {
    use super::*;

    fn rows() -> Vec<ephemeris::EphemerisReferenceRow> {
        // Representation fixtures only; these do not claim to be calculated celestial states.
        let physical = ephemeris::EphemerisReferenceRow {
            reference_calendar: NaiveDate::from_ymd_opt(1900, 1, 1)
                .unwrap()
                .and_hms_opt(0, 0, 0)
                .unwrap(),
            reference_scale: ephemeris::BirthTimeScale::Ut1,
            julian_day_utc: None,
            tt_nanoseconds_since_j2000: -3_155_673_600_000_000_001,
            tdb_nanoseconds_since_j2000: -3_155_673_600_000_000_003,
            spk_tdb_seconds_since_j2000: -3_155_673_600.123_456,
            model_julian_day_ut1: 2_415_020.5,
            delta_t_seconds: -2.72,
            delta_t_kind: ephemeris::DeltaTKind::HistoricalModel,
            delta_t_reported_error_seconds: None,
            position: ephemeris::BodyPosition {
                body: "sun",
                source_id: Some(10),
                longitude_deg: 359.999_999_999,
                latitude_deg: -0.0,
                right_ascension_deg: 264.123_456_789,
                declination_deg: -23.25,
                distance_km: Some(149_000_000.123_456),
                longitude_speed_deg_per_day: 0.985_123_456_789,
                latitude_speed_deg_per_day: -0.000_012_345_678_9,
                distance_speed_km_per_day: Some(-240.123_456_789),
            },
        };
        let mut node = physical.clone();
        node.position.body = "mean_node";
        node.position.source_id = None;
        node.position.distance_km = None;
        node.position.distance_speed_km_per_day = None;
        node.position.longitude_speed_deg_per_day = -0.052_953_77;
        vec![physical, node]
    }

    fn content(batch: &RecordBatch, files: &[(&str, Vec<u8>)]) -> Content {
        Content {
            format: FORMAT.into(),
            row_schema_version: 1,
            from: NaiveDate::from_ymd_opt(1900, 1, 1).unwrap(),
            to_exclusive: NaiveDate::from_ymd_opt(1900, 1, 2).unwrap(),
            row_count: batch.num_rows(),
            metadata: serde_json::json!({"provider_version": env!("CARGO_PKG_VERSION"), "algorithm": "synthetic-encoding-fixture"}),
            columns: schema_description(),
            source_manifest_sha256: digest(&files[0].1),
            csv_null: "empty field".into(),
            files: files
                .iter()
                .map(|(name, bytes)| FileIdentity {
                    name: (*name).into(),
                    bytes: bytes.len(),
                    sha256: digest(bytes),
                })
                .collect(),
        }
    }

    fn files(batch: &RecordBatch) -> Vec<(&'static str, Vec<u8>)> {
        vec![
            (
                SOURCE,
                serde_json::to_vec_pretty(&crate::ephemeris_download::expected_manifest().unwrap())
                    .unwrap(),
            ),
            (
                PARQUET,
                archives::parquet_io::encode_parquet(batch).unwrap(),
            ),
            (CSV, csv_bytes(batch).unwrap()),
        ]
    }

    #[tokio::test]
    async fn changed_parent_symlink_is_refused_before_staging_or_promotion() {
        use std::os::unix::fs::symlink;
        let parent = tempfile::tempdir().unwrap();
        let a = parent.path().join("first");
        let b = parent.path().join("second");
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        let alias = parent.path().join("alias");
        symlink(&a, &alias).unwrap();
        let destination = alias.join("completed");
        let location = crate::ephemeris_iceberg::location(&destination).unwrap();
        std::fs::remove_file(&alias).unwrap();
        symlink(&b, &alias).unwrap();
        let batch = batch(&rows()).unwrap();
        let files = files(&batch);
        let error = publish_new(
            &destination,
            &files,
            content(&batch, &files),
            &batch,
            Some(&location),
            None,
        )
        .await;
        assert!(
            error.is_err(),
            "retargeted parent published a table under a different final URI"
        );
        assert!(!a.join("completed").exists());
        assert!(!b.join("completed").exists());
        assert_eq!(std::fs::read_dir(&a).unwrap().count(), 0);
        assert_eq!(std::fs::read_dir(&b).unwrap().count(), 0);
    }

    fn rewrite_native_metadata(dir: &Path, metadata: &serde_json::Value) {
        let bytes = serde_json::to_vec_pretty(metadata).unwrap();
        std::fs::write(dir.join("metadata/v1.metadata.json"), &bytes).unwrap();
        let path = dir.join(crate::ephemeris_iceberg::RECEIPT);
        let mut receipt: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let file = receipt["content"]["files"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|f| f["name"] == "metadata/v1.metadata.json")
            .unwrap();
        file["bytes"] = bytes.len().into();
        file["sha256"] = digest(&bytes).into();
        let mut content = receipt["content"].clone();
        content.sort_all_objects();
        receipt["artifact_id"] = digest(&serde_json::to_vec(&content).unwrap()).into();
        std::fs::write(path, serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    }

    #[tokio::test]
    async fn unused_metadata_history_is_refused_with_consistent_checksums() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("immutable");
        let location = crate::ephemeris_iceberg::location(&dir).unwrap();
        let batch = batch(&rows()).unwrap();
        let files = files(&batch);
        let content = content(&batch, &files);
        let reference_id = content_digest(&content).unwrap();
        publish_new(&dir, &files, content, &batch, Some(&location), None)
            .await
            .unwrap();
        let metadata: serde_json::Value =
            serde_json::from_slice(&std::fs::read(dir.join("metadata/v1.metadata.json")).unwrap())
                .unwrap();
        let mut extra_schema = metadata["schemas"][0].clone();
        extra_schema["schema-id"] = 1.into();
        let mut extra_spec = metadata["partition-specs"][0].clone();
        extra_spec["spec-id"] = 1.into();
        let mut refs = metadata["refs"].clone();
        refs["additional"] = refs["main"].clone();
        let mutations = [
            (
                "metadata-log",
                serde_json::json!([{"timestamp-ms": metadata["last-updated-ms"].as_i64().unwrap()-1,
                "metadata-file":"file:///outside-reference/previous.metadata.json"}]),
            ),
            (
                "schemas",
                serde_json::json!([metadata["schemas"][0], extra_schema]),
            ),
            (
                "partition-specs",
                serde_json::json!([metadata["partition-specs"][0], extra_spec]),
            ),
            (
                "sort-orders",
                serde_json::json!([metadata["sort-orders"][0], {"order-id":1,"fields":[{
                "source-id":1,"transform":"identity","direction":"asc","null-order":"nulls-first"}]}]),
            ),
            ("refs", refs),
        ];
        for (key, value) in mutations {
            let mut changed = metadata.clone();
            changed[key] = value;
            // Prove these are self-consistent native documents, not malformed JSON/checksum failures.
            serde_json::from_value::<iceberg::spec::TableMetadata>(changed.clone()).unwrap();
            rewrite_native_metadata(&dir, &changed);
            let result =
                crate::ephemeris_iceberg::verify(&dir, &location, &reference_id, &batch).await;
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("immutable metadata envelope"),
                "{key}"
            );
        }
    }

    #[tokio::test]
    async fn native_layouts_keep_reference_identity_and_read_all_columns_from_final_filesystem() {
        use futures::TryStreamExt;
        let parent = tempfile::tempdir().unwrap();
        let batch = batch(&rows()).unwrap();
        let files = files(&batch);
        let reference_id = content_digest(&content(&batch, &files)).unwrap();
        let mut artifact_ids = Vec::new();
        for name in ["first-layout", "second-layout"] {
            let dir = parent.path().join(name);
            let location = crate::ephemeris_iceberg::location(&dir).unwrap();
            publish_new(
                &dir,
                &files,
                content(&batch, &files),
                &batch,
                Some(&location),
                None,
            )
            .await
            .unwrap();
            let receipt: serde_json::Value = serde_json::from_slice(
                &std::fs::read(dir.join(crate::ephemeris_iceberg::RECEIPT)).unwrap(),
            )
            .unwrap();
            assert_eq!(receipt["content"]["reference_snapshot_id"], reference_id);
            artifact_ids.push(receipt["artifact_id"].clone());
            let table = iceberg::table::StaticTable::from_metadata_file(
                receipt["content"]["metadata_location"].as_str().unwrap(),
                iceberg::TableIdent::from_strs(["reference", "independent_fixture_reader"])
                    .unwrap(),
                iceberg::io::FileIO::new_with_fs(),
            )
            .await
            .unwrap();
            let tasks = table.scan().build().unwrap().plan_files().await.unwrap();
            let actual: Vec<_> = table
                .reader_builder()
                .build()
                .read(tasks)
                .unwrap()
                .stream()
                .try_collect()
                .await
                .unwrap();
            crate::ephemeris_iceberg::compare(&actual, &batch).unwrap();
            for name in [
                crate::ephemeris_duckdb::RECEIPT,
                crate::ephemeris_duckdb::QUERY,
                crate::ephemeris_duckdb::DATABASE,
            ] {
                std::fs::write(dir.join(name), b"synthetic").unwrap();
            }
            let observed = storage_observation(&dir, &files[1].1, true).unwrap();
            assert_eq!(observed.files, 12, "the Iceberg layout adds five files");
            assert!(observed.auxiliary_bytes > 0);
            let before = std::fs::read(dir.join(crate::ephemeris_iceberg::RECEIPT)).unwrap();
            assert!(publish_new(
                &dir,
                &files,
                content(&batch, &files),
                &batch,
                Some(&location),
                None
            )
            .await
            .is_err());
            assert_eq!(
                std::fs::read(dir.join(crate::ephemeris_iceberg::RECEIPT)).unwrap(),
                before
            );
            assert_eq!(
                std::fs::read_dir(parent.path()).unwrap().count(),
                artifact_ids.len()
            );
        }
        assert_ne!(
            artifact_ids[0], artifact_ids[1],
            "layout identity includes the final location"
        );
    }

    fn rewrite_layout_receipt(dir: &Path, receipt: &mut serde_json::Value) {
        let mut content = receipt["content"].clone();
        content.sort_all_objects();
        receipt["artifact_id"] = digest(&serde_json::to_vec(&content).unwrap()).into();
        std::fs::write(
            dir.join(crate::ephemeris_iceberg::RECEIPT),
            serde_json::to_vec_pretty(receipt).unwrap(),
        )
        .unwrap();
    }

    #[tokio::test]
    async fn native_graph_refuses_links_corruption_extra_files_and_traversal_without_replacing_data(
    ) {
        use std::os::unix::fs::symlink;
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("immutable");
        let location = crate::ephemeris_iceberg::location(&dir).unwrap();
        let batch = batch(&rows()).unwrap();
        let files = files(&batch);
        let reference_id = content_digest(&content(&batch, &files)).unwrap();
        publish_new(
            &dir,
            &files,
            content(&batch, &files),
            &batch,
            Some(&location),
            None,
        )
        .await
        .unwrap();
        let path = dir.join("metadata/v1.metadata.json");
        let original = std::fs::read(&path).unwrap();
        let outside = parent.path().join("ordinary-outside-file");
        std::fs::write(&outside, &original).unwrap();
        std::fs::remove_file(&path).unwrap();
        symlink(&outside, &path).unwrap();
        assert!(
            crate::ephemeris_iceberg::verify(&dir, &location, &reference_id, &batch)
                .await
                .is_err()
        );
        assert!(std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_symlink());
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"corrupt metadata").unwrap();
        assert!(
            crate::ephemeris_iceberg::verify(&dir, &location, &reference_id, &batch)
                .await
                .unwrap_err()
                .to_string()
                .contains("checksum")
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"corrupt metadata");
        std::fs::write(&path, &original).unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len((MAX_MANIFEST_BYTES + 1) as u64)
            .unwrap();
        assert!(
            crate::ephemeris_iceberg::verify(&dir, &location, &reference_id, &batch)
                .await
                .unwrap_err()
                .to_string()
                .contains("byte bound")
        );
        std::fs::write(&path, &original).unwrap();
        std::fs::write(dir.join("metadata/unrelated"), b"preserve").unwrap();
        assert!(
            crate::ephemeris_iceberg::verify(&dir, &location, &reference_id, &batch)
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::read(dir.join("metadata/unrelated")).unwrap(),
            b"preserve"
        );
        std::fs::remove_file(dir.join("metadata/unrelated")).unwrap();
        let mut receipt: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.join(crate::ephemeris_iceberg::RECEIPT)).unwrap(),
        )
        .unwrap();
        receipt["content"]["files"][0]["name"] = "metadata/../ordinary-outside-file".into();
        rewrite_layout_receipt(&dir, &mut receipt);
        assert!(
            crate::ephemeris_iceberg::verify(&dir, &location, &reference_id, &batch)
                .await
                .unwrap_err()
                .to_string()
                .contains("metadata inventory")
        );
        assert_eq!(std::fs::read(outside).unwrap(), original);
    }

    #[tokio::test]
    async fn native_scan_plan_cannot_leave_the_loaded_reference_graph() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("immutable");
        let location = crate::ephemeris_iceberg::location(&dir).unwrap();
        let batch = batch(&rows()).unwrap();
        let files = files(&batch);
        let reference_id = content_digest(&content(&batch, &files)).unwrap();
        publish_new(
            &dir,
            &files,
            content(&batch, &files),
            &batch,
            Some(&location),
            None,
        )
        .await
        .unwrap();
        let mut receipt: serde_json::Value = serde_json::from_slice(
            &std::fs::read(dir.join(crate::ephemeris_iceberg::RECEIPT)).unwrap(),
        )
        .unwrap();
        let outside = parent.path().join("outside.parquet");
        std::fs::write(&outside, b"must remain unread").unwrap();
        let authored = archives::iceberg::author_snapshot(&archives::iceberg::SnapshotInput {
            table: "ephemeris_reference_table",
            arrow_schema: &batch.schema(),
            table_location: &location,
            data_files: &[archives::iceberg::DataFileSpec {
                path: url::Url::from_file_path(&outside).unwrap().into(),
                record_count: batch.num_rows() as u64,
                file_size_in_bytes: files[1].1.len() as u64,
            }],
            snapshot_id: receipt["content"]["native_snapshot_id"].as_i64().unwrap(),
            sequence_number: 1,
            timestamp_ms: receipt["content"]["native_timestamp_ms"].as_i64().unwrap(),
            version: 1,
            prior: None,
            expire_before_ms: None,
        })
        .await
        .unwrap();
        for entry in std::fs::read_dir(dir.join("metadata")).unwrap() {
            std::fs::remove_file(entry.unwrap().path()).unwrap();
        }
        let metadata: iceberg::spec::TableMetadata = serde_json::from_slice(
            &authored
                .files
                .iter()
                .find(|(n, _)| n == "metadata/v1.metadata.json")
                .unwrap()
                .1,
        )
        .unwrap();
        receipt["content"]["native_table_uuid"] = metadata.uuid().to_string().into();
        receipt["content"]["files"] = serde_json::json!(authored.files.iter().map(|(name,bytes)| serde_json::json!({"name":name,"bytes":bytes.len(),"sha256":digest(bytes)})).collect::<Vec<_>>());
        for (name, bytes) in authored.files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        rewrite_layout_receipt(&dir, &mut receipt);
        let result = crate::ephemeris_iceberg::verify(&dir, &location, &reference_id, &batch).await;
        assert!(result.unwrap_err().to_string().contains("scan plan leaves"));
        assert_eq!(std::fs::read(outside).unwrap(), b"must remain unread");
    }

    #[tokio::test]
    async fn ordinary_artifacts_preserve_integer_bits_null_types_identity_and_existing_data() {
        let rows = rows();
        let batch = batch(&rows).unwrap();
        let files = files(&batch);
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("completed with spaces");
        let original_content = content(&batch, &files);
        let id = content_digest(&original_content).unwrap();
        publish_new(&dir, &files, original_content, &batch, None, None)
            .await
            .unwrap();
        validate_readers(&dir, &batch).unwrap();
        let (receipt, _) = existing_manifest(
            &dir,
            content(&batch, &files).from,
            content(&batch, &files).to_exclusive,
            &files[0].1,
            false,
            false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(receipt.snapshot_id, id);
        let ints = batch
            .column(3)
            .as_any()
            .downcast_ref::<Int64Array>()
            .unwrap();
        assert_eq!(ints.value(0), rows[0].tt_nanoseconds_since_j2000);
        assert!(batch.column(2).null_count() == 2 && batch.column(9).null_count() == 2);
        assert_eq!(batch.column(2).data_type(), &DataType::Float64);
        let bytes = read_bounded(&dir.join(PARQUET), MAX_FILE_BYTES).unwrap();
        let modified = std::fs::metadata(dir.join(PARQUET))
            .unwrap()
            .modified()
            .unwrap();
        assert!(
            publish_new(&dir, &files, content(&batch, &files), &batch, None, None)
                .await
                .is_err()
        );
        assert_eq!(
            read_bounded(&dir.join(PARQUET), MAX_FILE_BYTES).unwrap(),
            bytes
        );
        assert_eq!(
            std::fs::metadata(dir.join(PARQUET))
                .unwrap()
                .modified()
                .unwrap(),
            modified
        );
        assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn malformed_staged_values_fail_before_promotion_and_remove_only_own_stage() {
        let batch = batch(&rows()).unwrap();
        let parent = tempfile::tempdir().unwrap();
        let unrelated = parent.path().join("unrelated");
        std::fs::write(&unrelated, b"preserve").unwrap();
        for bad_index in [1, 2] {
            let mut files = files(&batch);
            files[bad_index].1 = b"malformed reference artifact".to_vec();
            let dir = parent.path().join("refused");
            let location = crate::ephemeris_iceberg::location(&dir).unwrap();
            for mode in [None, Some(location.as_str())] {
                // Matching hashes are insufficient: a fresh reader must reject invalid physical data.
                assert!(
                    publish_new(&dir, &files, content(&batch, &files), &batch, mode, None)
                        .await
                        .is_err()
                );
                assert!(!dir.exists());
                assert_eq!(std::fs::read(&unrelated).unwrap(), b"preserve");
                assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 1);
            }
        }
    }

    #[test]
    fn labels_cells_and_coverage_refuse_the_shapes_a_table_cannot_publish() {
        let error = label(&1).unwrap_err();
        assert!(error
            .to_string()
            .contains("reference label is not a string"));
        let missing = Float64Array::from(vec![None::<f64>]);
        assert_eq!(cell(&missing, 0).unwrap(), "");
        let flags = arrow::array::BooleanArray::from(vec![true]);
        assert!(cell(&flags, 0)
            .unwrap_err()
            .to_string()
            .contains("unsupported reference column type"));
        let from = NaiveDate::from_ymd_opt(1900, 1, 1).unwrap();
        let through = NaiveDate::from_ymd_opt(2050, 1, 1).unwrap();
        assert!(valid_coverage(
            NaiveDate::from_ymd_opt(2049, 12, 31).unwrap(),
            through
        ));
        assert!(!valid_coverage(from, through));
        assert!(!valid_coverage(from, from));
        assert!(!valid_coverage(
            NaiveDate::from_ymd_opt(1899, 12, 31).unwrap(),
            from
        ));
        assert!(!valid_coverage(
            from,
            NaiveDate::from_ymd_opt(2050, 1, 2).unwrap()
        ));
        assert!(!valid_coverage(
            from,
            NaiveDate::from_ymd_opt(2051, 1, 1).unwrap()
        ));
        assert!(!valid_coverage(
            from,
            from.checked_add_days(chrono::Days::new(367)).unwrap()
        ));
    }

    #[tokio::test]
    #[allow(clippy::err_expect)]
    async fn bundle_checks_fail_closed_before_a_source_read() {
        let manifest = crate::ephemeris_download::expected_manifest().unwrap();
        let from = NaiveDate::from_ymd_opt(1900, 1, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(1900, 1, 2).unwrap();
        let parent = tempfile::tempdir().unwrap();
        let error = publish(
            parent.path(),
            &manifest,
            from,
            from,
            &parent.path().join("out"),
            false,
            TableOperation::Generate(None),
        )
        .await
        .err()
        .expect("invalid interval");
        assert!(error
            .to_string()
            .contains("invalid bounded reference interval"));
        let error = publish(
            parent.path(),
            &manifest,
            from,
            to,
            &parent.path().join("missing"),
            false,
            TableOperation::Verify(None),
        )
        .await
        .err()
        .expect("missing bundle");
        assert!(error
            .to_string()
            .contains("promotion requires an existing complete bundle"));

        let file = parent.path().join("not-a-directory");
        std::fs::write(&file, b"x").unwrap();
        let error = existing_manifest(&file, from, to, b"{}", false, false)
            .err()
            .expect("not a directory");
        assert!(error.to_string().contains("not an ordinary directory"));
        assert!(
            existing_manifest(&parent.path().join("absent"), from, to, b"{}", false, false)
                .expect("absent directory")
                .is_none()
        );

        let oversized = parent.path().join("oversized");
        std::fs::write(&oversized, vec![1_u8; 8]).unwrap();
        let error = read_bounded(&oversized, 4).unwrap_err();
        assert!(error.to_string().contains("byte bound"));

        let batch = batch(&rows()).unwrap();
        let files = files(&batch);
        let dir = parent.path().join("completed");
        publish_new(&dir, &files, content(&batch, &files), &batch, None, None)
            .await
            .unwrap();
        for name in [
            crate::ephemeris_duckdb::RECEIPT,
            crate::ephemeris_duckdb::QUERY,
            crate::ephemeris_duckdb::DATABASE,
        ] {
            std::fs::write(dir.join(name), b"synthetic").unwrap();
        }
        let observed = storage_observation(&dir, &files[1].1, false).unwrap();
        assert_eq!(observed.files, 7);
        assert_eq!(observed.parquet_row_groups, 1);
        assert!(observed.parquet_bytes > 0);
        assert!(observed.csv_bytes > 0);
        assert_eq!(observed.duckdb_bytes, 9);
        let error =
            verify_existing_files(&dir, &[("reference.csv", b"different".to_vec())]).unwrap_err();
        assert!(error.to_string().contains("differs from its checksum"));
        let error = existing_manifest(&dir, from, to, b"different-source", false, true)
            .err()
            .expect("identity");
        assert!(error.to_string().contains("semantics or identity differ"));
    }

    #[tokio::test]
    async fn publication_refuses_bad_intervals_missing_bundles_and_unverified_sources() {
        let manifest = crate::ephemeris_download::expected_manifest().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let source = parent.path().join("source");
        std::fs::create_dir(&source).unwrap();
        let dir = parent.path().join("reference");
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        let publish_with =
            |from, to, operation| publish(&source, &manifest, from, to, &dir, false, operation);
        let error = publish_with(
            day(1899, 12, 31),
            day(1900, 1, 2),
            TableOperation::Generate(None),
        )
        .await
        .err()
        .expect("interval");
        assert!(error
            .to_string()
            .contains("invalid bounded reference interval"));
        let error = publish_with(
            day(1900, 1, 1),
            day(1900, 1, 2),
            TableOperation::Verify(None),
        )
        .await
        .err()
        .expect("promotion");
        assert!(
            error
                .to_string()
                .contains("promotion requires an existing complete bundle"),
            "{error}"
        );
        let missing_tool = parent.path().join("duckdb");
        assert!(publish_with(
            day(1900, 1, 1),
            day(1900, 1, 2),
            TableOperation::Measure(&missing_tool)
        )
        .await
        .is_err());
        assert!(publish_with(
            day(1900, 1, 1),
            day(1900, 1, 2),
            TableOperation::Generate(None)
        )
        .await
        .is_err());
        assert!(
            !dir.exists(),
            "nothing is published from an unverified source"
        );
    }

    #[test]
    fn a_source_whose_reader_panicked_is_refused() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("de440.bsp");
        std::fs::write(&path, b"synthetic").unwrap();
        let store = PinnedSource {
            file: Mutex::new(open_regular(&path).unwrap()),
            bytes: 9,
        };
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _held = store.file.lock().unwrap();
            panic!("synthetic reader panic");
        }))
        .unwrap_err();
        let error = store.read("de440.bsp").unwrap_err();
        assert!(
            error.to_string().contains("source lock unavailable"),
            "{error}"
        );
    }

    #[test]
    fn a_replaced_source_size_is_not_read() {
        let parent = tempfile::tempdir().unwrap();
        let path = parent.path().join("de440.bsp");
        std::fs::write(&path, b"0123456789abcdef").unwrap();
        let store = PinnedSource {
            file: Mutex::new(open_regular(&path).unwrap()),
            bytes: 16,
        };
        std::fs::write(&path, b"0123456789abcdefXXXX").unwrap();
        let error = store.read("de440.bsp").unwrap_err();
        assert!(
            error.to_string().contains("source size differs from pin"),
            "{error}"
        );
        let error = store.read("other").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("only the pinned DE440 source is eligible"),
            "{error}"
        );
    }

    fn table() -> EphemerisReferenceTable {
        EphemerisReferenceTable {
            schema_version: 1,
            from: NaiveDate::from_ymd_opt(1900, 1, 1).unwrap(),
            to_exclusive: NaiveDate::from_ymd_opt(1900, 1, 2).unwrap(),
            metadata: ephemeris::ReferenceMetadata {
                algorithm: "synthetic-encoding-fixture",
                provider_version: env!("CARGO_PKG_VERSION"),
                source_manifest: crate::ephemeris_download::expected_manifest().unwrap(),
                delta_t_model: "synthetic",
                delta_t_sources: ephemeris::delta_t_sources(),
                node_model: "synthetic",
                zodiac: ephemeris::Zodiac::Tropical,
                origin: ephemeris::ObserverOrigin::Geocentric,
                frame: ephemeris::CoordinateFrame::TrueOfDate,
                frame_model: "synthetic",
                north_node: ephemeris::NorthNode::Mean,
                spk_corrections: &[],
                gravitational_deflection: false,
                atmospheric_refraction: false,
                angular_unit: "degree",
                distance_unit: "kilometer",
                rate_time_unit: "day",
                rate_time_scale: "TDB",
                rate_window_seconds: 60.0,
                tt_nanoseconds_origin: "TT",
                tdb_nanoseconds_origin: "TDB",
                spk_argument: "synthetic",
                interpolation_supported: false,
            },
            rows: rows(),
        }
    }

    fn source() -> Vec<u8> {
        serde_json::to_vec_pretty(&crate::ephemeris_download::expected_manifest().unwrap()).unwrap()
    }

    fn receipt(result: TableResult) -> Option<VerifiedBundle> {
        match result {
            TableResult::Verified(verified) => Some(verified),
            _ => None,
        }
    }

    fn measurement(result: TableResult) -> Option<Observation> {
        match result {
            TableResult::Measured(observed) => Some(observed),
            _ => None,
        }
    }

    #[test]
    fn described_content_drops_the_source_manifest_and_names_every_file() {
        let table = table();
        let batch = batch(&table.rows).unwrap();
        let files = files(&batch);
        let content = describe_content(
            &table,
            &files,
            batch.num_rows(),
            table.from,
            table.to_exclusive,
        )
        .unwrap();
        assert_eq!(content.format, FORMAT);
        assert_eq!(content.row_count, 2);
        assert!(content.metadata.get("source_manifest").is_none());
        assert_eq!(content.metadata["algorithm"], "synthetic-encoding-fixture");
        assert_eq!(content.source_manifest_sha256, digest(&files[0].1));
        assert_eq!(
            content
                .files
                .iter()
                .map(|f| f.name.as_str())
                .collect::<Vec<_>>(),
            [SOURCE, PARQUET, CSV]
        );
    }

    #[tokio::test]
    async fn a_calculated_table_publishes_then_reverifies_and_refuses_drift() {
        let table = table();
        let (from, to) = (table.from, table.to_exclusive);
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("reference");
        let reload = || {
            existing_manifest(&dir, from, to, &source(), false, false)
                .unwrap()
                .unwrap()
        };
        let ready = publish_table(
            &dir,
            &table,
            source(),
            None,
            None,
            None,
            &TableOperation::Generate(None),
        )
        .await
        .unwrap();
        assert!(matches!(ready, TableResult::Ready));
        assert!(receipt(ready).is_none());
        for name in [MANIFEST, SOURCE, PARQUET, CSV] {
            assert!(dir.join(name).is_file(), "{name} missing");
        }

        let saved = reload();
        let snapshot = saved.0.snapshot_id.clone();
        let derived = saved.1.clone();
        let verified = publish_table(
            &dir,
            &table,
            source(),
            Some(saved),
            None,
            None,
            &TableOperation::Verify(None),
        )
        .await
        .unwrap();
        let verified = receipt(verified).expect("verification returns a receipt");
        assert_eq!(verified.snapshot_id, snapshot);
        assert_eq!(verified.derived_sha256, derived);
        assert_eq!((verified.from, verified.to_exclusive), (from, to));
        assert_eq!(verified.source_sha256, digest(&source()));
        assert!(verified.iceberg_sha256.is_none() && verified.duckdb_sha256.is_none());

        let saved = reload();
        assert!(matches!(
            publish_table(
                &dir,
                &table,
                source(),
                Some(saved),
                None,
                None,
                &TableOperation::Generate(None),
            )
            .await
            .unwrap(),
            TableResult::Ready
        ));

        let mut changed = table.clone();
        changed.rows[0].position.declination_deg = -23.0;
        let saved = reload();
        let error = publish_table(
            &dir,
            &changed,
            source(),
            Some(saved),
            None,
            None,
            &TableOperation::Verify(None),
        )
        .await
        .err()
        .unwrap();
        assert!(
            error
                .to_string()
                .contains("settings or file identities differ"),
            "{error}"
        );

        std::fs::write(dir.join(CSV), b"tampered").unwrap();
        let saved = reload();
        let error = publish_table(
            &dir,
            &table,
            source(),
            Some(saved),
            None,
            None,
            &TableOperation::Verify(None),
        )
        .await
        .err()
        .unwrap();
        assert!(
            error.to_string().contains("differs from its checksum"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_iceberg_table_publishes_and_reverifies_its_snapshot() {
        let table = table();
        let (from, to) = (table.from, table.to_exclusive);
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("reference");
        let location = crate::ephemeris_iceberg::location(&dir).unwrap();
        publish_table(
            &dir,
            &table,
            source(),
            None,
            Some(location.clone()),
            None,
            &TableOperation::Generate(None),
        )
        .await
        .unwrap();
        let saved = existing_manifest(&dir, from, to, &source(), true, false)
            .unwrap()
            .unwrap();
        let verified = publish_table(
            &dir,
            &table,
            source(),
            Some(saved),
            Some(location),
            None,
            &TableOperation::Verify(None),
        )
        .await
        .unwrap();
        let verified = receipt(verified).expect("verification returns a receipt");
        assert!(verified.iceberg_sha256.is_some());
    }

    #[tokio::test]
    async fn an_observation_counts_days_rows_bodies_and_storage() {
        let table = table();
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("reference");
        publish_table(
            &dir,
            &table,
            source(),
            None,
            None,
            None,
            &TableOperation::Generate(None),
        )
        .await
        .unwrap();
        for name in [
            crate::ephemeris_duckdb::RECEIPT,
            crate::ephemeris_duckdb::QUERY,
            crate::ephemeris_duckdb::DATABASE,
        ] {
            std::fs::write(dir.join(name), b"synthetic").unwrap();
        }
        let bytes = read_bounded(&dir.join(MANIFEST), MAX_MANIFEST_BYTES).unwrap();
        let saved: DerivedManifest = serde_json::from_slice(&bytes).unwrap();
        let batch = batch(&table.rows).unwrap();
        let parquet = std::fs::read(dir.join(PARQUET)).unwrap();
        let observed = observation(
            &dir,
            &saved,
            &batch,
            &parquet,
            false,
            crate::ephemeris_duckdb::QueryObservations::default(),
        )
        .unwrap();
        let value = serde_json::to_value(&observed).unwrap();
        assert_eq!(value["coverage_days"], 1);
        assert_eq!(value["row_count"], 2);
        assert_eq!(value["body_count"], 2);
        assert_eq!(value["reference_snapshot_id"], saved.snapshot_id.as_str());
        assert_eq!(value["storage"]["files"], 7);
        assert_eq!(value["storage"]["duckdb_bytes"], 9);
        assert_eq!(value["context"]["os"], std::env::consts::OS);

        let wrong = RecordBatch::try_from_iter([(
            "body",
            Arc::new(Int64Array::from(vec![1_i64])) as ArrayRef,
        )])
        .unwrap();
        let error = observation(
            &dir,
            &saved,
            &wrong,
            &parquet,
            false,
            crate::ephemeris_duckdb::QueryObservations::default(),
        )
        .err()
        .unwrap();
        assert!(error.to_string().contains("reference body type"));
    }

    use crate::ephemeris_duckdb::{QueryObservations, Reference, Step, DATABASE, QUERY, RECEIPT};

    /// Writes the snapshot files a bundle lists, refusing one it did not write.
    struct SyntheticSnapshot {
        /// The files `author` writes.
        files: &'static [&'static str],
    }

    const SYNTHETIC: SyntheticSnapshot = SyntheticSnapshot {
        files: &[RECEIPT, QUERY, DATABASE],
    };

    impl SnapshotTool for SyntheticSnapshot {
        fn author<'a>(&'a self, dir: &'a Path, reference: &'a Reference<'a>) -> Step<'a, ()> {
            Box::pin(async move {
                for name in self.files {
                    write_new(&dir.join(name), reference.snapshot_id.as_bytes())?;
                }
                Ok(())
            })
        }

        fn verify<'a>(&'a self, dir: &'a Path, reference: &'a Reference<'a>) -> Step<'a, String> {
            Box::pin(async move {
                let receipt = std::fs::read(dir.join(RECEIPT))?;
                ensure!(
                    receipt == reference.snapshot_id.as_bytes(),
                    "synthetic snapshot differs"
                );
                Ok(digest(&receipt))
            })
        }

        fn measure<'a>(&'a self, _: &'a Path, _: &'a Reference<'a>) -> Step<'a, QueryObservations> {
            Box::pin(async { Ok(QueryObservations::default()) })
        }
    }

    /// A bundle with a portable snapshot publishes both together, then
    /// reverifies or measures the pair without rewriting either.
    #[tokio::test]
    async fn a_snapshot_publishes_verifies_and_measures_with_its_bundle() {
        use crate::ephemeris_download::{report_result, MAX_REPORT_BYTES};
        use std::process::ExitCode;

        let table = table();
        let (from, to) = (table.from, table.to_exclusive);
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("reference");
        let run = |saved, operation| {
            let (dir, table) = (&dir, &table);
            async move {
                publish_table(
                    dir,
                    table,
                    source(),
                    saved,
                    None,
                    Some(&SYNTHETIC),
                    &operation,
                )
                .await
            }
        };
        let reload = || existing_manifest(&dir, from, to, &source(), false, true).unwrap();
        let ready = run(None, TableOperation::Generate(None)).await.unwrap();
        assert!(measurement(ready).is_none());
        let snapshot = reload().unwrap().0.snapshot_id;

        let verified = run(reload(), TableOperation::Verify(None)).await.unwrap();
        let verified = receipt(verified).expect("verification returns a receipt");
        assert_eq!(verified.duckdb_sha256, Some(digest(snapshot.as_bytes())));

        let measured = run(reload(), TableOperation::Measure(Path::new("synthetic")))
            .await
            .unwrap();
        let mut observed = measurement(measured).expect("measurement returns an observation");
        assert_eq!(observed.reference_snapshot_id, snapshot);
        assert_eq!((observed.coverage_days, observed.row_count), (1, 2));

        observed.reference_snapshot_id = "x".repeat(MAX_REPORT_BYTES);
        let oversized = report_result(Ok(TableResult::Measured(observed)), false);
        assert_eq!(oversized, ExitCode::FAILURE);
        let measured = run(reload(), TableOperation::Measure(Path::new("synthetic"))).await;
        assert_eq!(report_result(measured, false), ExitCode::SUCCESS);

        std::fs::write(dir.join(RECEIPT), b"changed").unwrap();
        let error = run(reload(), TableOperation::Verify(None))
            .await
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("synthetic snapshot differs"),
            "{error}"
        );

        std::fs::write(dir.join(DATABASE), vec![0; MAX_FILE_BYTES + 1]).unwrap();
        let error = run(reload(), TableOperation::Measure(Path::new("synthetic")))
            .await
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("artifact exceeds its bound"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn an_operation_needs_its_bundle_and_every_snapshot_file_before_publishing() {
        let table = table();
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("reference");
        let run = |tool, operation| {
            let (dir, table) = (&dir, &table);
            let dates = (table.from, table.to_exclusive);
            async move {
                let calculate = || Ok(table.clone());
                publish_calculated(dates, source(), dir, false, tool, &operation, calculate).await
            }
        };
        let measure = TableOperation::Measure(Path::new("synthetic"));
        for (tool, operation, reason) in [
            (
                Some(&SYNTHETIC as &dyn SnapshotTool),
                measure,
                "measurement requires an existing complete bundle",
            ),
            (
                None,
                TableOperation::Verify(None),
                "promotion requires an existing complete bundle",
            ),
            (
                Some(&SyntheticSnapshot { files: &[] }),
                TableOperation::Generate(None),
                "not a complete reference bundle",
            ),
        ] {
            let error = run(tool, operation).await.err().expect(reason);
            assert!(error.to_string().contains(reason), "{error}");
            assert_eq!(std::fs::read_dir(parent.path()).unwrap().count(), 0);
        }
        let ready = run(None, TableOperation::Generate(None)).await.unwrap();
        assert!(matches!(ready, TableResult::Ready));
        let verified = run(None, TableOperation::Verify(None)).await.unwrap();
        assert!(receipt(verified).is_some());
    }

    /// A bundle that matches its manifest still has to hold the pinned kernel.
    #[tokio::test]
    async fn a_source_that_is_not_the_kernel_is_never_calculated() {
        let mut manifest = crate::ephemeris_download::expected_manifest().unwrap();
        let bytes = b"synthetic kernel";
        manifest.files[0].bytes = bytes.len() as u64;
        manifest.files[0].sha256 = digest(bytes);
        let parent = tempfile::tempdir().unwrap();
        let source = parent.path().join("source");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("de440.bsp"), bytes).unwrap();
        std::fs::write(source.join(SOURCE), serde_json::to_vec(&manifest).unwrap()).unwrap();
        verify_bundle(&source, &manifest).unwrap();
        let from = NaiveDate::from_ymd_opt(1900, 1, 1).unwrap();
        let to = NaiveDate::from_ymd_opt(1900, 1, 2).unwrap();
        assert!(calculate_table(&source, &manifest, from, to).is_err());
    }

    /// A path through a file is an error to report, not an absent bundle.
    #[test]
    fn a_bundle_path_through_a_file_is_an_error() {
        let parent = tempfile::tempdir().unwrap();
        std::fs::write(parent.path().join("file"), b"").unwrap();
        let day = NaiveDate::from_ymd_opt(1900, 1, 1).unwrap();
        let inside = parent.path().join("file").join("reference");
        assert!(existing_manifest(&inside, day, day, b"", false, false).is_err());
    }
}
