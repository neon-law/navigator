//! Fail-closed relation inventory for a Data Export.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use sqlx::{Postgres, Transaction};
use store::postgres::archive_rows::ArchiveRows;

mod graph;

/// Catalog identity, independent of the connection's search path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relation {
    pub schema: String,
    pub name: String,
    pub kind: RelationKind,
    pub accessible: bool,
}

/// Catalog kind used to review which relations have stored rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Table,
    PartitionedTable,
    MaterializedView,
    Sequence,
    View,
    ForeignTable,
    /// A portable projection computed during capture without a live relation.
    Derived,
}

/// Reviewed logical coverage for one exact relation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Rule {
    Export(Relation),
    AssistantChatRetention { relation: Relation, reason: String },
    Derived { relation: Relation, reason: String },
}

/// Expected inventory of one database, supplied from its reviewed schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverageManifest {
    pub relations: Vec<Rule>,
}

impl Rule {
    pub(super) fn relation(&self) -> &Relation {
        match self {
            Self::Export(relation)
            | Self::AssistantChatRetention { relation, .. }
            | Self::Derived { relation, .. } => relation,
        }
    }

    /// Apply the reviewed Navigator row scope to a stored relation.
    #[must_use]
    pub fn navigator_export(relation: Relation) -> Self {
        match ArchiveRows::navigator(&relation.schema, &relation.name) {
            ArchiveRows::All => Self::Export(relation),
            ArchiveRows::ChatSchemaOnly => Self::AssistantChatRetention {
                relation,
                reason: "Assistant Chats expire without an archival copy. Preserve only the relation schema.".into(),
            },
            ArchiveRows::StandaloneAssistantTurns => Self::AssistantChatRetention {
                relation,
                reason: "Preserve standalone transcripts. Assistant Turns linked to a Chat expire with their Chat.".into(),
            },
        }
    }

    fn exported(&self) -> bool {
        self.relation().kind != RelationKind::View
    }
}

impl CoverageManifest {
    /// Refuse drift, inaccessible rows, duplicate identities, and exclusions
    /// outside the reviewed rules. Stored relations retain their exported schema.
    pub fn verify(&self, observed: &[Relation]) -> Result<()> {
        let mut expected = BTreeMap::new();
        for rule in &self.relations {
            let relation = rule.relation();
            if expected
                .insert((&relation.schema, &relation.name), rule)
                .is_some()
            {
                bail!("duplicate coverage identity");
            }
            match rule {
                Rule::Derived { reason, .. }
                    if relation.kind == RelationKind::Derived
                        && graph::Projection::for_relation(relation).is_some()
                        && relation.accessible
                        && !reason.trim().is_empty() => {}
                Rule::Export(relation) | Rule::AssistantChatRetention { relation, .. }
                    if !relation.accessible =>
                {
                    bail!("export rules must require accessible stored data");
                }
                Rule::AssistantChatRetention { relation, reason }
                    if relation.kind != RelationKind::Table
                        || ArchiveRows::navigator(&relation.schema, &relation.name)
                            == ArchiveRows::All
                        || reason.trim().is_empty() =>
                {
                    bail!("Assistant Chat retention applies only to the two reviewed tables");
                }
                Rule::Derived { reason, .. }
                    if relation.kind != RelationKind::View || reason.trim().is_empty() =>
                {
                    bail!("only an explicitly justified ordinary view can be excluded");
                }
                Rule::Export(_)
                    if matches!(
                        relation.kind,
                        RelationKind::View | RelationKind::ForeignTable | RelationKind::Derived
                    ) =>
                {
                    bail!("view or foreign source requires a separate coverage contract");
                }
                _ => {}
            }
        }
        let mut seen = BTreeSet::new();
        for relation in observed {
            let identity = (&relation.schema, &relation.name);
            if !seen.insert(identity) {
                bail!("duplicate observed identity");
            }
            let Some(rule) = expected.get(&identity) else {
                bail!(
                    "unclassified relation {}.{}",
                    relation.schema,
                    relation.name
                );
            };
            if rule.relation().kind != relation.kind {
                bail!(
                    "relation kind changed for {}.{}",
                    relation.schema,
                    relation.name
                );
            }
            if rule.exported() && !relation.accessible {
                bail!(
                    "inaccessible relation {}.{}",
                    relation.schema,
                    relation.name
                );
            }
        }
        let catalog_count = expected
            .values()
            .filter(|rule| rule.relation().kind != RelationKind::Derived)
            .count();
        if seen.len() != catalog_count {
            bail!("expected relation dropped from database");
        }
        Ok(())
    }

    pub(crate) fn verify_source(&self, observed: &[Relation], navigator: bool) -> Result<()> {
        self.verify(observed)?;
        let chat_schema = observed.iter().any(|relation| {
            ArchiveRows::navigator(&relation.schema, &relation.name) == ArchiveRows::ChatSchemaOnly
        });
        for rule in &self.relations {
            let relation = rule.relation();
            if !navigator && relation.kind == RelationKind::Derived {
                bail!("portable graph coverage requires the Navigator source");
            }
            let protected =
                ArchiveRows::navigator(&relation.schema, &relation.name) != ArchiveRows::All;
            let reviewed = matches!(rule, Rule::AssistantChatRetention { .. });
            if reviewed != (navigator && chat_schema && protected) {
                bail!(
                    "Assistant Chat retention coverage differs for {}.{}",
                    relation.schema,
                    relation.name
                );
            }
        }
        Ok(())
    }
}

/// The kind PostgreSQL's one-letter `relkind` names.
fn relation_kind(relkind: &str) -> Result<RelationKind> {
    Ok(match relkind {
        "r" => RelationKind::Table,
        "p" => RelationKind::PartitionedTable,
        "m" => RelationKind::MaterializedView,
        "S" => RelationKind::Sequence,
        "v" => RelationKind::View,
        "f" => RelationKind::ForeignTable,
        _ => bail!("unsupported relation kind"),
    })
}

/// Read `pg_catalog`, rather than `information_schema`, so missing grants do
/// not hide persistent tables. Include extension-owned AGE catalogs and graph
/// tables, DBOS, migration ledgers, and PostgreSQL large-object storage.
pub async fn inventory(tx: &mut Transaction<'_, Postgres>) -> Result<Vec<Relation>> {
    let rows: Vec<(String, String, String, bool)> = sqlx::query_as(
        "SELECT n.nspname::text, c.relname::text, c.relkind::text,
         has_schema_privilege(n.oid, 'USAGE') AND CASE WHEN c.relkind = 'S'
         THEN has_sequence_privilege(c.oid, 'SELECT')
         ELSE has_table_privilege(c.oid, 'SELECT') AND NOT row_security_active(c.oid) END
         FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
         WHERE c.relkind IN ('r','p','m','S','v','f') AND
         ((n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_toast'
           AND n.nspname !~ '^pg_temp_')
          OR (n.nspname = 'pg_catalog' AND c.relname IN ('pg_largeobject','pg_largeobject_metadata')))
         ORDER BY n.nspname, c.relname",
    ).fetch_all(&mut **tx).await?;
    rows.into_iter()
        .map(|(schema, name, kind, accessible)| {
            let kind = relation_kind(&kind)?;
            Ok(Relation {
                schema,
                name,
                kind,
                accessible,
            })
        })
        .collect()
}

/// A review draft of `observed`: an export rule for every stored relation, and
/// a derived rule with an empty reason for every ordinary view. The empty
/// reason fails [`CoverageManifest::verify`] until a reviewer writes how the
/// view is rebuilt, so a draft can never be committed unread.
#[must_use]
pub fn draft(observed: Vec<Relation>) -> CoverageManifest {
    CoverageManifest {
        relations: observed
            .into_iter()
            .map(|relation| match relation.kind {
                RelationKind::View => Rule::Derived {
                    relation,
                    reason: String::new(),
                },
                _ => Rule::Export(Relation {
                    accessible: true,
                    ..relation
                }),
            })
            .collect(),
    }
}

/// Reviewed inventories for the two required databases. Configuration contains
/// schema identities and exclusion reasons, never row data or credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfiguredCoverage {
    pub navigator: CoverageManifest,
    pub forgejo: CoverageManifest,
}

/// One independently owned PostgreSQL database and its reviewed inventory.
pub struct DatabaseSource<'a> {
    pub name: &'a str,
    pub pool: &'a sqlx::PgPool,
    pub coverage: &'a CoverageManifest,
}

/// One source's independently acquired extraction watermark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DatabaseManifest {
    pub database: String,
    pub database_name: String,
    pub cutoff_at: chrono::DateTime<chrono::Utc>,
    pub snapshot: String,
    pub server_version: String,
    pub extensions: Vec<(String, String)>,
    pub column_schema_sha256: String,
    pub coverage: CoverageManifest,
    pub tables: Vec<crate::postgres::PostgresTableEntry>,
    /// Sequence values are read outside MVCC. They require source-specific
    /// reconciliation before a restored database admits writes.
    pub non_mvcc_relations: Vec<Relation>,
    pub iceberg_metadata_keys: Vec<String>,
    pub schemas: Vec<TableSchema>,
    #[serde(default)]
    pub recovery_plan: Option<store::postgres::native_origin::recovery_plan::RecoveryPlan>,
}

/// Column input types needed by a source-specific schema/restore procedure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSchema {
    pub relation: Relation,
    pub columns: Vec<(String, String)>,
}

/// Both sources completed. This is explicitly not a shared recovery point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedManifest {
    #[serde(default)]
    pub format_version: u32,
    pub generation: uuid::Uuid,
    pub databases: Vec<DatabaseManifest>,
    pub cross_database_atomic: bool,
}

/// Extract both databases before writing objects, then publish the paired
/// manifest last. No source generation is published independently. Failed
/// writes may leave unreferenced objects; readers require the final manifest.
/// Git, LFS, attachments and document-object bytes require separate backups.
pub async fn export_pair(
    navigator: DatabaseSource<'_>,
    forgejo: DatabaseSource<'_>,
    storage: &dyn cloud::StorageService,
    location_base: &str,
) -> Result<PairedManifest> {
    if navigator.name != "navigator" || forgejo.name != "forgejo" {
        bail!("paired coverage requires navigator and forgejo source identities");
    }
    crate::write::policy(storage).await?;
    let generation = uuid::Uuid::new_v4();
    let mut databases = Vec::new();
    let mut objects = Vec::new();
    for source in [navigator, forgejo] {
        let extracted = extract_database(source, generation).await?;
        databases.push(extracted.manifest);
        objects.extend(extracted.objects);
    }
    if databases[0].database_name == databases[1].database_name {
        bail!("paired sources must connect to distinct databases");
    }
    for (key, bytes) in objects {
        crate::write::object(storage, &key, &bytes, "application/vnd.apache.parquet").await?;
    }
    for database in &mut databases {
        let lane = format!("postgres/{}/_paired/{generation}", database.database);
        for entry in &database.tables {
            let table = entry
                .key
                .strip_prefix(&format!("{lane}/"))
                .and_then(|key| key.split_once("/data/").map(|(table, _)| table))
                .expect("invariant: the extraction above keyed each table under this lane");
            let authored = crate::author_iceberg_for_prefix(
                storage,
                crate::PromotionRequest {
                    lane: &lane,
                    table,
                    location_base,
                    run_date: database.cutoff_at.date_naive(),
                    data_key: Some(&entry.key),
                    snapshot_id: 1,
                    timestamp_ms: database.cutoff_at.timestamp_millis(),
                    expire_before_ms: None,
                },
            )
            .await?
            .expect("invariant: a promotion that names its data file authors it or fails");
            database.iceberg_metadata_keys.push(format!(
                "{lane}/{table}/metadata/v{}.metadata.json",
                authored.version
            ));
        }
    }
    let manifest = PairedManifest {
        format_version: 1,
        generation,
        databases,
        cross_database_atomic: false,
    };
    let marker_key = format!("postgres/_paired/{generation}.json");
    write_paired_manifest(storage, &marker_key, &manifest).await
}

/// Publish the generation's `PairedManifest` at its commit-point marker
/// key. On a retention-locked lane the marker is a create-only write and
/// is never rewritten: losing the create race means the generation was
/// already committed, and the standing manifest is returned instead.
async fn write_paired_manifest(
    storage: &dyn cloud::StorageService,
    key: &str,
    manifest: &PairedManifest,
) -> Result<PairedManifest> {
    let bytes = serde_json::to_vec_pretty(manifest)?;
    let locked = storage
        .retention_locked()
        .await
        .context("probe the archive bucket's retention policy")?;
    if locked {
        if storage
            .put_immutable(key, &bytes, "application/json")
            .await
            .is_err()
        {
            // The marker exists — this generation is already committed.
            // Never rewrite it; read back the standing manifest.
            let standing = storage
                .get(key)
                .await
                .with_context(|| format!("read the standing paired manifest at {key}"))?;
            let committed: PairedManifest = serde_json::from_slice(&standing.bytes)
                .with_context(|| format!("parse the standing paired manifest at {key}"))?;
            return Ok(committed);
        }
    } else {
        storage
            .put(key, &bytes, "application/json")
            .await
            .with_context(|| format!("write the paired manifest marker at {key}"))?;
    }
    Ok(manifest.clone())
}

pub(super) struct ExtractedDatabase {
    pub(super) manifest: DatabaseManifest,
    pub(super) objects: Vec<(String, Vec<u8>)>,
}

pub(super) async fn extract_database(
    source: DatabaseSource<'_>,
    generation: uuid::Uuid,
) -> Result<ExtractedDatabase> {
    extract_database_with_bounds(source, generation, None).await
}

async fn source_table_schema(
    tx: &mut Transaction<'_, Postgres>,
    rule: &Rule,
    navigator: bool,
) -> Result<(TableSchema, ArchiveRows)> {
    let relation = rule.relation();
    let columns: Vec<(String, String)> = sqlx::query_as(
        "SELECT a.attname::text, format_type(a.atttypid, a.atttypmod) FROM pg_attribute a
         JOIN pg_class c ON c.oid = a.attrelid JOIN pg_namespace n ON n.oid = c.relnamespace
         WHERE n.nspname = $1 AND c.relname = $2 AND a.attnum > 0 AND NOT a.attisdropped ORDER BY a.attnum"
    ).bind(&relation.schema).bind(&relation.name).fetch_all(&mut **tx).await?;
    let protected = ArchiveRows::navigator(&relation.schema, &relation.name);
    let projection = if matches!(rule, Rule::AssistantChatRetention { .. }) {
        protected
    } else {
        if navigator
            && protected == ArchiveRows::StandaloneAssistantTurns
            && columns.iter().any(|(name, _)| name == "assistant_chat_id")
        {
            bail!("linked Assistant Turns require the reviewed retention rule");
        }
        ArchiveRows::All
    };
    Ok((
        TableSchema {
            relation: relation.clone(),
            columns,
        },
        projection,
    ))
}

async fn capture_relation(
    tx: &mut Transaction<'_, Postgres>,
    rule: &Rule,
    navigator: bool,
    bounds: Option<&crate::postgres::ExportBounds>,
) -> Result<(TableSchema, usize, Vec<u8>)> {
    let relation = rule.relation();
    if let Some(graph) = graph::Projection::for_relation(relation) {
        let schema = TableSchema {
            relation: relation.clone(),
            columns: graph
                .columns()
                .iter()
                .map(|(name, pg_type)| (name.to_string(), pg_type.to_string()))
                .collect(),
        };
        let (rows, bytes) = crate::postgres::export_derived_bounded(
            tx,
            graph.sql(),
            graph.columns(),
            "graphid",
            bounds,
        )
        .await
        .with_context(|| format!("export derived graph relation {}", relation.name))?;
        return Ok((schema, rows, bytes));
    }

    let (schema, projection) = source_table_schema(tx, rule, navigator).await?;
    let (rows, bytes) = crate::postgres::export_table_bounded(
        tx,
        &relation.schema,
        &relation.name,
        None,
        bounds,
        projection,
    )
    .await?;
    Ok((schema, rows, bytes))
}

pub(super) async fn extract_database_with_bounds(
    source: DatabaseSource<'_>,
    generation: uuid::Uuid,
    bounds: Option<&crate::postgres::ExportBounds>,
) -> Result<ExtractedDatabase> {
    let mut objects = Vec::new();
    let mut encoded = 0usize;
    let mut tx = source.pool.begin().await?;
    sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY; SET LOCAL search_path = pg_catalog; SET LOCAL row_security = off; SET LOCAL statement_timeout = '300s'; SET LOCAL TimeZone='UTC'; SET LOCAL DateStyle='ISO, YMD'; SET LOCAL extra_float_digits=3; SET LOCAL bytea_output='hex'; SET LOCAL IntervalStyle='iso_8601'; SET LOCAL lc_monetary='C'")
        .execute(&mut *tx).await?;
    let (cutoff_at, snapshot, database_name, server_version): (chrono::DateTime<chrono::Utc>, String, String, String) =
        sqlx::query_as(
            "SELECT clock_timestamp(), pg_current_snapshot()::text, current_database()::text, current_setting('server_version')",
        )
        .fetch_one(&mut *tx)
        .await?;
    source
        .coverage
        .verify_source(&inventory(&mut tx).await?, source.name == "navigator")?;
    let extensions =
        sqlx::query_as("SELECT extname::text, extversion::text FROM pg_extension ORDER BY extname")
            .fetch_all(&mut *tx)
            .await?;
    let mut tables = Vec::new();
    let mut schemas = Vec::new();
    for rule in source
        .coverage
        .relations
        .iter()
        .filter(|rule| rule.exported())
    {
        let relation = rule.relation();
        let (schema, rows, bytes) =
            capture_relation(&mut tx, rule, source.name == "navigator", bounds).await?;
        schemas.push(schema);
        encoded = encoded
            .checked_add(bytes.len())
            .context("capture byte count overflow")?;
        if let Some(bounds) = bounds {
            anyhow::ensure!(
                encoded <= bounds.generation_bytes,
                "capture byte bound exceeded"
            );
        }
        let table = format!("{}.{}", relation.schema, relation.name);
        // Encode each name component to avoid object-prefix collisions.
        let key = format!(
            "postgres/{}/_paired/{generation}/{}_{}/data/dt={}/snapshot.parquet",
            source.name,
            hex_component(&relation.schema),
            hex_component(&relation.name),
            cutoff_at.date_naive()
        );
        tables.push(crate::postgres::PostgresTableEntry {
            table,
            rows,
            bytes: bytes.len(),
            key: key.clone(),
            sha256: crate::postgres::sha256_hex(&bytes),
        });
        objects.push((key, bytes));
    }
    let mut recovery_plan = capture_recovery_plan(source.name, &mut tx).await?;
    if let Some(plan) = &mut recovery_plan {
        bind_exported_sequences(plan, &schemas, &tables, &objects)?;
    }
    tx.rollback().await?;
    let column_schema_sha256 = crate::postgres::sha256_hex(&serde_json::to_vec(&schemas)?);
    let manifest = DatabaseManifest {
        database: source.name.into(),
        database_name,
        cutoff_at,
        snapshot,
        server_version,
        extensions,
        column_schema_sha256,
        coverage: source.coverage.clone(),
        tables,
        non_mvcc_relations: source
            .coverage
            .relations
            .iter()
            .filter_map(|rule| match rule {
                Rule::Export(relation) if relation.kind == RelationKind::Sequence => {
                    Some(relation.clone())
                }
                _ => None,
            })
            .collect(),
        iceberg_metadata_keys: Vec::new(),
        schemas,
        recovery_plan,
    };
    Ok(ExtractedDatabase { manifest, objects })
}

async fn capture_recovery_plan(
    source_name: &str,
    tx: &mut Transaction<'_, Postgres>,
) -> Result<Option<store::postgres::native_origin::recovery_plan::RecoveryPlan>> {
    let recovery_plan = if source_name == "navigator" {
        match store::postgres::native_origin::recovery_plan::capture(tx).await {
            Ok(plan) => plan,
            // Coverage and the raw authority rows remain recoverable evidence
            // during an unsupported or pending upgrade. They authorize no native
            // activation; catalog/storage failures still fail the generation.
            Err(
                store::postgres::native_origin::OriginError::Recovery
                | store::postgres::native_origin::OriginError::Identity,
            ) => None,
            Err(error) => return Err(error.into()),
        }
    } else {
        None
    };
    Ok(recovery_plan)
}

fn bind_exported_sequences(
    plan: &mut store::postgres::native_origin::recovery_plan::RecoveryPlan,
    schemas: &[TableSchema],
    tables: &[crate::postgres::PostgresTableEntry],
    objects: &[(String, Vec<u8>)],
) -> Result<()> {
    use arrow::array::{Array as _, BooleanArray, Int64Array};
    for ((schema, entry), (_, bytes)) in schemas.iter().zip(tables).zip(objects) {
        if schema.relation.kind != RelationKind::Sequence {
            continue;
        }
        let mut reader = parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder::try_new(
            bytes::Bytes::copy_from_slice(bytes),
        )?
        .build()?;
        let batch = reader
            .next()
            .transpose()?
            .context("sequence Parquet state missing")?;
        if batch.num_rows() != 1 || reader.next().is_some() {
            bail!("invalid sequence export rows");
        }
        let last = batch
            .column_by_name("last_value")
            .and_then(|a| a.as_any().downcast_ref::<Int64Array>())
            .context("sequence last value")?
            .value(0);
        let called = batch
            .column_by_name("is_called")
            .and_then(|a| a.as_any().downcast_ref::<BooleanArray>())
            .context("sequence called")?
            .value(0);
        plan.bind_exported_sequence(&schema.relation.schema, &schema.relation.name, last, called)?;
        if entry.rows != 1 {
            bail!("sequence manifest rows differ");
        }
    }
    Ok(())
}

fn hex_component(value: &str) -> String {
    use std::fmt::Write as _;
    value
        .as_bytes()
        .iter()
        .fold(String::new(), |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        })
}

#[cfg(test)]
mod tests {
    use super::{write_paired_manifest, PairedManifest};
    use super::{CoverageManifest, Relation, RelationKind, Rule};
    use crate::test_support::CollisionStorage;
    use cloud::StorageService;

    /// Only the Navigator source carries the portable graph and the chat
    /// retention rules, and only the two reviewed projections are portable.
    #[test]
    fn a_source_is_admitted_only_with_the_rules_that_belong_to_it() {
        let relation = |schema: &str, name: &str, kind| Relation {
            schema: schema.into(),
            name: name.into(),
            kind,
            accessible: true,
        };
        let derived = |name: &str| Rule::Derived {
            relation: relation("navigator_graph", name, RelationKind::Derived),
            reason: "synthetic projection".into(),
        };
        let refusal = |rules: Vec<Rule>, observed: &[Relation], navigator: bool| {
            let manifest = CoverageManifest { relations: rules };
            manifest
                .verify_source(observed, navigator)
                .err()
                .map(|error| error.to_string())
        };
        assert_eq!(refusal(vec![derived("graph_vertex")], &[], true), None);
        assert_eq!(refusal(vec![derived("graph_edge")], &[], true), None);
        let unreviewed = refusal(vec![derived("graph_other")], &[], true).unwrap();
        assert!(unreviewed.contains("ordinary view"), "{unreviewed}");
        let foreign = refusal(vec![derived("graph_vertex")], &[], false).unwrap();
        assert!(
            foreign.contains("requires the Navigator source"),
            "{foreign}"
        );
        let chat = relation("public", "assistant_chat", RelationKind::Table);
        let exported = vec![Rule::Export(chat.clone())];
        let unretained = refusal(exported, std::slice::from_ref(&chat), true).unwrap();
        assert!(unretained.contains("retention coverage"), "{unretained}");
    }

    /// The marker is the generation's commit point: on a retention-locked
    /// lane an existing marker is never rewritten — the standing manifest
    /// is returned instead.
    #[tokio::test]
    async fn the_paired_marker_is_never_rewritten_on_a_locked_lane() {
        let storage = CollisionStorage::locked();
        let generation = uuid::Uuid::new_v4();
        let key = format!("postgres/_paired/{generation}.json");
        let committed = PairedManifest {
            format_version: 1,
            generation,
            databases: Vec::new(),
            cross_database_atomic: false,
        };

        let first = write_paired_manifest(storage.as_ref(), &key, &committed)
            .await
            .unwrap();
        let standing = storage.get(&key).await.unwrap().bytes;

        let rerun = write_paired_manifest(storage.as_ref(), &key, &committed)
            .await
            .unwrap();
        assert_eq!(rerun, first, "the standing manifest is the run's answer");
        assert_eq!(
            storage.get(&key).await.unwrap().bytes,
            standing,
            "the marker was rewritten"
        );
    }

    /// A marker that no longer parses is an error, never a fresh commit.
    #[tokio::test]
    async fn a_damaged_standing_marker_is_refused_and_left_in_place() {
        let storage = CollisionStorage::locked();
        let generation = uuid::Uuid::new_v4();
        let manifest = PairedManifest {
            format_version: 1,
            generation,
            databases: Vec::new(),
            cross_database_atomic: false,
        };
        let damaged = b"synthetic damage";
        storage
            .put_immutable("marker", damaged, "application/json")
            .await
            .unwrap();
        let refused = write_paired_manifest(storage.as_ref(), "marker", &manifest).await;
        assert!(refused
            .unwrap_err()
            .to_string()
            .contains("parse the standing"));
        assert_eq!(storage.get("marker").await.unwrap().bytes, damaged);
        let unwritable = storage.unwritable();
        let refused = write_paired_manifest(&unwritable, "other", &manifest).await;
        assert!(refused
            .unwrap_err()
            .to_string()
            .contains("read the standing"));
    }

    /// Two names for one database, or the wrong names, would pass one backup
    /// off as both; neither may publish anything.
    #[tokio::test]
    async fn a_pair_needs_two_named_and_distinct_databases() {
        store::test_support::with_postgres(async {
            let only = crate::postgres::tests::ForgejoDatabase::create().await;
            let coverage = crate::write_only::behavior::reviewed(&only.pool).await;
            let mut refusals = Vec::new();
            let root = tempfile::tempdir().unwrap();
            let storage = cloud::FsStorage::new(root.path()).await.unwrap();
            for second in ["navigator", "forgejo"] {
                let source = |name| super::DatabaseSource {
                    name,
                    pool: &only.pool,
                    coverage: &coverage,
                };
                let pair = (source("navigator"), source(second));
                let refused = super::export_pair(pair.0, pair.1, &storage, "gs://example").await;
                refusals.push(refused.unwrap_err().to_string());
            }
            only.remove().await;
            assert!(refusals[0].contains("source identities"));
            assert!(refusals[1].contains("distinct databases"));
            assert!(storage.list("").await.unwrap().is_empty());
        })
        .await;
    }

    /// A foreign table's rows live on another server, so the inventory names
    /// it as its own kind.
    #[tokio::test]
    async fn the_inventory_names_a_foreign_table() {
        store::test_support::with_postgres(async {
            let db = store::postgres::PostgresDb::application().await.unwrap();
            let mut tx = db.pool().begin().await.unwrap();
            sqlx::raw_sql(
                "CREATE FOREIGN DATA WRAPPER archive_probe;
                 CREATE SERVER archive_probe FOREIGN DATA WRAPPER archive_probe;
                 CREATE FOREIGN TABLE public.archive_probe (id INT) SERVER archive_probe",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            let relations = super::inventory(&mut tx).await.unwrap();
            tx.rollback().await.unwrap();
            let probe = relations
                .iter()
                .find(|relation| relation.name == "archive_probe")
                .unwrap();
            assert_eq!(probe.kind, super::RelationKind::ForeignTable);
        })
        .await;
    }

    /// A turn's link to a Chat never reaches the archive under a plain export
    /// rule, and a failed catalog read is not a missing recovery plan.
    #[tokio::test]
    async fn linked_turns_need_the_retention_rule_and_a_failed_plan_read_is_an_error() {
        store::test_support::with_postgres(async {
            let db = store::postgres::PostgresDb::application().await.unwrap();
            let mut tx = db.pool().begin().await.unwrap();
            let relation = super::inventory(&mut tx)
                .await
                .unwrap()
                .into_iter()
                .find(|relation| relation.name == "assistant_turn")
                .unwrap();
            let export = super::Rule::Export(relation.clone());
            let refused = super::source_table_schema(&mut tx, &export, true).await;
            assert!(refused
                .unwrap_err()
                .to_string()
                .contains("require the reviewed retention rule"));
            // Another database's table of that name holds no Navigator Chats.
            let elsewhere = super::source_table_schema(&mut tx, &export, false).await;
            assert_eq!(elsewhere.unwrap().0.relation, relation);

            // An origin whose binding no longer matches its database yields no plan.
            sqlx::raw_sql(
                "ALTER TABLE database_origin DISABLE TRIGGER USER; \
                 UPDATE database_origin SET database_name='synthetic-elsewhere'",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            let unbound = super::capture_recovery_plan("navigator", &mut tx).await;
            assert!(unbound.unwrap().is_none());

            assert!(sqlx::query("SELECT 1/0").execute(&mut *tx).await.is_err());
            let plan = super::capture_recovery_plan("navigator", &mut tx).await;
            assert!(plan.is_err());
            let forgejo = super::capture_recovery_plan("forgejo", &mut tx).await;
            assert!(forgejo.unwrap().is_none());
        })
        .await;
    }

    #[test]
    fn a_relation_kind_the_archive_does_not_know_is_refused() {
        assert_eq!(
            super::relation_kind("f").unwrap(),
            super::RelationKind::ForeignTable
        );
        assert!(super::relation_kind("i").is_err());
    }

    /// The recovery plan records a sequence only from its one exported row.
    #[test]
    fn a_sequence_binds_only_from_one_exported_row() {
        use store::postgres::native_origin::recovery_plan::{RecoveryPlan, RecoveryRelation};
        let relation = super::Relation {
            schema: "public".into(),
            name: "sample_seq".into(),
            kind: super::RelationKind::Sequence,
            accessible: true,
        };
        let schemas = [super::TableSchema {
            relation,
            columns: Vec::new(),
        }];
        let mut plan = RecoveryPlan {
            format_version: 1,
            database_name: "sample".into(),
            source_origin: serde_json::Value::Null,
            source_upgrades: Vec::new(),
            source_migrations: serde_json::Value::Null,
            prior_recovery: Vec::new(),
            relations: vec![RecoveryRelation {
                schema: "public".into(),
                name: "sample_seq".into(),
                kind: "S".into(),
                columns: Vec::new(),
                column_contract: Vec::new(),
                view_definition: None,
                sequence_options: None,
                rows: 0,
                sha256: String::new(),
            }],
            constraints: Vec::new(),
            large_objects: Vec::new(),
        };
        let state = |rows: usize| {
            use arrow::array::{ArrayRef, BooleanArray, Int64Array, RecordBatch};
            let last: ArrayRef = std::sync::Arc::new(Int64Array::from(vec![7; rows]));
            let called: ArrayRef = std::sync::Arc::new(BooleanArray::from(vec![true; rows]));
            let batch = RecordBatch::try_from_iter([("last_value", last), ("is_called", called)]);
            crate::encode_parquet(&batch.unwrap()).unwrap()
        };
        let mut bind = |bytes: Vec<u8>, rows: usize| {
            let entry = crate::postgres::PostgresTableEntry {
                table: "public.sample_seq".into(),
                rows,
                bytes: bytes.len(),
                key: "sample".into(),
                sha256: String::new(),
            };
            let objects = [("sample".to_owned(), bytes)];
            super::bind_exported_sequences(&mut plan, &schemas, &[entry], &objects)
        };
        bind(state(1), 1).unwrap();
        for (bytes, rows, refusal) in [
            (state(2), 2, "invalid sequence export rows"),
            (state(1), 2, "sequence manifest rows differ"),
            (b"damaged".to_vec(), 1, "Parquet file too small"),
        ] {
            let error = bind(bytes, rows).unwrap_err().to_string();
            assert!(error.contains(refusal), "{error}");
        }
        assert_eq!(plan.relations[0].rows, 1);
        assert!(!plan.relations[0].sha256.is_empty());
    }
}
