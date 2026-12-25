//! Snapshot-bound native recovery plans and independent target verification.
use super::{authority_contract, database_name, schema_contract, OriginError};
use crate::postgres::archive_rows::ArchiveRows;
use futures::TryStreamExt as _;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use sqlx::{AssertSqlSafe, Postgres, Transaction};
use std::collections::BTreeSet;
use uuid::Uuid;

type ForeignKeyReference = (
    String,
    String,
    String,
    String,
    Vec<String>,
    Vec<String>,
    String,
);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryRelation {
    pub schema: String,
    pub name: String,
    pub kind: String,
    pub columns: Vec<(String, String)>,
    pub column_contract: Vec<Value>,
    pub view_definition: Option<String>,
    pub sequence_options: Option<Value>,
    pub rows: u64,
    pub sha256: String,
}

/// Deterministic logical values, captured in the export's actual readonly snapshot.
/// Constructing this data structure confers no target activation capability.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecoveryPlan {
    pub format_version: u32,
    pub database_name: String,
    pub source_origin: Value,
    pub source_upgrades: Vec<Value>,
    pub source_migrations: Value,
    pub prior_recovery: Vec<Value>,
    pub relations: Vec<RecoveryRelation>,
    pub constraints: Vec<Value>,
    pub large_objects: Vec<(i64, String, Option<String>)>,
}

fn refusal<T>() -> Result<T, OriginError> {
    Err(OriginError::Recovery)
}
fn uuid(value: &Value, key: &str) -> Result<Uuid, OriginError> {
    value
        .get(key)
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
        .ok_or(OriginError::Recovery)
}
fn prefix(older: &Value, newer: &Value) -> bool {
    match (older.as_array(), newer.as_array()) {
        (Some(a), Some(b)) => !a.is_empty() && b.starts_with(a),
        _ => false,
    }
}

impl RecoveryPlan {
    /// Use the actual exported sequence bytes, which are outside MVCC, rather
    /// than silently fingerprinting a later sequence read in the same transaction.
    pub fn bind_exported_sequence(
        &mut self,
        schema: &str,
        name: &str,
        last: i64,
        called: bool,
    ) -> Result<(), OriginError> {
        let r = self
            .relations
            .iter_mut()
            .find(|r| r.schema == schema && r.name == name && r.kind == "S")
            .ok_or(OriginError::Recovery)?;
        let value = format!("[{last}, {called}]");
        let mut hash = Sha256::new();
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value.as_bytes());
        r.rows = 1;
        r.sha256 = hex::encode(hash.finalize());
        Ok(())
    }

    /// Check actual captured migration checksums against this release independently
    /// of the target's own SQLx ledger. Newer and unknown source schemas refuse.
    pub fn validate_source(&self) -> Result<(), OriginError> {
        let o = &self.source_origin;
        let creation = uuid(o, "creation_operation")?;
        if self.format_version != 1
            || creation.is_nil()
            || o.get("format_version").and_then(Value::as_i64) != Some(1)
            || o.get("origin").and_then(Value::as_str) != Some("fresh_native")
            || o.get("database_name").and_then(Value::as_str) != Some(self.database_name.as_str())
            || self.database_name != database_name(creation)?
            || o.get("database_oid")
                .and_then(Value::as_i64)
                .is_none_or(|v| v <= 0)
            || o.get("authority_contract") != Some(&authority_contract())
            || !prefix(&self.source_migrations, &schema_contract())
        {
            return refusal();
        }
        super::TierBinding {
            tier_id: uuid(o, "tier_id")?,
            namespace_uid: uuid(o, "namespace_uid")?,
            cluster_name: o
                .get("cluster_name")
                .and_then(Value::as_str)
                .ok_or(OriginError::Recovery)?
                .into(),
        }
        .validate()?;
        let mut schema = o
            .get("schema_contract")
            .ok_or(OriginError::Recovery)?
            .clone();
        if !prefix(&schema, &self.source_migrations) {
            return refusal();
        }
        let mut remaining = self.source_upgrades.iter().collect::<Vec<_>>();
        let mut predecessor = creation;
        let mut seen = BTreeSet::from([creation]);
        while !remaining.is_empty() {
            let matching = remaining
                .iter()
                .enumerate()
                .filter(|(_, v)| uuid(v, "predecessor_operation").ok() == Some(predecessor))
                .map(|(i, _)| i)
                .collect::<Vec<_>>();
            let [i] = matching.as_slice() else {
                return refusal();
            };
            let step = remaining.remove(*i);
            let operation = uuid(step, "upgrade_operation")?;
            let next = step
                .get("to_schema_contract")
                .ok_or(OriginError::Recovery)?;
            if operation.is_nil()
                || !seen.insert(operation)
                || uuid(step, "creation_operation")? != creation
                || step.get("from_schema_contract") != Some(&schema)
                || step.get("authority_contract") != Some(&authority_contract())
                || step.get("completed_at").is_none_or(Value::is_null)
                || next == &schema
                || !prefix(&schema, next)
                || !prefix(next, &self.source_migrations)
            {
                return refusal();
            }
            schema = next.clone();
            predecessor = operation;
        }
        if schema != self.source_migrations || self.relations.is_empty() {
            return refusal();
        }
        self.validate_inventory(creation)
    }

    fn validate_inventory(&self, creation: Uuid) -> Result<(), OriginError> {
        if self.prior_recovery.len() > 1 {
            return refusal();
        }
        for prior in &self.prior_recovery {
            if uuid(prior, "creation_operation")? != creation
                || uuid(prior, "recovery_operation")?.is_nil()
            {
                return refusal();
            }
            for field in ["manifest_sha256", "verified_plan_sha256", "row_sha256"] {
                if prior.get(field).and_then(Value::as_str).is_none_or(|s| {
                    s.len() != 64
                        || !s
                            .bytes()
                            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                }) {
                    return refusal();
                }
            }
        }
        let mut identities = BTreeSet::new();
        for r in &self.relations {
            if r.schema.is_empty()
                || r.name.is_empty()
                || r.schema.contains('\0')
                || r.name.contains('\0')
                || !identities.insert((&r.schema, &r.name))
                || r.sha256.len() != 64
                || !r
                    .sha256
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
                || !["r", "p", "m", "S", "v"].contains(&r.kind.as_str())
                || (ArchiveRows::navigator(&r.schema, &r.name) == ArchiveRows::ChatSchemaOnly
                    && (r.rows != 0 || r.sha256 != hex::encode(Sha256::digest([]))))
            {
                return refusal();
            }
        }
        Ok(())
    }
}

/// Quote catalog-returned identifiers; never interpolate an archive SQL type or expression.
fn ident(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

#[derive(Clone, Copy)]
enum Observation {
    ArchiveSource,
    RecoveryTarget,
}

async fn observed(
    tx: &mut Transaction<'_, Postgres>,
    observation: Observation,
) -> Result<Vec<RecoveryRelation>, OriginError> {
    let catalog: Vec<(String,String,String,bool)> = sqlx::query_as(
        "SELECT n.nspname::text,c.relname::text,c.relkind::text,has_schema_privilege(n.oid,'USAGE') AND CASE WHEN c.relkind='S' THEN has_sequence_privilege(c.oid,'SELECT') ELSE has_table_privilege(c.oid,'SELECT') AND NOT row_security_active(c.oid) END FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.relkind IN ('r','p','m','S','v','f') AND ((n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_toast' AND n.nspname !~ '^pg_temp_') OR (n.nspname='pg_catalog' AND c.relname IN ('pg_largeobject','pg_largeobject_metadata'))) ORDER BY n.nspname,c.relname"
    ).fetch_all(&mut **tx).await?;
    let age: bool = sqlx::query_scalar("SELECT to_regclass('ag_catalog.ag_graph') IS NOT NULL")
        .fetch_one(&mut **tx)
        .await?;
    if age {
        let orphan:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ag_catalog.ag_graph g LEFT JOIN pg_catalog.pg_namespace n ON n.oid=g.namespace WHERE n.oid IS NULL OR n.nspname<>g.name) OR EXISTS(SELECT 1 FROM ag_catalog.ag_label l LEFT JOIN ag_catalog.ag_graph g ON g.graphid=l.graph LEFT JOIN pg_catalog.pg_class c ON c.oid=l.relation LEFT JOIN pg_catalog.pg_namespace n ON n.oid=g.namespace LEFT JOIN pg_catalog.pg_class s ON s.relnamespace=n.oid AND s.relname=l.seq_name AND s.relkind='S' WHERE g.graphid IS NULL OR c.oid IS NULL OR n.oid IS NULL OR c.relnamespace<>n.oid OR c.relname<>l.name OR s.oid IS NULL)").fetch_one(&mut **tx).await?;
        if orphan {
            return refusal();
        }
    }
    let chat_schema = catalog.iter().any(|(schema, name, _, _)| {
        ArchiveRows::navigator(schema, name) == ArchiveRows::ChatSchemaOnly
    });
    let mut result = Vec::new();
    for (schema, name, kind, accessible) in catalog {
        if !accessible || kind == "f" {
            return refusal();
        }
        let columns: Vec<(String, String)> = sqlx::query_as("SELECT a.attname::text,pg_catalog.format_type(a.atttypid,a.atttypmod) FROM pg_catalog.pg_attribute a WHERE a.attrelid=pg_catalog.to_regclass(pg_catalog.quote_ident($1)||'.'||pg_catalog.quote_ident($2)) AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum")
            .bind(&schema).bind(&name).fetch_all(&mut **tx).await?;
        let column_contract:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array(a.attname,pg_catalog.format_type(a.atttypid,a.atttypmod),a.attnotnull,a.attidentity,a.attgenerated,a.attinhcount,a.attislocal,cn.nspname,co.collname,pg_catalog.pg_get_expr(d.adbin,d.adrelid)) FROM pg_catalog.pg_attribute a LEFT JOIN pg_catalog.pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum LEFT JOIN pg_catalog.pg_collation co ON co.oid=a.attcollation LEFT JOIN pg_catalog.pg_namespace cn ON cn.oid=co.collnamespace WHERE a.attrelid=pg_catalog.to_regclass(pg_catalog.quote_ident($1)||'.'||pg_catalog.quote_ident($2)) AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum")
            .bind(&schema).bind(&name).fetch_all(&mut **tx).await?;
        let view_definition = if kind == "v" || kind == "m" {
            Some(sqlx::query_scalar("SELECT pg_catalog.pg_get_viewdef(pg_catalog.to_regclass(pg_catalog.quote_ident($1)||'.'||pg_catalog.quote_ident($2)),false)").bind(&schema).bind(&name).fetch_one(&mut **tx).await?)
        } else {
            None
        };
        let sequence_options = if kind == "S" {
            Some(sqlx::query_scalar("SELECT jsonb_build_array(seqstart,seqincrement,seqmax,seqmin,seqcache,seqcycle,seqtypid::regtype::text) FROM pg_catalog.pg_sequence WHERE seqrelid=to_regclass(quote_ident($1)||'.'||quote_ident($2))").bind(&schema).bind(&name).fetch_one(&mut **tx).await?)
        } else {
            None
        };
        let qualified = format!("{}.{}", ident(&schema), ident(&name));
        let projection = match observation {
            Observation::ArchiveSource => {
                let projection = ArchiveRows::navigator(&schema, &name);
                if projection == ArchiveRows::StandaloneAssistantTurns
                    && !chat_schema
                    && !columns
                        .iter()
                        .any(|(column, _)| column == "assistant_chat_id")
                {
                    ArchiveRows::All
                } else {
                    projection
                }
            }
            Observation::RecoveryTarget => ArchiveRows::All,
        };
        let select = match (schema.as_str(),name.as_str(),kind.as_str()) {
            (_,_,"v") => None,
            (_,_,"S") => Some(format!("SELECT jsonb_build_array(last_value,is_called)::text FROM {qualified}")),
            ("ag_catalog","ag_graph",_) => Some("SELECT jsonb_build_array(name,namespace::regnamespace::text)::text FROM ag_catalog.ag_graph".into()),
            ("ag_catalog","ag_label",_) => Some("SELECT jsonb_build_array(l.name,g.name,l.id,l.kind,l.relation::regclass::text,l.seq_name)::text FROM ag_catalog.ag_label l LEFT JOIN ag_catalog.ag_graph g ON g.graphid=l.graph".into()),
            ("pg_catalog","pg_largeobject_metadata",_) => Some("SELECT jsonb_build_array(oid,lomowner::regrole::text,lomacl::text)::text FROM pg_catalog.pg_largeobject_metadata".into()),
            _ => Some(format!("SELECT row_to_json(r)::text FROM ONLY {qualified} r{}", projection.predicate())),
        };
        let mut hash = Sha256::new();
        let mut rows = 0u64;
        if let Some(select) = select {
            let statement = format!("SELECT logical_value FROM ({select}) AS recovery_values(logical_value) ORDER BY logical_value COLLATE \"C\"");
            let mut stream =
                sqlx::query_scalar::<_, String>(AssertSqlSafe(statement)).fetch(&mut **tx);
            while let Some(value) = stream.try_next().await? {
                hash.update((value.len() as u64).to_be_bytes());
                hash.update(value.as_bytes());
                rows = rows.checked_add(1).ok_or(OriginError::Recovery)?;
            }
        }
        result.push(RecoveryRelation {
            schema,
            name,
            kind,
            columns,
            column_contract,
            view_definition,
            sequence_options,
            rows,
            sha256: hex::encode(hash.finalize()),
        });
    }
    Ok(result)
}

/// Fingerprint standalone application behavior as well as direct trigger bodies.
/// Extension routines remain the pinned-image contract; no source OID is portable.
async fn routine_contracts(tx: &mut Transaction<'_, Postgres>) -> Result<Vec<Value>, OriginError> {
    let routines: Vec<(String, String, String, String, String)> = sqlx::query_as(
        "SELECT n.nspname::text,p.proname::text,pg_catalog.pg_get_function_identity_arguments(p.oid),p.prokind::text,CASE WHEN p.prokind IN ('f','p') THEN pg_catalog.pg_get_functiondef(p.oid) ELSE '' END FROM pg_catalog.pg_proc p JOIN pg_catalog.pg_namespace n ON n.oid=p.pronamespace WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_temp_' AND n.nspname !~ '^pg_toast' AND NOT EXISTS(SELECT 1 FROM pg_catalog.pg_depend d WHERE d.classid='pg_catalog.pg_proc'::regclass AND d.objid=p.oid AND d.refclassid='pg_catalog.pg_extension'::regclass AND d.deptype='e')",
    ).fetch_all(&mut **tx).await?;
    let mut contracts = Vec::with_capacity(routines.len());
    for (schema, name, arguments, kind, definition) in routines {
        if !matches!(kind.as_str(), "f" | "p") {
            return refusal();
        }
        contracts.push(serde_json::json!([
            "routine",
            schema,
            name,
            arguments,
            hex::encode(Sha256::digest(definition.as_bytes()))
        ]));
    }
    Ok(contracts)
}

async fn constraints(tx: &mut Transaction<'_, Postgres>) -> Result<Vec<Value>, OriginError> {
    let disabled:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_constraint c ON c.oid=t.tgconstraint WHERE c.contype='f' AND t.tgenabled NOT IN ('O','A'))").fetch_one(&mut **tx).await?;
    if disabled {
        return refusal();
    }
    // NOT VALID is an intentional canonical migration state. Preserve its exact
    // definition while independently checking rows; never fabricate validation.
    let references:Vec<ForeignKeyReference>=sqlx::query_as("SELECT nc.nspname::text,child.relname::text,np.nspname::text,parent.relname::text,ARRAY(SELECT a.attname::text FROM unnest(c.conkey) WITH ORDINALITY k(attnum,ord) JOIN pg_catalog.pg_attribute a ON a.attrelid=c.conrelid AND a.attnum=k.attnum ORDER BY k.ord),ARRAY(SELECT a.attname::text FROM unnest(c.confkey) WITH ORDINALITY k(attnum,ord) JOIN pg_catalog.pg_attribute a ON a.attrelid=c.confrelid AND a.attnum=k.attnum ORDER BY k.ord),c.confmatchtype::text FROM pg_catalog.pg_constraint c JOIN pg_catalog.pg_class child ON child.oid=c.conrelid JOIN pg_catalog.pg_namespace nc ON nc.oid=child.relnamespace JOIN pg_catalog.pg_class parent ON parent.oid=c.confrelid JOIN pg_catalog.pg_namespace np ON np.oid=parent.relnamespace WHERE c.contype='f' AND nc.nspname NOT IN ('pg_catalog','information_schema') AND nc.nspname !~ '^pg_temp_'").fetch_all(&mut **tx).await?;
    for (cs, ct, ps, pt, children, parents, mode) in references {
        if children.len() != parents.len()
            || children.is_empty()
            || !["s", "f"].contains(&mode.as_str())
        {
            return refusal();
        }
        let all = children
            .iter()
            .map(|c| format!("child.{} IS NOT NULL", ident(c)))
            .collect::<Vec<_>>()
            .join(" AND ");
        let any = children
            .iter()
            .map(|c| format!("child.{} IS NOT NULL", ident(c)))
            .collect::<Vec<_>>()
            .join(" OR ");
        let equality = children
            .iter()
            .zip(&parents)
            .map(|(c, p)| format!("parent.{}=child.{}", ident(p), ident(c)))
            .collect::<Vec<_>>()
            .join(" AND ");
        let absent = format!(
            "NOT EXISTS(SELECT 1 FROM {}.{} parent WHERE {equality})",
            ident(&ps),
            ident(&pt)
        );
        let invalid = if mode == "f" {
            format!("({any}) AND (NOT ({all}) OR {absent})")
        } else {
            format!("({all}) AND {absent}")
        };
        let query = format!(
            "SELECT EXISTS(SELECT 1 FROM {}.{} child WHERE {invalid})",
            ident(&cs),
            ident(&ct)
        );
        let orphan: bool = sqlx::query_scalar(AssertSqlSafe(query))
            .fetch_one(&mut **tx)
            .await?;
        if orphan {
            return refusal();
        }
    }
    let mut definitions:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array(c.conrelid::regclass::text,c.conname,c.contype,c.condeferrable,c.condeferred,c.convalidated,pg_catalog.pg_get_constraintdef(c.oid,false)) FROM pg_catalog.pg_constraint c JOIN pg_catalog.pg_namespace n ON n.oid=c.connamespace WHERE c.conrelid<>0 AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_temp_' AND n.nspname !~ '^pg_toast' ORDER BY c.conrelid::regclass::text COLLATE \"C\",c.conname COLLATE \"C\"") .fetch_all(&mut **tx).await?;
    let broken_index:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class t ON t.oid=i.indrelid JOIN pg_catalog.pg_namespace n ON n.oid=t.relnamespace WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_temp_' AND n.nspname !~ '^pg_toast' AND (NOT i.indisvalid OR NOT i.indisready OR NOT i.indislive))").fetch_one(&mut **tx).await?;
    if broken_index {
        return refusal();
    }
    let indexes:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array('index',t.oid::regclass::text,pg_catalog.pg_get_indexdef(i.indexrelid,0,false),i.indisunique,i.indisprimary,i.indisexclusion,i.indimmediate,i.indisvalid,i.indisready) FROM pg_catalog.pg_index i JOIN pg_catalog.pg_class t ON t.oid=i.indrelid JOIN pg_catalog.pg_namespace n ON n.oid=t.relnamespace WHERE n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_temp_' AND n.nspname !~ '^pg_toast'").fetch_all(&mut **tx).await?;
    definitions.extend(indexes);
    let triggers:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array('trigger',t.tgrelid::regclass::text,t.tgname,t.tgenabled,pg_catalog.pg_get_triggerdef(t.oid,false),pg_catalog.pg_get_functiondef(t.tgfoid)) FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_class c ON c.oid=t.tgrelid JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE NOT t.tgisinternal AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_temp_' AND n.nspname !~ '^pg_toast'").fetch_all(&mut **tx).await?;
    definitions.extend(triggers);
    definitions.extend(routine_contracts(tx).await?);
    let inheritance:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array('inherits',inhrelid::regclass::text,inhparent::regclass::text,inhseqno) FROM pg_catalog.pg_inherits").fetch_all(&mut **tx).await?;
    definitions.extend(inheritance);
    let tables:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_array('relation_options',c.oid::regclass::text,c.relrowsecurity,c.relforcerowsecurity,c.relreplident,c.relpersistence,c.relispartition,pg_catalog.pg_get_expr(c.relpartbound,c.oid),c.reloptions) FROM pg_catalog.pg_class c JOIN pg_catalog.pg_namespace n ON n.oid=c.relnamespace WHERE c.relkind IN ('r','p','m','v') AND n.nspname NOT IN ('pg_catalog','information_schema') AND n.nspname !~ '^pg_temp_' AND n.nspname !~ '^pg_toast'").fetch_all(&mut **tx).await?;
    definitions.extend(tables);
    definitions.sort_by_key(Value::to_string);
    Ok(definitions)
}

/// Capture only a native source; this must run in the SAME readonly transaction
/// as its exported Parquet bytes, not from another pool or later snapshot.
///
/// # Errors
/// Malformed native lineage, unknown schemas, inaccessible or foreign relations.
pub async fn capture(
    tx: &mut Transaction<'_, Postgres>,
) -> Result<Option<RecoveryPlan>, OriginError> {
    sqlx::raw_sql(
        "SET LOCAL TimeZone='UTC'; SET LOCAL DateStyle='ISO, YMD'; SET LOCAL extra_float_digits=3; SET LOCAL bytea_output='hex'; SET LOCAL IntervalStyle='iso_8601'; SET LOCAL lc_monetary='C'; SET LOCAL search_path=pg_catalog",
    )
    .execute(&mut **tx)
    .await?;
    let present: bool =
        sqlx::query_scalar("SELECT to_regclass('public.database_origin') IS NOT NULL")
            .fetch_one(&mut **tx)
            .await?;
    if !present {
        return Ok(None);
    }
    let origin: Vec<Value> = sqlx::query_scalar("SELECT to_jsonb(o) FROM public.database_origin o")
        .fetch_all(&mut **tx)
        .await?;
    if origin.is_empty() {
        return Ok(None);
    }
    let [source_origin] = origin.as_slice() else {
        return refusal();
    };
    let physical:(String,i64,Option<String>)=sqlx::query_as("SELECT datname::text,oid::bigint,shobj_description(oid,'pg_database') FROM pg_catalog.pg_database WHERE datname=current_database()") .fetch_one(&mut **tx).await?;
    let source_creation = uuid(source_origin, "creation_operation")?;
    if source_origin.get("database_name").and_then(Value::as_str) != Some(physical.0.as_str())
        || source_origin.get("database_oid").and_then(Value::as_i64) != Some(physical.1)
        || !physical.2.as_deref().is_some_and(|m| {
            m == super::marker(source_creation)
                || m.starts_with(&format!("{}:recovery:", super::marker(source_creation)))
        })
    {
        return refusal();
    }

    let database_name = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&mut **tx)
        .await?;
    let source_upgrades = sqlx::query_scalar(
        "SELECT to_jsonb(u) FROM public.database_origin_upgrade u ORDER BY upgrade_operation",
    )
    .fetch_all(&mut **tx)
    .await?;
    let source_migrations: Option<Value> =
        sqlx::query_scalar("SELECT public.database_origin_schema_contract()")
            .fetch_one(&mut **tx)
            .await?;
    let prior_rows: Vec<Value> = sqlx::query_scalar(
        "SELECT to_jsonb(r) FROM public.database_recovery r ORDER BY recovery_operation",
    )
    .fetch_all(&mut **tx)
    .await?;
    let expected_marker = match prior_rows.as_slice() {
        [] => super::marker(source_creation),
        [prior] => super::recovery::marker(source_creation, uuid(prior, "recovery_operation")?),
        _ => return refusal(),
    };
    if physical.2.as_deref() != Some(expected_marker.as_str()) {
        return refusal();
    }
    let prior_recovery = summarize_recovery_rows(&prior_rows)?;
    let plan = RecoveryPlan {
        format_version: 1,
        database_name,
        source_origin: source_origin.clone(),
        source_upgrades,
        source_migrations: source_migrations.ok_or(OriginError::Recovery)?,
        prior_recovery,
        relations: observed(tx, Observation::ArchiveSource).await?,
        constraints: constraints(tx).await?,
        large_objects: sqlx::query_as("SELECT l.oid::bigint,r.rolname::text,l.lomacl::text FROM pg_catalog.pg_largeobject_metadata l JOIN pg_catalog.pg_roles r ON r.oid=l.lomowner ORDER BY l.oid").fetch_all(&mut **tx).await?,
    };
    plan.validate_source()?;
    Ok(Some(plan))
}

/// Validate actual decoded authority rows, then summarize without recursively
/// embedding their manifest/plan bytes. Full rows remain in this generation's
/// database_recovery Parquet object, bound by its manifest checksum.
pub fn summarize_recovery_rows(rows: &[Value]) -> Result<Vec<Value>, OriginError> {
    if rows.len() > 1 {
        return refusal();
    }
    let mut summaries = Vec::new();
    for row in rows {
        if row.get("completed_at").is_none_or(Value::is_null) {
            return refusal();
        }
        let decode = |name: &str| {
            row.get(name)
                .and_then(Value::as_str)
                .and_then(|v| v.strip_prefix("\\x"))
                .and_then(|v| hex::decode(v).ok())
                .ok_or(OriginError::Recovery)
        };
        let bytes = decode("manifest_bytes")?;
        if row.get("manifest_sha256").and_then(Value::as_str)
            != Some(hex::encode(Sha256::digest(&bytes)).as_str())
        {
            return refusal();
        }
        let previous = parse(&bytes)?;
        let canonical = serde_json::to_vec(&previous).map_err(|_| OriginError::Recovery)?;
        if decode("source_identity_bytes")? != canonical
            || row.get("verified_plan_sha256").and_then(Value::as_str)
                != Some(hex::encode(Sha256::digest(&canonical)).as_str())
        {
            return refusal();
        }
        summaries.push(serde_json::json!({"creation_operation":uuid(row,"creation_operation")?,"recovery_operation":uuid(row,"recovery_operation")?,"manifest_sha256":row["manifest_sha256"],"verified_plan_sha256":row["verified_plan_sha256"],"row_sha256":hex::encode(Sha256::digest(serde_json::to_vec(row).map_err(|_|OriginError::Recovery)?))}));
    }
    Ok(summaries)
}

/// Parse the exact bound paired marker, refusing unknown archive formats.
pub(super) fn parse(bytes: &[u8]) -> Result<RecoveryPlan, OriginError> {
    if bytes.len() > 16 * 1024 * 1024 {
        return refusal();
    }
    let envelope: Value = serde_json::from_slice(bytes).map_err(|_| OriginError::Recovery)?;
    if envelope.get("format_version").and_then(Value::as_u64) != Some(1) {
        return refusal();
    }
    let root = if envelope.get("paired").is_some() {
        envelope.get("paired").ok_or(OriginError::Recovery)?
    } else {
        &envelope
    };
    if root.get("format_version").and_then(Value::as_u64) != Some(1)
        || root.get("cross_database_atomic").and_then(Value::as_bool) != Some(false)
    {
        return refusal();
    }
    let dbs = root
        .get("databases")
        .and_then(Value::as_array)
        .ok_or(OriginError::Recovery)?;
    if dbs.len() != 2
        || dbs[0].get("database").and_then(Value::as_str) != Some("navigator")
        || dbs[1].get("database").and_then(Value::as_str) != Some("forgejo")
    {
        return refusal();
    }
    let plan: RecoveryPlan = serde_json::from_value(
        dbs[0]
            .get("recovery_plan")
            .ok_or(OriginError::Recovery)?
            .clone(),
    )
    .map_err(|_| OriginError::Recovery)?;
    if dbs[0].get("database_name").and_then(Value::as_str) != Some(plan.database_name.as_str()) {
        return refusal();
    }
    plan.validate_source()?;
    Ok(plan)
}

/// AGE 1.6 allocates label IDs by cycling over its graph registry and skipping
/// occupied IDs. This is not the domain identity or per-label entry allocator.
async fn registered_age_label_allocator(
    tx: &mut Transaction<'_, Postgres>,
    relation: &RecoveryRelation,
) -> Result<bool, OriginError> {
    if relation.name != "_label_id_seq" {
        return Ok(false);
    }
    let age:bool=sqlx::query_scalar("SELECT to_regclass('ag_catalog.ag_graph') IS NOT NULL AND EXISTS(SELECT 1 FROM pg_catalog.pg_extension WHERE extname='age')").fetch_one(&mut **tx).await?;
    if !age {
        return Ok(false);
    }
    Ok(sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ag_catalog.ag_graph g JOIN pg_catalog.pg_namespace n ON n.oid=g.namespace JOIN pg_catalog.pg_class c ON c.relnamespace=n.oid AND c.relname='_label_id_seq' AND c.relkind='S' JOIN pg_catalog.pg_sequence q ON q.seqrelid=c.oid WHERE n.nspname::text=$1 AND q.seqstart=1 AND q.seqincrement=1 AND q.seqmax=65535 AND q.seqmin=1 AND q.seqcache=1 AND q.seqcycle AND q.seqtypid='pg_catalog.int4'::regtype AND NOT EXISTS(SELECT 1 FROM pg_catalog.pg_depend d WHERE d.objid=c.oid AND d.deptype IN ('a','i')) AND (SELECT count(*)=count(DISTINCT id) AND count(*)<65535 AND COALESCE(bool_and(id BETWEEN 1 AND 65535),true) FROM ag_catalog.ag_label WHERE graph=g.graphid))") .bind(&relation.schema).fetch_one(&mut **tx).await?)
}

/// Exact catalog closure and all logical stored rows. Authority evidence belongs
/// to the target resource, so its archived values are compared as provenance.
pub(super) async fn verify_target(
    tx: &mut Transaction<'_, Postgres>,
    plan: &RecoveryPlan,
) -> Result<(), OriginError> {
    sqlx::raw_sql("SET LOCAL TimeZone='UTC'; SET LOCAL DateStyle='ISO, YMD'; SET LOCAL extra_float_digits=3; SET LOCAL bytea_output='hex'; SET LOCAL IntervalStyle='iso_8601'; SET LOCAL lc_monetary='C'; SET LOCAL search_path=pg_catalog") .execute(&mut **tx).await?;
    let target = observed(tx, Observation::RecoveryTarget).await?;
    if constraints(tx).await? != plan.constraints {
        return refusal();
    }
    let expected = plan
        .relations
        .iter()
        .map(|r| ((&r.schema, &r.name), r))
        .collect::<std::collections::BTreeMap<_, _>>();
    if target.len() != expected.len() {
        return refusal();
    }
    for r in target {
        let Some(source) = expected.get(&(&r.schema, &r.name)) else {
            return refusal();
        };
        if source.kind != r.kind
            || source.columns != r.columns
            || source.column_contract != r.column_contract
            || source.view_definition != r.view_definition
            || source.sequence_options != r.sequence_options
        {
            return refusal();
        }
        if r.kind == "S" {
            verify_sequence(tx, &r).await?;
        }
        if r.schema == "public"
            && [
                "database_origin",
                "database_origin_upgrade",
                "database_recovery",
                "_sqlx_migrations",
            ]
            .contains(&r.name.as_str())
        {
            continue;
        }
        if **source != r {
            return refusal();
        }
    }
    // Every sequence's captured state is non-MVCC. A single-database restore
    // can accept it only if no generated identity would be reused.
    let sequences:Vec<(String,String,String,String,String,bool)>=sqlx::query_as("SELECT ns.nspname::text,s.relname::text,nt.nspname::text,t.relname::text,a.attname::text,(ty.typname='graphid' AND ny.nspname='ag_catalog') FROM pg_catalog.pg_class s JOIN pg_catalog.pg_namespace ns ON ns.oid=s.relnamespace JOIN pg_catalog.pg_depend d ON d.objid=s.oid AND d.deptype IN ('a','i') JOIN pg_catalog.pg_class t ON t.oid=d.refobjid JOIN pg_catalog.pg_namespace nt ON nt.oid=t.relnamespace JOIN pg_catalog.pg_attribute a ON a.attrelid=t.oid AND a.attnum=d.refobjsubid JOIN pg_catalog.pg_type ty ON ty.oid=a.atttypid JOIN pg_catalog.pg_namespace ny ON ny.oid=ty.typnamespace WHERE s.relkind='S'").fetch_all(&mut **tx).await?;
    for (schema, seq, table_schema, table, col, graphid) in sequences {
        let identifier = ident(&col);
        // AGE graph IDs embed the label in high bits; their sequence owns the
        // local entry ID, and inherited child labels have separate sequences.
        let value = if graphid {
            format!("({identifier}::text::bigint & 281474976710655)")
        } else {
            identifier
        };
        let only = if graphid { "ONLY " } else { "" };
        let q=format!("SELECT NOT EXISTS(SELECT 1 FROM {only}{}.{} WHERE {value} >= (SELECT last_value FROM {}.{}) AND (SELECT NOT is_called FROM {}.{})) AND COALESCE((SELECT max({value}) FROM {only}{}.{}),0) <= (SELECT last_value FROM {}.{})",ident(&table_schema),ident(&table),ident(&schema),ident(&seq),ident(&schema),ident(&seq),ident(&table_schema),ident(&table),ident(&schema),ident(&seq));
        let safe: bool = sqlx::query_scalar(AssertSqlSafe(q))
            .fetch_one(&mut **tx)
            .await?;
        if !safe {
            return refusal();
        }
    }
    Ok(())
}

async fn verify_sequence(
    tx: &mut Transaction<'_, Postgres>,
    r: &RecoveryRelation,
) -> Result<(), OriginError> {
    let options = r
        .sequence_options
        .as_ref()
        .and_then(Value::as_array)
        .ok_or(OriginError::Recovery)?;
    let registry_allocator = registered_age_label_allocator(tx, r).await?;
    if !registry_allocator {
        if options
            .get(1)
            .and_then(Value::as_i64)
            .is_none_or(|v| v <= 0)
            || options.get(5).and_then(Value::as_bool) != Some(false)
        {
            return refusal();
        }
        let query = format!(
            "SELECT last_value<=$1-$2 FROM {}.{}",
            ident(&r.schema),
            ident(&r.name)
        );
        let safe: bool = sqlx::query_scalar(AssertSqlSafe(query))
            .bind(
                options
                    .get(2)
                    .and_then(Value::as_i64)
                    .ok_or(OriginError::Recovery)?,
            )
            .bind(
                options
                    .get(1)
                    .and_then(Value::as_i64)
                    .ok_or(OriginError::Recovery)?,
            )
            .fetch_one(&mut **tx)
            .await?;
        if !safe {
            return refusal();
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postgres::PostgresDb;

    async fn recorded_routines(pg: &PostgresDb) -> Result<Vec<Value>, OriginError> {
        let mut tx = pg.pool().begin().await?;
        sqlx::query("SET LOCAL search_path=pg_catalog")
            .execute(&mut *tx)
            .await?;
        let result = routine_contracts(&mut tx).await;
        tx.rollback().await?;
        result.map(|mut rows| {
            rows.sort_by_key(Value::to_string);
            rows
        })
    }

    fn synthetic_plan() -> RecoveryPlan {
        let creation = Uuid::from_u128(0x0123_4567_89ab_7def_8123_4567_89ab_cdef);
        let name = super::super::database_name(creation).unwrap();
        let contract = super::super::schema_contract();
        RecoveryPlan {
            format_version: 1,
            database_name: name.clone(),
            source_origin: serde_json::json!({
                "creation_operation": creation,
                "format_version": 1,
                "origin": "fresh_native",
                "database_name": name,
                "database_oid": 16_384,
                "authority_contract": authority_contract(),
                "tier_id": Uuid::from_u128(1),
                "namespace_uid": Uuid::from_u128(2),
                "cluster_name": "synthetic-tier",
                "schema_contract": contract,
            }),
            source_upgrades: Vec::new(),
            source_migrations: super::super::schema_contract(),
            prior_recovery: Vec::new(),
            relations: vec![RecoveryRelation {
                schema: "public".into(),
                name: "synthetic_relation".into(),
                kind: "r".into(),
                columns: vec![("id".into(), "uuid".into())],
                column_contract: Vec::new(),
                view_definition: None,
                sequence_options: None,
                rows: 0,
                sha256: hex::encode(Sha256::digest([])),
            }],
            constraints: Vec::new(),
            large_objects: Vec::new(),
        }
    }

    fn creation(plan: &RecoveryPlan) -> Uuid {
        uuid(&plan.source_origin, "creation_operation").unwrap()
    }

    fn refuses(plan: &RecoveryPlan) -> bool {
        let validated = plan.validate_source();
        matches!(
            validated,
            Err(OriginError::Recovery | OriginError::Identity)
        )
    }

    #[test]
    fn a_synthetic_fresh_native_plan_validates_and_each_lineage_defect_refuses() {
        let plan = synthetic_plan();
        assert!(!refuses(&plan));

        let origin_edits: Vec<(&str, Value)> = vec![
            ("creation_operation", serde_json::json!(Uuid::nil())),
            ("creation_operation", serde_json::json!("not-a-uuid")),
            ("format_version", serde_json::json!(2)),
            ("origin", serde_json::json!("adopted")),
            ("database_name", serde_json::json!("navigator_native_other")),
            ("database_oid", serde_json::json!(0)),
            ("authority_contract", serde_json::json!([])),
            ("tier_id", serde_json::json!(Uuid::nil())),
            ("cluster_name", serde_json::json!("not a dns label")),
            ("cluster_name", Value::Null),
            ("schema_contract", Value::Null),
            ("schema_contract", serde_json::json!([[1, "foreign"]])),
        ];
        for (key, value) in origin_edits {
            let mut changed = plan.clone();
            if value.is_null() {
                changed.source_origin.as_object_mut().unwrap().remove(key);
            } else {
                changed.source_origin[key] = value.clone();
            }
            assert!(refuses(&changed), "{key} = {value} must refuse");
        }

        let mut version = plan.clone();
        version.format_version = 2;
        assert!(refuses(&version));
        let mut renamed = plan.clone();
        renamed.database_name = "navigator_native_other".into();
        assert!(refuses(&renamed));
        let mut unknown = plan.clone();
        unknown
            .source_migrations
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!([29_991_231_999_999_i64, "unknown"]));
        assert!(refuses(&unknown), "a newer source schema refuses");
        let mut empty = plan.clone();
        empty.relations.clear();
        assert!(refuses(&empty));
    }

    fn upgraded_plan() -> RecoveryPlan {
        let mut plan = synthetic_plan();
        let full = plan.source_migrations.clone();
        let older = serde_json::json!(full.as_array().unwrap()[..1].to_vec());
        plan.source_origin["schema_contract"] = older.clone();
        let creation = creation(&plan);
        plan.source_upgrades = vec![serde_json::json!({
            "upgrade_operation": Uuid::from_u128(0x0123_4567_89ab_7def_8123_4567_89ab_0001),
            "predecessor_operation": creation,
            "creation_operation": creation,
            "from_schema_contract": older,
            "to_schema_contract": full,
            "authority_contract": authority_contract(),
            "completed_at": "2026-01-02T03:04:05Z",
        })];
        plan
    }

    #[test]
    fn upgrade_lineage_must_chain_exactly_from_creation_to_the_captured_schema() {
        let plan = upgraded_plan();
        assert!(
            plan.source_migrations.as_array().unwrap().len() > 1,
            "the release carries more than one migration"
        );
        plan.validate_source().unwrap();

        let step_edits: Vec<(&str, Value)> = vec![
            ("upgrade_operation", serde_json::json!(Uuid::nil())),
            ("upgrade_operation", serde_json::json!(creation(&plan))),
            ("creation_operation", serde_json::json!(Uuid::from_u128(9))),
            ("from_schema_contract", serde_json::json!([])),
            ("authority_contract", serde_json::json!([])),
            ("completed_at", Value::Null),
            (
                "to_schema_contract",
                plan.source_origin["schema_contract"].clone(),
            ),
            ("to_schema_contract", serde_json::json!([[1, "foreign"]])),
            (
                "predecessor_operation",
                serde_json::json!(Uuid::from_u128(9)),
            ),
        ];
        for (key, value) in step_edits {
            let mut changed = plan.clone();
            changed.source_upgrades[0][key] = value.clone();
            assert!(refuses(&changed), "upgrade {key} = {value} must refuse");
        }
        let mut missing_target = plan.clone();
        missing_target.source_upgrades[0]
            .as_object_mut()
            .unwrap()
            .remove("to_schema_contract");
        assert!(refuses(&missing_target));

        let mut forked = plan.clone();
        let twin = forked.source_upgrades[0].clone();
        forked.source_upgrades.push(twin);
        assert!(refuses(&forked), "two successors of one operation refuse");

        let mut incomplete = synthetic_plan();
        incomplete.source_origin["schema_contract"] = plan.source_origin["schema_contract"].clone();
        assert!(
            refuses(&incomplete),
            "an unupgraded older origin does not reach the captured schema"
        );
    }

    #[test]
    fn inventory_refuses_malformed_relations_and_prior_recoveries() {
        let plan = synthetic_plan();
        let relation_edits: Vec<fn(&mut RecoveryRelation)> = vec![
            |r| r.schema.clear(),
            |r| r.name.clear(),
            |r| r.schema = "pub\0lic".into(),
            |r| r.name = "a\0b".into(),
            |r| r.sha256 = "abc".into(),
            |r| r.sha256 = "Z".repeat(64),
            |r| r.kind = "f".into(),
        ];
        for edit in relation_edits {
            let mut changed = plan.clone();
            edit(&mut changed.relations[0]);
            assert!(refuses(&changed));
        }
        let mut duplicate = plan.clone();
        duplicate.relations.push(duplicate.relations[0].clone());
        assert!(refuses(&duplicate), "a relation identity appears once");

        let creation = creation(&plan);
        let digest = "a".repeat(64);
        let prior = serde_json::json!({
            "creation_operation": creation,
            "recovery_operation": Uuid::from_u128(7),
            "manifest_sha256": digest,
            "verified_plan_sha256": digest,
            "row_sha256": digest,
        });
        let mut recovered = plan.clone();
        recovered.prior_recovery = vec![prior.clone()];
        recovered.validate_source().unwrap();
        let mut two = recovered.clone();
        two.prior_recovery.push(prior.clone());
        assert!(refuses(&two));
        let prior_edits: Vec<(&str, Value)> = vec![
            ("creation_operation", serde_json::json!(Uuid::from_u128(9))),
            ("recovery_operation", serde_json::json!(Uuid::nil())),
            ("manifest_sha256", serde_json::json!("short")),
            ("verified_plan_sha256", serde_json::json!("G".repeat(64))),
            ("row_sha256", Value::Null),
        ];
        for (key, value) in prior_edits {
            let mut changed = recovered.clone();
            changed.prior_recovery[0][key] = value.clone();
            assert!(refuses(&changed), "prior {key} = {value} must refuse");
        }
    }

    #[test]
    fn exported_sequence_bytes_rebind_only_a_known_sequence() {
        let mut plan = synthetic_plan();
        assert!(matches!(
            plan.bind_exported_sequence("public", "synthetic_relation", 5, true),
            Err(OriginError::Recovery)
        ));
        plan.relations[0].kind = "S".into();
        plan.bind_exported_sequence("public", "synthetic_relation", 5, true)
            .unwrap();
        let mut hash = Sha256::new();
        hash.update((b"[5, true]".len() as u64).to_be_bytes());
        hash.update(b"[5, true]");
        assert_eq!(plan.relations[0].rows, 1);
        assert_eq!(plan.relations[0].sha256, hex::encode(hash.finalize()));
        assert_eq!(ident("we\"ird"), "\"we\"\"ird\"");
    }

    fn envelope(plan: &RecoveryPlan) -> Value {
        serde_json::json!({
            "format_version": 1,
            "paired": {
                "format_version": 1,
                "cross_database_atomic": false,
                "databases": [
                    {"database": "navigator", "database_name": plan.database_name, "recovery_plan": plan},
                    {"database": "forgejo"},
                ],
            },
        })
    }

    #[test]
    fn parse_accepts_only_the_paired_navigator_then_forgejo_envelope() {
        let plan = synthetic_plan();
        let bytes = serde_json::to_vec(&envelope(&plan)).unwrap();
        assert_eq!(parse(&bytes).unwrap(), plan);
        super::super::recovery::RecoveryInput::from_archive(Uuid::new_v4(), bytes).unwrap();
        let unpaired = envelope(&plan)["paired"].clone();
        assert_eq!(
            parse(&serde_json::to_vec(&unpaired).unwrap()).unwrap(),
            plan
        );

        assert!(parse(b"not json").is_err());
        assert!(parse(&vec![b' '; 16 * 1024 * 1024 + 1]).is_err());
        let edits: Vec<fn(&mut Value)> = vec![
            |v| v["format_version"] = serde_json::json!(2),
            |v| v["paired"]["format_version"] = serde_json::json!(2),
            |v| v["paired"]["cross_database_atomic"] = serde_json::json!(true),
            |v| v["paired"]["databases"] = serde_json::json!("none"),
            |v| {
                v["paired"]["databases"].as_array_mut().unwrap().pop();
            },
            |v| v["paired"]["databases"][0]["database"] = serde_json::json!("forgejo"),
            |v| v["paired"]["databases"][1]["database"] = serde_json::json!("navigator"),
            |v| {
                v["paired"]["databases"][0]
                    .as_object_mut()
                    .unwrap()
                    .remove("recovery_plan");
            },
            |v| v["paired"]["databases"][0]["recovery_plan"]["extra"] = serde_json::json!(1),
            |v| v["paired"]["databases"][0]["database_name"] = serde_json::json!("other"),
            |v| {
                v["paired"]["databases"][0]["recovery_plan"]["format_version"] =
                    serde_json::json!(3);
            },
        ];
        for edit in edits {
            let mut value = envelope(&plan);
            edit(&mut value);
            assert!(
                parse(&serde_json::to_vec(&value).unwrap()).is_err(),
                "{value}"
            );
        }
    }

    fn recovery_row(plan: &RecoveryPlan) -> Value {
        let manifest = serde_json::to_vec(&envelope(plan)).unwrap();
        let canonical = serde_json::to_vec(plan).unwrap();
        serde_json::json!({
            "creation_operation": creation(plan),
            "recovery_operation": Uuid::from_u128(7),
            "completed_at": "2026-01-02T03:04:05Z",
            "manifest_bytes": format!("\\x{}", hex::encode(&manifest)),
            "manifest_sha256": hex::encode(Sha256::digest(&manifest)),
            "source_identity_bytes": format!("\\x{}", hex::encode(&canonical)),
            "verified_plan_sha256": hex::encode(Sha256::digest(&canonical)),
        })
    }

    #[test]
    fn recovery_rows_summarize_only_when_their_bytes_match_their_digests() {
        let plan = synthetic_plan();
        let row = recovery_row(&plan);
        let summary = summarize_recovery_rows(std::slice::from_ref(&row)).unwrap();
        assert_eq!(summary.len(), 1);
        assert_eq!(summary[0]["manifest_sha256"], row["manifest_sha256"]);
        assert_eq!(summary[0]["row_sha256"].as_str().unwrap().len(), 64);
        let mut recovered = plan.clone();
        recovered.prior_recovery = summary;
        recovered.validate_source().unwrap();

        assert!(summarize_recovery_rows(&[row.clone(), row.clone()]).is_err());
        assert!(summarize_recovery_rows(&[]).unwrap().is_empty());
        let edits: Vec<(&str, Value)> = vec![
            ("completed_at", Value::Null),
            ("manifest_bytes", serde_json::json!("00ff")),
            ("manifest_bytes", serde_json::json!("\\xzz")),
            ("manifest_sha256", serde_json::json!("a".repeat(64))),
            ("source_identity_bytes", serde_json::json!("\\x00")),
            ("verified_plan_sha256", serde_json::json!("a".repeat(64))),
            ("recovery_operation", serde_json::json!("nope")),
        ];
        for (key, value) in edits {
            let mut changed = row.clone();
            changed[key] = value.clone();
            assert!(
                summarize_recovery_rows(&[changed]).is_err(),
                "{key} = {value}"
            );
        }
        let garbage = b"{}".to_vec();
        let mut unparsable = row.clone();
        unparsable["manifest_bytes"] = serde_json::json!(format!("\\x{}", hex::encode(&garbage)));
        unparsable["manifest_sha256"] = serde_json::json!(hex::encode(Sha256::digest(&garbage)));
        assert!(summarize_recovery_rows(&[unparsable]).is_err());
    }

    #[tokio::test]
    async fn routine_contracts_detect_bodies_overloads_additions_removals_and_refuse_aggregates() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let initial = recorded_routines(&pg).await.unwrap();
            assert!(initial.iter().any(|row| row[1] == "public" && row[2] == "graph_project_attach"));
            assert!(!initial.iter().any(|row| row[1] == "ag_catalog" && row[2] == "cypher"), "extension implementation is not portable application DDL");
            sqlx::raw_sql("CREATE FUNCTION public.recovery_routine_probe(value text) RETURNS text LANGUAGE sql IMMUTABLE AS $$ SELECT value $$")
                .execute(pg.pool()).await.unwrap();
            let added = recorded_routines(&pg).await.unwrap();
            assert_ne!(added, initial, "an extra routine is not an equivalent catalog");
            sqlx::raw_sql("CREATE OR REPLACE FUNCTION public.recovery_routine_probe(value text) RETURNS text LANGUAGE sql IMMUTABLE AS $$ SELECT value || 'changed' $$")
                .execute(pg.pool()).await.unwrap();
            let changed = recorded_routines(&pg).await.unwrap();
            assert_ne!(changed, added, "same signature does not hide a changed body");
            sqlx::raw_sql("CREATE FUNCTION public.recovery_routine_probe(value bigint) RETURNS bigint LANGUAGE sql IMMUTABLE AS $$ SELECT value $$")
                .execute(pg.pool()).await.unwrap();
            let overloaded = recorded_routines(&pg).await.unwrap();
            assert_ne!(overloaded, changed, "identity arguments preserve overloads");
            sqlx::raw_sql("DROP FUNCTION public.recovery_routine_probe(bigint); DROP FUNCTION public.recovery_routine_probe(text)")
                .execute(pg.pool()).await.unwrap();
            assert_eq!(recorded_routines(&pg).await.unwrap(), initial, "removal restores only the exact original routine set");
            sqlx::raw_sql("CREATE AGGREGATE public.recovery_routine_sum(bigint) (SFUNC=pg_catalog.int8pl, STYPE=bigint, INITCOND='0')")
                .execute(pg.pool()).await.unwrap();
            assert!(matches!(recorded_routines(&pg).await, Err(OriginError::Recovery)), "unsupported standalone aggregates must refuse, not disappear from the contract");
        }).await;
    }

    #[tokio::test]
    async fn real_snapshot_fingerprints_preserve_duplicates_nulls_and_empty_target_extras_refuse() {
        crate::test_support::with_postgres(async {
            let pg=PostgresDb::application().await.unwrap();
            sqlx::raw_sql("CREATE TABLE public.recovery_fingerprint_probe(value text); INSERT INTO public.recovery_fingerprint_probe VALUES(NULL),(''),('same'),('same')").execute(pg.pool()).await.unwrap();
            let mut tx=pg.pool().begin().await.unwrap();
            sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY; SET LOCAL search_path=pg_catalog").execute(&mut *tx).await.unwrap();
            let plan=capture(&mut tx).await.unwrap().unwrap();tx.rollback().await.unwrap();
            let proof=plan.relations.iter().find(|r|r.name=="recovery_fingerprint_probe").unwrap();
            assert_eq!(proof.rows,4);
            assert_eq!(proof.columns,vec![("value".into(),"text".into())]);
            let mut verify=pg.pool().begin().await.unwrap();verify_target(&mut verify,&plan).await.unwrap();verify.rollback().await.unwrap();
            let sequence:String=sqlx::query_scalar("SELECT pg_get_serial_sequence('public.project_status_transition','sequence')").fetch_one(pg.pool()).await.unwrap();
            sqlx::raw_sql(AssertSqlSafe(format!("ALTER SEQUENCE {sequence} INCREMENT BY -1"))).execute(pg.pool()).await.unwrap();
            let mut verify=pg.pool().begin().await.unwrap();assert!(verify_target(&mut verify,&plan).await.is_err(),"same sequence rows do not authorize descending generation");verify.rollback().await.unwrap();
            sqlx::raw_sql(AssertSqlSafe(format!("ALTER SEQUENCE {sequence} INCREMENT BY 1"))).execute(pg.pool()).await.unwrap();
            let mut verify=pg.pool().begin().await.unwrap();verify_target(&mut verify,&plan).await.unwrap();verify.rollback().await.unwrap();
            sqlx::query("INSERT INTO public.recovery_fingerprint_probe VALUES('same')").execute(pg.pool()).await.unwrap();
            let mut verify=pg.pool().begin().await.unwrap();assert!(verify_target(&mut verify,&plan).await.is_err());verify.rollback().await.unwrap();
            sqlx::raw_sql("DELETE FROM public.recovery_fingerprint_probe WHERE ctid IN (SELECT ctid FROM public.recovery_fingerprint_probe WHERE value='same' LIMIT 1); CREATE TABLE public.recovery_empty_extra(id bigint)").execute(pg.pool()).await.unwrap();
            let mut verify=pg.pool().begin().await.unwrap();assert!(verify_target(&mut verify,&plan).await.is_err(),"even an empty unclassified target relation refuses");verify.rollback().await.unwrap();
            let mut newer=plan.clone();newer.source_migrations.as_array_mut().unwrap().push(serde_json::json!([29_991_231_999_999_i64,"unknown"]));
            assert!(newer.validate_source().is_err());
            let mut changed=plan.clone();changed.source_origin["database_name"]=serde_json::json!("foreign");
            assert!(changed.validate_source().is_err());
        }).await;
    }
    #[tokio::test]
    async fn actual_age_label_no_inherit_refuses_with_unchanged_stored_rows() {
        crate::test_support::with_postgres(async {
            let pg=PostgresDb::application().await.unwrap();
            let mut tx=pg.pool().begin().await.unwrap();
            sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY").execute(&mut *tx).await.unwrap();
            let plan=capture(&mut tx).await.unwrap().unwrap();tx.rollback().await.unwrap();
            let mut verify=pg.pool().begin().await.unwrap();verify_target(&mut verify,&plan).await.unwrap();verify.rollback().await.unwrap();
            let (child,parent):(String,String)=sqlx::query_as("SELECT i.inhrelid::regclass::text,i.inhparent::regclass::text FROM pg_inherits i JOIN pg_class c ON c.oid=i.inhrelid JOIN pg_namespace n ON n.oid=c.relnamespace WHERE n.nspname='navigator_graph' AND c.relname='Person'").fetch_one(pg.pool()).await.unwrap();
            sqlx::raw_sql(AssertSqlSafe(format!("ALTER TABLE {child} NO INHERIT {parent}"))).execute(pg.pool()).await.unwrap();
            let mut verify=pg.pool().begin().await.unwrap();assert!(verify_target(&mut verify,&plan).await.is_err(),"AGE traversal inheritance is part of the logical schema");verify.rollback().await.unwrap();
        }).await;
    }
    #[tokio::test]
    async fn registered_age_allocator_does_not_allow_an_ordinary_cyclic_sequence() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *tx)
                .await
                .unwrap();
            let plan = capture(&mut tx).await.unwrap().unwrap();
            tx.rollback().await.unwrap();
            assert!(plan.relations.iter().any(|r| r.name == "_label_id_seq"
                && r.sequence_options
                    .as_ref()
                    .is_some_and(|v| v[5] == serde_json::json!(true))));
            let mut tx = pg.pool().begin().await.unwrap();
            verify_target(&mut tx, &plan).await.unwrap();
            tx.rollback().await.unwrap();
            sqlx::raw_sql("CREATE SEQUENCE public.recovery_domain_cycle CYCLE")
                .execute(pg.pool())
                .await
                .unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::raw_sql("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
                .execute(&mut *tx)
                .await
                .unwrap();
            let plan = capture(&mut tx).await.unwrap().unwrap();
            tx.rollback().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            assert!(
                verify_target(&mut tx, &plan).await.is_err(),
                "ordinary cyclic domain allocation still refuses"
            );
            tx.rollback().await.unwrap();
        })
        .await;
    }

    /// Lift the guards that keep lineage rows immutable, inside one transaction.
    const UNLOCK: &str = "SET LOCAL session_replication_role=replica;
        DO $$ DECLARE t text; c text; BEGIN
        FOREACH t IN ARRAY ARRAY['database_origin','database_recovery'] LOOP
        FOR c IN SELECT conname FROM pg_constraint WHERE conrelid=('public.'||t)::regclass AND contype<>'n' LOOP
        EXECUTE format('ALTER TABLE public.%I DROP CONSTRAINT IF EXISTS %I CASCADE',t,c); END LOOP; END LOOP; END $$;";

    /// A backup that cannot be proved whole is refused at the source, before
    /// anyone depends on it.
    #[tokio::test]
    async fn a_source_with_broken_lineage_catalog_or_references_is_never_captured() {
        let recovery = "INSERT INTO public.database_recovery(singleton,recovery_operation,creation_operation,manifest_sha256,manifest_bytes,source_identity_bytes) \
             SELECT true,gen_random_uuid(),creation_operation,repeat('0',64),'x','x' FROM public.database_origin;";
        let defects = [
            "UPDATE ag_catalog.ag_label SET seq_name='missing_'||id".to_owned(),
            "CREATE FOREIGN DATA WRAPPER sample NO HANDLER; CREATE SERVER sample FOREIGN DATA WRAPPER sample; \
             CREATE FOREIGN TABLE public.recovery_elsewhere(id bigint) SERVER sample"
                .to_owned(),
            "ALTER TABLE public.project DISABLE TRIGGER ALL".to_owned(),
            "CREATE TABLE public.recovery_parent(a int,b int,UNIQUE(a,b)); \
             CREATE TABLE public.recovery_child(a int,b int); \
             INSERT INTO public.recovery_child VALUES(1,NULL); \
             ALTER TABLE public.recovery_child ADD FOREIGN KEY(a,b) REFERENCES public.recovery_parent(a,b) \
             MATCH FULL NOT VALID"
                .to_owned(),
            "UPDATE pg_catalog.pg_index SET indisready=false WHERE indrelid='public.project'::regclass".to_owned(),
            "UPDATE pg_catalog.pg_constraint SET confmatchtype='p' WHERE contype='f'".to_owned(),
            format!("{UNLOCK} INSERT INTO public.database_origin SELECT * FROM public.database_origin"),
            format!("{UNLOCK} UPDATE public.database_origin SET database_name='elsewhere'"),
            format!("{UNLOCK} {recovery}"),
            format!("{UNLOCK} {recovery} {recovery}"),
        ];
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            for defect in defects {
                let mut tx = pg.pool().begin().await.unwrap();
                assert!(capture(&mut tx).await.unwrap().is_some());
                sqlx::raw_sql(AssertSqlSafe(defect))
                    .execute(&mut *tx)
                    .await
                    .unwrap();
                assert!(matches!(capture(&mut tx).await, Err(OriginError::Recovery)));
                tx.rollback().await.unwrap();
            }
            let mut tx = pg.pool().begin().await.unwrap();
            let emptied = format!("{UNLOCK} DELETE FROM public.database_origin");
            sqlx::raw_sql(AssertSqlSafe(emptied))
                .execute(&mut *tx)
                .await
                .unwrap();
            assert!(capture(&mut tx).await.unwrap().is_none());
            tx.rollback().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::raw_sql("DROP TABLE public.database_origin CASCADE")
                .execute(&mut *tx)
                .await
                .unwrap();
            assert!(capture(&mut tx).await.unwrap().is_none());
            tx.rollback().await.unwrap();
        })
        .await;
    }

    /// A source from before Assistant Chat archives every turn, and one without AGE has no label allocator.
    #[tokio::test]
    async fn a_source_without_chats_or_a_graph_archives_every_turn() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            sqlx::raw_sql(
                "DROP TABLE public.assistant_chat CASCADE; \
                 ALTER TABLE public.assistant_turn DROP COLUMN assistant_chat_id CASCADE; \
                 DROP EXTENSION age CASCADE; \
                 SET LOCAL session_replication_role=replica; \
                 INSERT INTO public.assistant_turn(id,person_id,kind,content) \
                 VALUES (gen_random_uuid(),gen_random_uuid(),'prompt','Synthetic turn')",
            )
            .execute(&mut *tx)
            .await
            .unwrap();
            let relations = observed(&mut tx, Observation::ArchiveSource).await.unwrap();
            let turns = relations.iter().find(|r| r.name == "assistant_turn");
            assert_eq!(turns.unwrap().rows, 1);
            let mut allocator = relations[0].clone();
            allocator.name = "_label_id_seq".into();
            let registered = registered_age_label_allocator(&mut tx, &allocator).await;
            assert!(!registered.unwrap());
            tx.rollback().await.unwrap();
        })
        .await;
    }

    /// A restored target holds exactly the captured relations, and none of its
    /// generated identities can be handed out twice.
    #[tokio::test]
    async fn a_target_with_other_relations_or_a_reusable_identity_is_refused() {
        crate::test_support::with_postgres(async {
            let pg = PostgresDb::application().await.unwrap();
            let mut tx = pg.pool().begin().await.unwrap();
            let plan = capture(&mut tx).await.unwrap().unwrap();
            verify_target(&mut tx, &plan).await.unwrap();
            let mut missing = plan.clone();
            missing.relations.pop();
            let mut renamed = plan.clone();
            renamed.relations.last_mut().unwrap().name = "recovery_renamed".into();
            for altered in [missing, renamed] {
                assert!(matches!(
                    verify_target(&mut tx, &altered).await,
                    Err(OriginError::Recovery)
                ));
            }
            tx.rollback().await.unwrap();
            for reusable in [
                "CREATE TABLE public.recovery_serial(id bigserial); INSERT INTO public.recovery_serial VALUES(5)",
                "CREATE SEQUENCE public.recovery_exhausted MAXVALUE 2; SELECT setval('public.recovery_exhausted',2)",
            ] {
                let mut tx = pg.pool().begin().await.unwrap();
                sqlx::raw_sql(reusable).execute(&mut *tx).await.unwrap();
                let plan = capture(&mut tx).await.unwrap().unwrap();
                assert!(matches!(
                    verify_target(&mut tx, &plan).await,
                    Err(OriginError::Recovery)
                ));
                tx.rollback().await.unwrap();
            }
        })
        .await;
    }

    /// A plan that describes `pg` exactly as it stands.
    async fn plan_of(pg: &PostgresDb) -> RecoveryPlan {
        let mut tx = pg.pool().begin().await.unwrap();
        sqlx::raw_sql(
            "SET LOCAL TimeZone='UTC'; SET LOCAL IntervalStyle='iso_8601'; \
             SET LOCAL search_path=pg_catalog",
        )
        .execute(&mut *tx)
        .await
        .unwrap();
        let relations = observed(&mut tx, Observation::RecoveryTarget).await;
        let constraints = constraints(&mut tx).await;
        RecoveryPlan {
            relations: relations.unwrap(),
            constraints: constraints.unwrap(),
            ..synthetic_plan()
        }
    }

    /// Bind `plan` to the pending recovery as if it had arrived with the archive.
    async fn bind(pg: &PostgresDb, plan: &RecoveryPlan, evidence: &[u8]) {
        let manifest = serde_json::to_vec(&envelope(plan)).unwrap();
        let mut tx = pg.pool().begin().await.unwrap();
        sqlx::raw_sql("ALTER TABLE database_recovery DISABLE TRIGGER database_recovery_immutable")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query(
            "UPDATE database_recovery SET manifest_bytes=$1,manifest_sha256=$2,source_identity_bytes=$3",
        )
        .bind(&manifest)
        .bind(hex::encode(Sha256::digest(&manifest)))
        .bind(evidence)
        .execute(&mut *tx)
        .await
        .unwrap();
        sqlx::raw_sql("ALTER TABLE database_recovery ENABLE TRIGGER database_recovery_immutable")
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    }

    /// A restored database that matches its plan opens once its completion is
    /// kept. A lost commit or a failed reopen is named, and a refusal stays sealed.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn a_restored_database_opens_only_when_its_completion_is_recorded() {
        use super::super::{recovery, tests as origin};
        use sqlx::Connection as _;
        let hook = |timing: &str, body: &str| {
            format!(
                "CREATE FUNCTION synthetic_hook() RETURNS trigger LANGUAGE plpgsql AS \
                 $$ BEGIN {body} RETURN NULL; END $$; CREATE {timing} FOR EACH ROW \
                 WHEN (NEW.completed_at IS NOT NULL) EXECUTE FUNCTION synthetic_hook()"
            )
        };
        let at_commit = "CONSTRAINT TRIGGER synthetic_hook AFTER UPDATE ON database_recovery \
                         DEFERRABLE INITIALLY DEFERRED";
        let before = "TRIGGER synthetic_hook BEFORE UPDATE ON database_recovery";
        // PostgreSQL marks a half-dropped database this way and refuses to alter it.
        let invalid = "UPDATE pg_database SET datconnlimit=-2 WHERE datname=current_database();";
        let unreachable =
            "EXECUTE format('ALTER DATABASE %I SET local_preload_libraries=synthetic_missing', \
                           current_database());";
        let cases = [
            ("opened", String::new()),
            ("commit", hook(at_commit, "RAISE EXCEPTION 'refused';")),
            ("reopen", hook(at_commit, invalid)),
            ("unreachable", hook(at_commit, unreachable)),
            ("unsaved", hook(before, "")),
            ("evidence", String::new()),
            // A client that connected before the seal is still there after it.
            ("connected", String::new()),
            (
                "mixed",
                "INSERT INTO mirror_backfill_run (id,batch_size,status) \
                 VALUES (gen_random_uuid(),1,'running')"
                    .into(),
            ),
            (
                "origin",
                "ALTER TABLE database_origin DISABLE TRIGGER database_origin_immutable; \
                 UPDATE database_origin SET cluster_name='synthetic-elsewhere'; \
                 ALTER TABLE database_origin ENABLE TRIGGER database_origin_immutable"
                    .into(),
            ),
        ];
        let options = origin::options();
        let admin = PostgresDb::connect(options.clone()).await.unwrap();
        let mut outcomes = Vec::new();
        for (case, setup) in cases {
            let operation = Uuid::new_v4();
            let input = recovery::RecoveryInput::new(Uuid::new_v4(), vec![1], vec![1]).unwrap();
            let created = super::super::create(options.clone(), operation, origin::tier()).await;
            let pending = created.unwrap().initialize_recovery(input).await.unwrap();
            let mut pg = pending.postgres().clone();
            let name = pending.database();
            sqlx::raw_sql(AssertSqlSafe(setup))
                .execute(pg.pool())
                .await
                .unwrap();
            let plan = plan_of(&pg).await;
            let mut evidence = serde_json::to_vec(&plan).unwrap();
            if case == "evidence" {
                evidence.push(b' ');
            }
            bind(&pg, &plan, &evidence).await;
            let mut client = None;
            if case == "connected" {
                let target = pg.pool().connect_options();
                client = Some(sqlx::PgConnection::connect_with(&target).await.unwrap());
            }
            let (ended, named) = match pending.verify_and_complete().await {
                Ok(recovery::CompletedRecovery::Open(native)) => {
                    pg = native.postgres().clone();
                    // Its marker names the recovery after the creation.
                    let read = super::super::origin(&pg).await.unwrap().unwrap();
                    assert_eq!(read.operation, operation);
                    ("open".to_string(), native.database())
                }
                Ok(recovery::CompletedRecovery::CommitUnconfirmed { database, .. }) => {
                    ("commit unconfirmed".to_string(), database)
                }
                Ok(recovery::CompletedRecovery::ReopenUnconfirmed { database, .. }) => {
                    ("reopen unconfirmed".to_string(), database)
                }
                Err(error) => (format!("refused: {error}"), name.clone()),
            };
            assert_eq!(named, name);
            let connects: bool =
                sqlx::query_scalar("SELECT datallowconn FROM pg_database WHERE datname=$1")
                    .bind(&name)
                    .fetch_one(admin.pool())
                    .await
                    .unwrap();
            if let Some(client) = client {
                client.close().await.unwrap();
            }
            origin::cleanup(options.clone(), pg, operation).await;
            outcomes.push((case, ended, connects));
        }
        admin.pool().close().await;
        let refused = format!("refused: {}", OriginError::Recovery);
        assert_eq!(
            outcomes,
            [
                ("opened", "open", true),
                ("commit", "commit unconfirmed", false),
                ("reopen", "reopen unconfirmed", false),
                ("unreachable", "reopen unconfirmed", true),
                ("unsaved", refused.as_str(), false),
                ("evidence", refused.as_str(), false),
                ("connected", refused.as_str(), false),
                ("mixed", refused.as_str(), false),
                ("origin", refused.as_str(), false),
            ]
            .map(|(case, ended, connects)| (case, ended.to_string(), connects))
        );
    }

    #[test]
    fn a_contract_extends_only_a_list_that_starts_with_it() {
        let list = |values: &[i64]| serde_json::json!(values);
        assert!(prefix(&list(&[1]), &list(&[1, 2])));
        for (older, newer) in [
            (list(&[]), list(&[1])),
            (list(&[2]), list(&[1, 2])),
            (Value::Null, list(&[1])),
        ] {
            assert!(!prefix(&older, &newer), "{older} {newer}");
        }
    }
}
