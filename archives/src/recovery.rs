//! Explicit native logical rehydration. The backup writer never calls this module.
//!
//! A separately authorized reader supplies the bound paired marker. The target
//! must come from opaque native creation; application admission remains pending.
use crate::coverage::{DatabaseManifest, PairedManifest, RelationKind, Rule, TableSchema};
use crate::postgres::{sha256_hex, PostgresTableEntry};
use anyhow::{bail, ensure, Context, Result};
use arrow_array58::{
    Array as _, BooleanArray, Int32Array, Int64Array, ListArray, RecordBatch, StringArray,
};
use cloud::StorageService;
use futures::{StreamExt as _, TryStreamExt as _};
use sqlx::{AssertSqlSafe, Postgres, Transaction};
use std::collections::{BTreeMap, BTreeSet};
use store::postgres::native_origin::recovery::PendingRecovery;
use store::postgres::native_origin::recovery_plan::RecoveryPlan;

const MAX_OBJECT: u64 = 64 * 1024 * 1024;
const MAX_RELATION: u64 = 128 * 1024 * 1024;
const MAX_OBJECTS: usize = 128;

fn ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}
fn authority(name: &str) -> bool {
    [
        "database_origin",
        "database_origin_upgrade",
        "database_recovery",
        "_sqlx_migrations",
    ]
    .contains(&name)
}
fn stage(name: &str) -> String {
    format!("archive_source_{name}")
}

/// Decode and restore Navigator rows into its pending newly created resource.
/// This does not activate, grant connections, restore Forgejo, or accept external
/// document/Git/LFS bytes. The caller then invokes independent store completion.
///
/// Pinned native schema and the pinned DBOS SDK's schema must already exist;
/// this function never executes archive-supplied DDL or starts workflow workers.
/// Unknown schemas/types/catalog closure refuse. Relational writes roll back together;
/// sequence setval is nontransactional and a failed target remains pending.
///
/// # Errors
/// Unknown manifest, hash/schema/coverage drift, malformed Iceberg/Parquet,
/// unsupported source/target relation, or any database write/constraint failure.
pub async fn rehydrate(
    pending: &PendingRecovery,
    storage: &dyn StorageService,
    base: &str,
) -> Result<()> {
    ensure!(
        ["memory://", "gs://", "file:///"]
            .iter()
            .any(|prefix| base.starts_with(prefix))
            && !base.contains(".."),
        "unsupported archive URI"
    );
    let bytes:Vec<u8>=sqlx::query_scalar("SELECT manifest_bytes FROM public.database_recovery WHERE singleton AND completed_at IS NULL")
        .fetch_one(pending.postgres().pool()).await?;
    // Run the production store parser before any restoration write.
    let _ = store::postgres::native_origin::recovery::RecoveryInput::from_archive(
        uuid::Uuid::new_v4(),
        bytes.clone(),
    )?;
    let envelope: serde_json::Value = serde_json::from_slice(&bytes)?;
    let manifest: PairedManifest =
        serde_json::from_value(envelope.get("paired").unwrap_or(&envelope).clone())?;
    ensure!(
        manifest.format_version == 1
            && !manifest.cross_database_atomic
            && manifest.databases.len() == 2,
        "unsupported paired recovery format"
    );
    let db = &manifest.databases[0];
    ensure!(db.database == "navigator", "Navigator source required");
    ensure!(
        db.tables.len() == db.schemas.len() && db.tables.len() == db.iceberg_metadata_keys.len(),
        "incomplete recovery relation inventory"
    );
    ensure!(
        db.column_schema_sha256 == sha256_hex(&serde_json::to_vec(&db.schemas)?),
        "column schema hash differs"
    );
    let plan = db
        .recovery_plan
        .as_ref()
        .context("native recovery plan missing")?;
    let mut tx = pending.postgres().pool().begin().await?;
    sqlx::raw_sql("SET LOCAL TimeZone='UTC'; SET LOCAL DateStyle='ISO, YMD'; SET LOCAL extra_float_digits=3; SET LOCAL bytea_output='hex'; SET LOCAL IntervalStyle='iso_8601'; SET LOCAL lc_monetary='C'; SET LOCAL search_path=pg_catalog") .execute(&mut *tx).await?;
    // One catalog snapshot before writes; includes empty and inaccessible relations.
    let actual = crate::coverage::inventory(&mut tx).await?;
    db.coverage.verify_source(&actual, true)?;
    let entries = ordered_entries(&mut tx, db, plan).await?;
    let context = RestoreContext {
        db,
        storage,
        base,
        generation: manifest.generation,
        plan,
    };
    context.verify_age_label_identity(&mut tx).await?;
    let role: String = sqlx::query_scalar("SELECT current_user::text")
        .fetch_one(&mut *tx)
        .await?;
    ensure!(plan.large_objects.iter().all(|(_,owner,acl)|owner==&role && acl.is_none()),"this recovery version requires large-object owner to equal operator and NULL ACL; other policies refuse before archive writes");
    let mut largeobjects = BTreeSet::new();
    for (oid, _, _) in &plan.large_objects {
        let oid = u32::try_from(*oid)?;
        ensure!(
            largeobjects.insert(oid),
            "duplicate large-object metadata identity"
        );
        sqlx::query("SELECT pg_catalog.lo_create($1::oid)")
            .bind(i64::from(oid))
            .execute(&mut *tx)
            .await?;
    }
    for ((entry, schema), metadata) in entries {
        context
            .restore_relation(&mut tx, entry, schema, metadata, &mut largeobjects)
            .await?;
    }
    validate_source_staging(&mut tx, plan).await?;
    sqlx::raw_sql("SET LOCAL search_path=pg_catalog,public")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

type ExportRelation<'a> = ((&'a PostgresTableEntry, &'a TableSchema), &'a String);

async fn ordered_entries<'a>(
    tx: &mut Transaction<'_, Postgres>,
    db: &'a DatabaseManifest,
    plan: &RecoveryPlan,
) -> Result<Vec<ExportRelation<'a>>> {
    let mut entries = db
        .tables
        .iter()
        .zip(&db.schemas)
        .zip(&db.iceberg_metadata_keys)
        .collect::<Vec<_>>();
    let derived = RelationKind::Derived;
    let expected_projections = db
        .coverage
        .relations
        .iter()
        .map(Rule::relation)
        .filter(|relation| relation.kind == derived)
        .map(|relation| (&relation.schema, &relation.name))
        .collect::<BTreeSet<_>>();
    let mut observed_projections = BTreeSet::new();
    for ((entry, schema), _) in &entries {
        let relation = &schema.relation;
        if relation.kind == derived {
            ensure!(
                entry.table == format!("{}.{}", relation.schema, relation.name)
                    && observed_projections.insert((&relation.schema, &relation.name)),
                "derived relation entry identity differs"
            );
        }
    }
    ensure!(
        observed_projections == expected_projections,
        "complete derived relation coverage required"
    );
    // The portable graph represents the archived raw tables. It creates no
    // additional target relation and does not replace native AGE restoration.
    entries.retain(|((_, schema), _)| schema.relation.kind != derived);
    let expected_exports = plan
        .relations
        .iter()
        .filter(|r| r.kind != "v")
        .map(|r| (&r.schema, &r.name))
        .collect::<BTreeSet<_>>();
    let actual_exports = entries
        .iter()
        .map(|((_, schema), _)| (&schema.relation.schema, &schema.relation.name))
        .collect::<BTreeSet<_>>();
    ensure!(
        expected_exports == actual_exports && actual_exports.len() == entries.len(),
        "complete stored relation coverage required"
    );
    let dependencies:Vec<(String,String,String,String)>=sqlx::query_as("SELECT nc.nspname::text,c.relname::text,np.nspname::text,p.relname::text FROM pg_catalog.pg_constraint f JOIN pg_catalog.pg_class c ON c.oid=f.conrelid JOIN pg_catalog.pg_namespace nc ON nc.oid=c.relnamespace JOIN pg_catalog.pg_class p ON p.oid=f.confrelid JOIN pg_catalog.pg_namespace np ON np.oid=p.relnamespace WHERE f.contype='f' AND NOT f.condeferrable AND f.conrelid<>f.confrelid").fetch_all(&mut **tx).await?;
    let mut ordered = Vec::new();
    while !entries.is_empty() {
        let found = entries.iter().position(|((_, s), _)| {
            dependencies.iter().all(|(cs, cn, ps, pn)| {
                cs != &s.relation.schema
                    || cn != &s.relation.name
                    || !entries
                        .iter()
                        .any(|((_, p), _)| &p.relation.schema == ps && &p.relation.name == pn)
            })
        });
        let Some(i) = found else {
            bail!("nondeferrable FK cycle requires its reviewed reconstruction procedure");
        };
        ordered.push(entries.remove(i));
    }
    sqlx::raw_sql("SET CONSTRAINTS ALL DEFERRED")
        .execute(&mut **tx)
        .await?;
    Ok(ordered)
}

struct RestoreContext<'a> {
    db: &'a DatabaseManifest,
    storage: &'a dyn StorageService,
    base: &'a str,
    generation: uuid::Uuid,
    plan: &'a RecoveryPlan,
}

impl RestoreContext<'_> {
    async fn verify_age_label_identity(&self, tx: &mut Transaction<'_, Postgres>) -> Result<()> {
        if !self
            .db
            .schemas
            .iter()
            .any(|schema| schema.relation.schema == "ag_catalog")
        {
            return Ok(());
        }
        let graphs = self.age_catalog("ag_graph", ["graphid", "name"]).await?;
        let labels = self
            .age_catalog("ag_label", ["graph", "name", "id", "kind"])
            .await?;
        let source = archive_age_labels(graphs, labels)?;
        let target: Vec<(String, String, String, String)> = sqlx::query_as(
            "SELECT g.name::text, l.name::text, l.id::text, l.kind::text
             FROM ag_catalog.ag_label l
             JOIN ag_catalog.ag_graph g ON l.graph = g.graphid",
        )
        .fetch_all(&mut **tx)
        .await?;
        verify_age_labels(
            &source,
            target
                .into_iter()
                .map(|(graph, name, id, kind)| [graph, name, id, kind]),
        )
    }

    async fn age_catalog<const N: usize>(
        &self,
        relation: &str,
        names: [&str; N],
    ) -> Result<Vec<[String; N]>> {
        let index = self
            .db
            .schemas
            .iter()
            .position(|schema| {
                schema.relation.schema == "ag_catalog" && schema.relation.name == relation
            })
            .context("missing archived AGE catalog")?;
        let mut batches = read_table(
            self.db,
            &self.db.tables[index],
            &self.db.iceberg_metadata_keys[index],
            self.storage,
            self.base,
            self.generation,
        )
        .await?;
        let mut rows = Vec::new();
        while let Some(batch) = batches.try_next().await? {
            let mut columns = Vec::with_capacity(N);
            for name in names {
                let column = batch
                    .column_by_name(name)
                    .and_then(|column| column.as_any().downcast_ref::<StringArray>())
                    .context("unexpected AGE catalog column")?;
                ensure!(column.null_count() == 0, "null AGE catalog identifier");
                columns.push(column);
            }
            for row in 0..batch.num_rows() {
                rows.push(std::array::from_fn(|column| {
                    columns[column].value(row).to_owned()
                }));
            }
        }
        ensure!(
            rows.len() == self.db.tables[index].rows,
            "AGE catalog row count differs"
        );
        Ok(rows)
    }

    async fn restore_relation(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        entry: &PostgresTableEntry,
        schema: &TableSchema,
        metadata: &str,
        largeobjects: &mut BTreeSet<u32>,
    ) -> Result<()> {
        ensure!(
            entry.table == format!("{}.{}", schema.relation.schema, schema.relation.name),
            "relation entry identity differs"
        );
        let expected = self
            .plan
            .relations
            .iter()
            .find(|r| r.schema == schema.relation.schema && r.name == schema.relation.name)
            .context("unclassified recovery relation")?;
        ensure!(
            expected.columns == schema.columns && expected.rows == entry.rows as u64,
            "relation shape/count differs"
        );
        let columns:Vec<(String,String)>=sqlx::query_as("SELECT a.attname::text,pg_catalog.format_type(a.atttypid,a.atttypmod) FROM pg_catalog.pg_attribute a WHERE a.attrelid=pg_catalog.to_regclass(pg_catalog.quote_ident($1)||'.'||pg_catalog.quote_ident($2)) AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum")
            .bind(&schema.relation.schema).bind(&schema.relation.name).fetch_all(&mut **tx).await?;
        ensure!(
            columns == schema.columns,
            "target columns differ; schema transforms are not inferred"
        );
        let metadata_table = schema.relation.schema == "public" && authority(&schema.relation.name);
        let ordinary = matches!(
            schema.relation.kind,
            RelationKind::Table | RelationKind::PartitionedTable
        ) && !["pg_catalog", "ag_catalog"]
            .contains(&schema.relation.schema.as_str());
        ensure!(
            schema.relation.kind != RelationKind::MaterializedView,
            "materialized-view reconstruction requires its reviewed native procedure"
        );
        let staging = if metadata_table {
            stage(&schema.relation.name)
        } else {
            "archive_relation_rows".to_owned()
        };
        if ordinary {
            sqlx::raw_sql(AssertSqlSafe(format!(
                "CREATE TEMP TABLE {} (LIKE {}.{}) ON COMMIT DROP",
                ident(&staging),
                ident(&schema.relation.schema),
                ident(&schema.relation.name)
            )))
            .execute(&mut **tx)
            .await?;
        }
        let target = RelationTarget {
            entry,
            schema,
            staging,
            ordinary,
        };
        let mut batches = read_table(
            self.db,
            entry,
            metadata,
            self.storage,
            self.base,
            self.generation,
        )
        .await?;
        let mut rows = 0usize;
        while let Some(batch) = batches.try_next().await? {
            rows = rows
                .checked_add(batch.num_rows())
                .context("restored row count overflow")?;
            ensure!(
                rows <= entry.rows && batch.num_rows() <= 65536,
                "decoded rows exceed bounded recovery plan"
            );
            target.restore_batch(tx, &batch, largeobjects).await?;
        }
        ensure!(rows == entry.rows, "decoded row count differs");
        if ordinary && !metadata_table {
            copy_staged_relation(tx, schema, &target.staging).await?;
        }
        Ok(())
    }
}

fn archive_age_labels(
    graphs: Vec<[String; 2]>,
    labels: Vec<[String; 4]>,
) -> Result<BTreeSet<[String; 4]>> {
    let mut graph_names = BTreeMap::new();
    for [id, name] in graphs {
        ensure!(
            graph_names.insert(id, name).is_none(),
            "duplicate AGE graph identifier"
        );
    }
    let mut values = BTreeSet::new();
    for [graph_id, name, id, kind] in labels {
        let graph = graph_names
            .get(&graph_id)
            .context("AGE label references an unknown graph")?;
        ensure!(
            values.insert([graph.clone(), name, id, kind]),
            "duplicate AGE label"
        );
    }
    Ok(values)
}

fn verify_age_labels(
    source: &BTreeSet<[String; 4]>,
    target: impl IntoIterator<Item = [String; 4]>,
) -> Result<()> {
    // The upper bits in a raw graphid identify its label. The graph's
    // physical OID can change, but copying raw graphids requires the same
    // label IDs or a separately verified remap.
    ensure!(
        *source == target.into_iter().collect(),
        "AGE label identifiers differ; raw graph rows require verified label remapping"
    );
    Ok(())
}

struct RelationTarget<'a> {
    entry: &'a PostgresTableEntry,
    schema: &'a TableSchema,
    staging: String,
    ordinary: bool,
}

impl RelationTarget<'_> {
    async fn restore_batch(
        &self,
        tx: &mut Transaction<'_, Postgres>,
        batch: &RecordBatch,
        largeobjects: &mut BTreeSet<u32>,
    ) -> Result<()> {
        let entry = self.entry;
        let schema = self.schema;
        let staging = &self.staging;
        let ordinary = self.ordinary;
        match (
            schema.relation.schema.as_str(),
            schema.relation.name.as_str(),
            schema.relation.kind,
        ) {
            ("ag_catalog", _, _) | ("pg_catalog", "pg_largeobject_metadata", _) => {}
            ("pg_catalog", "pg_largeobject", _) => {
                restore_largeobjects(tx, batch, largeobjects).await?;
            }
            (_, _, RelationKind::Sequence) => {
                ensure!(
                    entry.rows == 1 && batch.num_rows() == 1,
                    "sequence state missing"
                );
                let value = batch
                    .column_by_name("last_value")
                    .and_then(|v| v.as_any().downcast_ref::<Int64Array>())
                    .context("sequence value type")?
                    .value(0);
                let called = batch
                    .column_by_name("is_called")
                    .and_then(|v| v.as_any().downcast_ref::<BooleanArray>())
                    .context("sequence called type")?
                    .value(0);
                let name = format!(
                    "{}.{}",
                    ident(&schema.relation.schema),
                    ident(&schema.relation.name)
                );
                sqlx::query("SELECT pg_catalog.setval($1::regclass,$2,$3)")
                    .bind(name)
                    .bind(value)
                    .bind(called)
                    .execute(&mut **tx)
                    .await?;
            }
            (_, _, RelationKind::Table | RelationKind::PartitionedTable) if ordinary => {
                insert_rows(tx, schema, batch, staging).await?;
            }
            _ => bail!("unsupported stored relation"),
        }
        Ok(())
    }
}

// Restore copies the archived index and reservation rows. These triggers would
// recreate or reapply them while copying their source rows.
async fn suspend_restore_side_effects(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    relation: &str,
) -> Result<Vec<String>> {
    if schema.relation.schema != "public" {
        return Ok(Vec::new());
    }
    let names: &[&str] = match schema.relation.name.as_str() {
        "asset" => &["asset_indexes_document"],
        "communication" => &["communication_indexes_document"],
        "matter_invoice" => &[
            "matter_invoice_credit_reservation",
            "matter_invoice_replacement_reservation",
        ],
        "matter_invoice_payment" => &["matter_invoice_replacement_payment"],
        _ => return Ok(Vec::new()),
    };
    // Older recovery plans may predate these triggers.
    let enabled: Vec<String> = sqlx::query_scalar(
        "SELECT tgname::text FROM pg_catalog.pg_trigger
         WHERE tgrelid=pg_catalog.to_regclass($1) AND tgenabled='O'
           AND NOT tgisinternal AND tgname::text=ANY($2::text[])",
    )
    .bind(relation)
    .bind(names)
    .fetch_all(&mut **tx)
    .await?;
    for trigger in &enabled {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "ALTER TABLE {relation} DISABLE TRIGGER {}",
            ident(trigger)
        )))
        .execute(&mut **tx)
        .await?;
    }
    Ok(enabled)
}

async fn copy_staged_relation(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    staging: &str,
) -> Result<()> {
    let generated:Vec<String>=sqlx::query_scalar("SELECT a.attname::text FROM pg_catalog.pg_attribute a WHERE a.attrelid=pg_catalog.to_regclass(pg_catalog.quote_ident($1)||'.'||pg_catalog.quote_ident($2)) AND a.attgenerated<>'' AND NOT a.attisdropped")
                .bind(&schema.relation.schema).bind(&schema.relation.name).fetch_all(&mut **tx).await?;
    let columns = schema
        .columns
        .iter()
        .filter(|(name, _)| !generated.contains(name))
        .map(|(name, _)| ident(name))
        .collect::<Vec<_>>()
        .join(",");
    let fixed = schema.relation.schema == "public"
        && ["spatial_ref_sys", "astrocartography_reference_geometry"]
            .contains(&schema.relation.name.as_str());
    let conflict = if fixed { " ON CONFLICT DO NOTHING" } else { "" };
    // Canonical row triggers resolve their public relations on the
    // private target; catalog fingerprints retain their fixed path.
    sqlx::raw_sql("SET LOCAL search_path=pg_catalog,public")
        .execute(&mut **tx)
        .await?;
    let relation = format!(
        "{}.{}",
        ident(&schema.relation.schema),
        ident(&schema.relation.name)
    );
    let triggers = suspend_restore_side_effects(tx, schema, &relation).await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "INSERT INTO {relation} ({columns}) OVERRIDING SYSTEM VALUE SELECT {columns} FROM pg_temp.{}{conflict}",
        ident(staging)
    )))
    .execute(&mut **tx)
    .await
    .with_context(|| format!("restore relation {relation}"))?;
    for trigger in triggers {
        sqlx::raw_sql(AssertSqlSafe(format!(
            "ALTER TABLE {relation} ENABLE TRIGGER {}",
            ident(&trigger)
        )))
        .execute(&mut **tx)
        .await?;
    }
    sqlx::raw_sql("SET LOCAL search_path=pg_catalog")
        .execute(&mut **tx)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(format!(
        "DROP TABLE pg_temp.{}",
        ident(staging)
    )))
    .execute(&mut **tx)
    .await?;
    Ok(())
}

async fn read_table(
    db: &DatabaseManifest,
    entry: &crate::postgres::PostgresTableEntry,
    metadata: &str,
    storage: &dyn StorageService,
    base: &str,
    generation: uuid::Uuid,
) -> Result<futures::stream::BoxStream<'static, Result<RecordBatch>>> {
    let lane = format!("postgres/{}/_paired/{generation}/", db.database);
    let components = entry.key.split('/').collect::<Vec<_>>();
    let write_only = components.len() >= 5
        && components[0] == "attempts"
        && components[1].parse::<uuid::Uuid>().is_ok();
    ensure!(
        (entry.key.starts_with(&lane) || write_only) && !entry.key.contains(".."),
        "foreign data key"
    );
    let (prefix, _) = entry.key.split_once("/data/").context("invalid data key")?;
    let prefix = format!("{prefix}/");
    ensure!(
        metadata.starts_with(&prefix) && !metadata.contains(".."),
        "foreign metadata key"
    );
    // StorageService is whole-object and whole-list, so enforce explicit caps
    // from listed sizes BEFORE downloads. A growing/misreported object can still
    // allocate inside the backend; this interface is not a streaming byte limit.
    let listed = storage.list(&prefix).await?;
    ensure!(listed.len() <= MAX_OBJECTS, "too many relation objects");
    let mut total = 0u64;
    let mut found = false;
    for object in &listed {
        ensure!(
            object.key.starts_with(&prefix)
                && !object.key.contains("..")
                && object.size_bytes <= MAX_OBJECT,
            "foreign or oversized Iceberg object"
        );
        total = total
            .checked_add(object.size_bytes)
            .context("relation size overflow")?;
        ensure!(
            total <= MAX_RELATION,
            "relation exceeds recovery memory cap"
        );
        if object.key == entry.key {
            ensure!(
                object.size_bytes == u64::try_from(entry.bytes)?,
                "listed data size differs"
            );
            found = true;
        }
    }
    ensure!(found, "data object absent from relation listing");
    let io = iceberg::io::FileIO::new_with_memory();
    for object in listed {
        let data = storage.get(&object.key).await?;
        ensure!(
            u64::try_from(data.bytes.len())? == object.size_bytes,
            "object changed after listing"
        );
        if object.key == entry.key {
            ensure!(
                entry.sha256 == sha256_hex(&data.bytes),
                "Parquet object hash differs"
            );
        }
        io.new_output(format!("{base}/{}", object.key))?
            .write(data.bytes.into())
            .await?;
    }
    let table = iceberg::table::StaticTable::from_metadata_file(
        &format!("{base}/{metadata}"),
        iceberg::TableIdent::from_strs(["recovery", "relation"])?,
        io,
    )
    .await?;
    let tasks = table.scan().build()?.plan_files().await?;
    Ok(table
        .reader_builder()
        .build()
        .read(tasks)?
        .stream()
        .map_err(anyhow::Error::from)
        .boxed())
}

async fn insert_rows(
    tx: &mut Transaction<'_, Postgres>,
    schema: &TableSchema,
    batch: &RecordBatch,
    staging: &str,
) -> Result<()> {
    ensure!(
        batch.num_columns() == schema.columns.len(),
        "Parquet column count differs"
    );
    let generated:Vec<String>=sqlx::query_scalar("SELECT a.attname::text FROM pg_catalog.pg_attribute a WHERE a.attrelid=pg_catalog.to_regclass(pg_catalog.quote_ident($1)||'.'||pg_catalog.quote_ident($2)) AND a.attgenerated<>'' AND NOT a.attisdropped")
        .bind("pg_temp").bind(staging).fetch_all(&mut **tx).await?;
    let included = schema
        .columns
        .iter()
        .enumerate()
        .filter(|(_, (name, _))| !generated.contains(name))
        .collect::<Vec<_>>();
    // Type strings come only from the actual target catalog, equal-checked above.
    let columns = included
        .iter()
        .map(|(_, (name, _))| ident(name))
        .collect::<Vec<_>>()
        .join(",");
    let placeholders = included
        .iter()
        .enumerate()
        .map(|(i, (index, (_, ty)))| {
            let parameter = if batch.column(*index).as_any().is::<ListArray>() {
                "text[]"
            } else {
                "text"
            };
            format!("${}::{parameter}::{ty}", i + 1)
        })
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "INSERT INTO pg_temp.{} ({columns}) OVERRIDING SYSTEM VALUE VALUES ({placeholders})",
        ident(staging)
    );
    for row in 0..batch.num_rows() {
        let mut query = sqlx::query(AssertSqlSafe(sql.as_str()));
        for (index, (_, ty)) in &included {
            let col = batch.column(*index);
            // Bind array elements directly so PostgreSQL preserves their values and nulls.
            if let Some(list) = col.as_any().downcast_ref::<ListArray>() {
                let values = if list.is_null(row) {
                    None
                } else {
                    let values = list.value(row);
                    let strings = values
                        .as_any()
                        .downcast_ref::<StringArray>()
                        .context("archive array element type differs")?;
                    Some(
                        strings
                            .iter()
                            .map(|value| value.map(str::to_owned))
                            .collect::<Vec<_>>(),
                    )
                };
                query = query.bind(values);
                continue;
            }
            let value = if col.is_null(row) {
                None
            } else {
                Some(arrow_cast58::display::array_value_to_string(col, row)?)
            };
            query = query.bind(if ty == "bytea" {
                value.map(|v| format!("\\x{v}"))
            } else {
                value
            });
        }
        query.execute(&mut **tx).await?;
    }
    Ok(())
}

async fn restore_largeobjects(
    tx: &mut Transaction<'_, Postgres>,
    batch: &RecordBatch,
    created: &mut BTreeSet<u32>,
) -> Result<()> {
    use arrow_array58::BinaryArray;
    for row in 0..batch.num_rows() {
        let oid = batch
            .column_by_name("loid")
            .and_then(|v| v.as_any().downcast_ref::<StringArray>())
            .context("largeobject OID type")?
            .value(row)
            .parse::<u32>()?;
        let page = batch
            .column_by_name("pageno")
            .and_then(|v| v.as_any().downcast_ref::<Int32Array>())
            .context("largeobject page type")?
            .value(row);
        let data = arrow_cast58::cast(
            batch
                .column_by_name("data")
                .context("largeobject byte column")?,
            &arrow_schema58::DataType::Binary,
        )?;
        let data = data
            .as_any()
            .downcast_ref::<BinaryArray>()
            .context("largeobject bytes type")?
            .value(row);
        ensure!(
            created.contains(&oid),
            "large-object pages have no captured metadata identity"
        );
        sqlx::query("SELECT pg_catalog.lo_put($1::oid,$2,$3)")
            .bind(i64::from(oid))
            .bind(i64::from(page) * 2048)
            .bind(data)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn validate_source_staging(
    tx: &mut Transaction<'_, Postgres>,
    plan: &store::postgres::native_origin::recovery_plan::RecoveryPlan,
) -> Result<()> {
    let origin: Vec<serde_json::Value> =
        sqlx::query_scalar("SELECT to_jsonb(o) FROM pg_temp.archive_source_database_origin o")
            .fetch_all(&mut **tx)
            .await?;
    ensure!(
        origin == vec![plan.source_origin.clone()],
        "decoded Origin differs from bound lineage"
    );
    let upgrades:Vec<serde_json::Value>=sqlx::query_scalar("SELECT to_jsonb(u) FROM pg_temp.archive_source_database_origin_upgrade u ORDER BY upgrade_operation").fetch_all(&mut **tx).await?;
    ensure!(
        upgrades == plan.source_upgrades,
        "decoded upgrade history differs"
    );
    let prior:Vec<serde_json::Value>=sqlx::query_scalar("SELECT to_jsonb(r) FROM pg_temp.archive_source_database_recovery r ORDER BY recovery_operation").fetch_all(&mut **tx).await?;
    ensure!(
        store::postgres::native_origin::recovery_plan::summarize_recovery_rows(&prior)?
            == plan.prior_recovery,
        "decoded prior recovery lineage differs"
    );
    let migrations:Option<serde_json::Value>=sqlx::query_scalar("SELECT CASE WHEN bool_and(success) THEN jsonb_agg(jsonb_build_array(version,encode(checksum,'hex')) ORDER BY version) ELSE NULL END FROM pg_temp.archive_source__sqlx_migrations").fetch_one(&mut **tx).await?;
    ensure!(
        migrations.as_ref() == Some(&plan.source_migrations),
        "decoded SQLx source evidence differs"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{archive_age_labels, restore_largeobjects, verify_age_labels};
    use super::{DatabaseManifest, PostgresTableEntry, RecoveryPlan, RelationKind, TableSchema};
    use arrow_array58::{BinaryArray, Int32Array, RecordBatch, StringArray};
    use std::collections::BTreeSet;
    use std::sync::Arc;

    fn pages(oid: u32, pages: &[(i32, &[u8])]) -> RecordBatch {
        RecordBatch::try_from_iter([
            (
                "loid",
                Arc::new(StringArray::from(vec![oid.to_string(); pages.len()])) as _,
            ),
            (
                "pageno",
                Arc::new(Int32Array::from(
                    pages.iter().map(|(page, _)| *page).collect::<Vec<_>>(),
                )) as _,
            ),
            (
                "data",
                Arc::new(BinaryArray::from(
                    pages.iter().map(|(_, bytes)| *bytes).collect::<Vec<_>>(),
                )) as _,
            ),
        ])
        .unwrap()
    }

    #[tokio::test]
    async fn large_object_pages_restore_only_into_captured_identities() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            let oid: i64 = sqlx::query_scalar("SELECT pg_catalog.lo_create(0)::bigint")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            let oid = u32::try_from(oid).unwrap();
            let batch = pages(oid, &[(0, b"first page"), (1, b"second page")]);
            let uncaptured = restore_largeobjects(&mut tx, &batch, &mut BTreeSet::new()).await;
            assert!(uncaptured
                .unwrap_err()
                .to_string()
                .contains("no captured metadata identity"));
            let mut tx = pg.pool().begin().await.unwrap();
            let oid: i64 = sqlx::query_scalar("SELECT pg_catalog.lo_create(0)::bigint")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            let oid = u32::try_from(oid).unwrap();
            let batch = pages(oid, &[(0, b"first page"), (1, b"second page")]);
            restore_largeobjects(&mut tx, &batch, &mut BTreeSet::from([oid]))
                .await
                .unwrap();
            let restored: Vec<u8> =
                sqlx::query_scalar("SELECT pg_catalog.lo_get($1::oid, 2048, 11)")
                    .bind(i64::from(oid))
                    .fetch_one(&mut *tx)
                    .await
                    .unwrap();
            assert_eq!(restored, b"second page");
            let mut columns = batch.slice(0, 1).columns().to_vec();
            columns[2] = Arc::new(arrow_array58::BooleanArray::from(vec![true]));
            let names = ["loid", "pageno", "data"];
            let flags = RecordBatch::try_from_iter(names.into_iter().zip(columns)).unwrap();
            let refused = restore_largeobjects(&mut tx, &flags, &mut BTreeSet::from([oid])).await;
            assert!(refused.unwrap_err().to_string().contains("Casting"));
            let mismatched =
                RecordBatch::try_from_iter([("loid", Arc::new(Int32Array::from(vec![1])) as _)])
                    .unwrap();
            assert!(
                restore_largeobjects(&mut tx, &mismatched, &mut BTreeSet::new())
                    .await
                    .is_err()
            );
            tx.rollback().await.unwrap();
        })
        .await;
    }

    fn table(schema: &str, name: &str, kind: RelationKind) -> TableSchema {
        TableSchema {
            relation: crate::coverage::Relation {
                schema: schema.into(),
                name: name.into(),
                kind,
                accessible: true,
            },
            columns: vec![("id".into(), "bigint".into())],
        }
    }

    /// A Navigator source that exported `names` from `public`, and its plan.
    fn exported(names: &[&str]) -> (DatabaseManifest, RecoveryPlan) {
        let columns = vec![("id".to_owned(), "bigint".to_owned())];
        let relation =
            |name: &&str| store::postgres::native_origin::recovery_plan::RecoveryRelation {
                schema: "public".into(),
                name: (*name).into(),
                kind: "r".into(),
                columns: columns.clone(),
                column_contract: Vec::new(),
                view_definition: None,
                sequence_options: None,
                rows: 0,
                sha256: String::new(),
            };
        let plan = RecoveryPlan {
            format_version: 1,
            database_name: "sample".into(),
            source_origin: serde_json::Value::Null,
            source_upgrades: Vec::new(),
            source_migrations: serde_json::Value::Null,
            prior_recovery: Vec::new(),
            relations: names.iter().map(relation).collect(),
            constraints: Vec::new(),
            large_objects: Vec::new(),
        };
        let entry = |name: &&str| PostgresTableEntry {
            table: format!("public.{name}"),
            rows: 0,
            bytes: 0,
            key: format!("attempts/not-an-attempt/{name}/data/snapshot.parquet"),
            sha256: String::new(),
        };
        let db = DatabaseManifest {
            database: "navigator".into(),
            database_name: "sample".into(),
            cutoff_at: chrono::DateTime::UNIX_EPOCH,
            snapshot: String::new(),
            server_version: String::new(),
            extensions: Vec::new(),
            column_schema_sha256: String::new(),
            coverage: crate::coverage::CoverageManifest { relations: vec![] },
            tables: names.iter().map(entry).collect(),
            non_mvcc_relations: Vec::new(),
            iceberg_metadata_keys: names.iter().map(ToString::to_string).collect(),
            schemas: names
                .iter()
                .map(|name| table("public", name, RelationKind::Table))
                .collect(),
            recovery_plan: None,
        };
        (db, plan)
    }

    /// Tables that name each other have no safe order, a foreign object is
    /// never read, and a source without a graph has no labels to compare.
    #[tokio::test]
    async fn a_restore_refuses_a_cycle_and_a_foreign_object_and_needs_no_graph() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::raw_sql(
                "CREATE TABLE probe_a (id bigint PRIMARY KEY); \
                 CREATE TABLE probe_b (id bigint PRIMARY KEY REFERENCES probe_a(id)); \
                 ALTER TABLE probe_a ADD FOREIGN KEY (id) REFERENCES probe_b(id)",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            let (db, plan) = exported(&["probe_a", "probe_b"]);
            let cycle = super::ordered_entries(&mut tx, &db, &plan).await;
            assert!(cycle.unwrap_err().to_string().contains("FK cycle"));

            let root = tempfile::tempdir().unwrap();
            let storage = cloud::FsStorage::new(root.path()).await.unwrap();
            let context = super::RestoreContext {
                db: &db,
                storage: &storage,
                base: "memory://sample",
                generation: uuid::Uuid::nil(),
                plan: &plan,
            };
            context.verify_age_label_identity(&mut tx).await.unwrap();
            let entry = &db.tables[0];
            let foreign = super::read_table(&db, entry, "", &storage, "", uuid::Uuid::nil()).await;
            assert!(foreign
                .err()
                .unwrap()
                .to_string()
                .contains("foreign data key"));
        })
        .await;
    }

    /// Pages reach their captured large object, a view holds no rows to restore,
    /// and a row its table refuses names the table.
    #[tokio::test]
    async fn a_batch_restores_by_relation_kind_and_a_refused_row_names_its_table() {
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            let oid: i64 = sqlx::query_scalar("SELECT pg_catalog.lo_create(0)::bigint")
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            let oid = u32::try_from(oid).unwrap();
            let batch = pages(oid, &[(0, b"first page")]);
            let (db, _) = exported(&["probe"]);
            let mut captured = BTreeSet::from([oid]);
            let objects = table("pg_catalog", "pg_largeobject", RelationKind::Table);
            let view = table("public", "probe", RelationKind::View);
            let target = |schema| super::RelationTarget {
                entry: &db.tables[0],
                schema,
                staging: "staged".into(),
                ordinary: true,
            };
            let restored = target(&objects)
                .restore_batch(&mut tx, &batch, &mut captured)
                .await;
            restored.unwrap();
            let bytes: Vec<u8> = sqlx::query_scalar("SELECT pg_catalog.lo_get($1::oid)")
                .bind(i64::from(oid))
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            assert_eq!(bytes, b"first page");
            let refused = target(&view)
                .restore_batch(&mut tx, &batch, &mut captured)
                .await;
            assert!(refused
                .unwrap_err()
                .to_string()
                .contains("unsupported stored"));

            sqlx::raw_sql(
                "CREATE TABLE probe (id bigint CHECK (id>0)); \
                 CREATE TEMP TABLE staged (id bigint); INSERT INTO staged VALUES (-1)",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            let refused = super::copy_staged_relation(&mut tx, &db.schemas[0], "staged").await;
            assert!(refused
                .unwrap_err()
                .to_string()
                .contains("\"public\".\"probe\""));
        })
        .await;
    }

    /// A pending target bound to something other than an archive marker is
    /// refused before any row is read.
    #[tokio::test]
    async fn a_target_bound_to_no_archive_marker_is_refused() {
        use store::postgres::native_origin::{create, recovery::RecoveryInput, TierBinding};
        let options = crate::postgres::tests::test_server();
        let operation = uuid::Uuid::new_v4();
        let tier = TierBinding {
            tier_id: uuid::Uuid::new_v4(),
            namespace_uid: uuid::Uuid::new_v4(),
            cluster_name: "synthetic-cluster".into(),
        };
        let input = RecoveryInput::new(uuid::Uuid::new_v4(), vec![1], vec![1]).unwrap();
        let native = create(options.clone(), operation, tier).await.unwrap();
        let pending = native.initialize_recovery(input).await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let storage = cloud::FsStorage::new(root.path()).await.unwrap();
        let refused = super::rehydrate(&pending, &storage, "memory://sample").await;
        let database = pending.database();
        pending.postgres().pool().close().await;
        let admin = sqlx::PgPool::connect_with(options).await.unwrap();
        let drop = format!("DROP DATABASE {database} WITH (FORCE)");
        sqlx::raw_sql(sqlx::AssertSqlSafe(drop))
            .execute(&admin)
            .await
            .unwrap();
        admin.close().await;
        assert!(refused.is_err());
    }

    #[test]
    fn recovery_refuses_shifted_label_ids_before_copying_raw_graphids() {
        let archived = archive_age_labels(
            vec![["16384", "synthetic_graph"].map(str::to_owned)],
            vec![
                ["16384", "Person", "3", "v"].map(str::to_owned),
                ["16384", "HAS_ROLE", "4", "e"].map(str::to_owned),
            ],
        )
        .unwrap();
        let independently_created = [
            ["synthetic_graph", "Person", "3", "v"].map(str::to_owned),
            ["synthetic_graph", "HAS_ROLE", "4", "e"].map(str::to_owned),
        ];
        verify_age_labels(&archived, independently_created.clone()).unwrap();

        let mut shifted = independently_created;
        shifted[0][2] = "4".into();
        shifted[1][2] = "3".into();
        assert!(verify_age_labels(&archived, shifted)
            .unwrap_err()
            .to_string()
            .contains("label remapping"));
    }
}
