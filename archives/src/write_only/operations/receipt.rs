//! Reduce an independent verification to an Archive Receipt's public facts: identities and aggregates only. The
//! inventory URI, metadata paths, table names and relation coverage stay with the archive.
use anyhow::{ensure, Context, Result};
use store::archive_receipts::{VerificationScope, VerifiedFacts};

use super::verify::Verification;
use crate::coverage::PairedManifest;

impl Verification {
    /// The receipt facts for a paired Navigator and Forgejo generation, refused unless every count agrees with the
    /// sealed manifest.
    pub fn receipt_facts(
        &self,
        verified_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<VerifiedFacts> {
        ensure!(
            self.inventory_sha256.len() == 64
                && self
                    .inventory_sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
            "the verified inventory digest is not a SHA-256"
        );
        ensure!(
            self.restore_scope.capture_kind == "paired_relational",
            "only a paired Navigator and Forgejo capture yields a rollout receipt"
        );
        let manifest: PairedManifest = serde_json::from_value(
            self.restore_scope
                .paired_manifest
                .clone()
                .context("the paired manifest is missing")?,
        )?;
        ensure!(
            !manifest.cross_database_atomic,
            "a paired generation never claims cross-database atomicity"
        );
        let cutoff = |name: &str| {
            let mut matching = manifest
                .databases
                .iter()
                .filter(|database| database.database == name);
            match (matching.next(), matching.next()) {
                (Some(database), None) => Ok(database.cutoff_at),
                _ => anyhow::bail!("the paired manifest must name {name} exactly once"),
            }
        };
        ensure!(
            manifest.databases.len() == 2,
            "a paired generation holds exactly two databases"
        );
        let sealed_tables: usize = manifest.databases.iter().map(|db| db.tables.len()).sum();
        let sealed_rows: usize = manifest
            .databases
            .iter()
            .flat_map(|db| &db.tables)
            .map(|table| table.rows)
            .sum();
        let queried_rows: usize = self.query_counts.iter().map(|count| count.rows).sum();
        ensure!(
            self.query_counts.len() == sealed_tables && queried_rows == sealed_rows,
            "the queried tables differ from the sealed manifest"
        );
        ensure!(self.objects > 0 && sealed_tables > 0, "an empty generation");
        let verification_scope = if self.bucket_policy_checked {
            VerificationScope::Offsite
        } else if self.inventory_uri.starts_with("file://") {
            VerificationScope::SealedLocal
        } else if self.inventory_uri.starts_with("gs://") {
            VerificationScope::SealedObjectStore
        } else {
            anyhow::bail!("unknown verified archive backing");
        };
        let count = |value: usize| u64::try_from(value).context("count exceeds 64 bits");
        Ok(VerifiedFacts {
            generation_id: manifest.generation,
            inventory_sha256: self.inventory_sha256.clone(),
            navigator_cutoff_at: cutoff("navigator")?,
            forgejo_cutoff_at: cutoff("forgejo")?,
            verified_at,
            objects: count(self.objects)?,
            tables: count(sealed_tables)?,
            rows: count(sealed_rows)?,
            verification_scope,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A verification shaped like `hudson ops archives verify-sealed` output, with synthetic names.
    fn verification(uri: &str) -> serde_json::Value {
        let database = |name: &str, cutoff: &str, rows: &[usize]| {
            serde_json::json!({
                "database": name, "database_name": name, "cutoff_at": cutoff,
                "snapshot": "00000003-00000002-1", "server_version": "16.16",
                "extensions": [["plpgsql", "1.0"]], "column_schema_sha256": "c".repeat(64),
                "coverage": {"relations": []},
                "tables": rows.iter().enumerate().map(|(index, rows)| serde_json::json!({
                    "table": format!("{name}_{index}"), "rows": rows, "bytes": 10,
                    "key": format!("synthetic/{name}_{index}/data/snapshot.parquet"), "sha256": "d".repeat(64),
                })).collect::<Vec<_>>(),
                "non_mvcc_relations": [], "iceberg_metadata_keys": [], "schemas": [],
            })
        };
        let query_counts: Vec<_> = [3, 4, 5]
            .iter()
            .map(|rows| {
                serde_json::json!({
                    "metadata_uri": format!("{uri}/synthetic/metadata/v1.metadata.json"), "rows": rows,
                })
            })
            .collect();
        serde_json::json!({
            "inventory_uri": format!("{uri}/synthetic/inventory.json"),
            "inventory_sha256": "b".repeat(64),
            "objects": 12,
            "query_counts": query_counts,
            "bucket_policy_checked": false,
            "writer_authorization_review_required": true,
            "catalog_promoted": false,
            "restore_scope": {
                "capture_kind": "paired_relational",
                "source_identity_sha256": "e".repeat(64),
                "forgejo_identity_sha256": "f".repeat(64),
                "cutoff_at": "2026-12-08 21:10:12 UTC",
                "snapshot": "paired; see individual database watermarks",
                "paired_manifest": {
                    "format_version": 1,
                    "generation": "0193f0a0-0000-7000-8000-000000000001",
                    "cross_database_atomic": false,
                    "databases": [
                        database("navigator", "2026-12-08T21:10:12.052284Z", &[3, 4]),
                        database("forgejo", "2026-12-08T21:10:21.278740Z", &[5]),
                    ],
                },
                "target_writes_authorized": false,
                "activation_accepted": false,
                "provider_effect_recovery_accepted": false,
            },
            "payloads": {"copied": 0, "referenced": 0, "references_exhaustive": false,
                "missing_recovery_dependencies": []},
        })
    }

    fn parse(value: serde_json::Value) -> Verification {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn a_paired_verification_reduces_to_aggregates_and_identities() {
        let now = chrono::Utc::now();
        let facts = parse(verification("file:///archive"))
            .receipt_facts(now)
            .unwrap();
        assert_eq!(
            facts.generation_id.to_string(),
            "0193f0a0-0000-7000-8000-000000000001"
        );
        assert_eq!((facts.objects, facts.tables, facts.rows), (12, 3, 12));
        assert_eq!(facts.verification_scope, VerificationScope::SealedLocal);
        assert_eq!(
            facts.navigator_cutoff_at.to_rfc3339(),
            "2026-12-08T21:10:12.052284+00:00"
        );
        assert_eq!(
            facts.forgejo_cutoff_at.to_rfc3339(),
            "2026-12-08T21:10:21.278740+00:00"
        );
        let public = serde_json::to_string(&facts).unwrap();
        for private in ["synthetic", "navigator_0", "file://", "inventory.json"] {
            assert!(
                !public.contains(private),
                "{private} leaked into the receipt"
            );
        }
        assert_eq!(
            parse(verification("gs://example-sealed/prefix"))
                .receipt_facts(now)
                .unwrap()
                .verification_scope,
            VerificationScope::SealedObjectStore
        );
        let mut offsite = verification("gs://example-offsite");
        offsite["bucket_policy_checked"] = true.into();
        assert_eq!(
            parse(offsite)
                .receipt_facts(now)
                .unwrap()
                .verification_scope,
            VerificationScope::Offsite
        );
    }

    #[test]
    fn disagreeing_or_partial_verifications_yield_no_receipt() {
        let now = chrono::Utc::now();
        let mut short = verification("file:///archive");
        short["query_counts"].as_array_mut().unwrap().pop();
        let mut navigator_only = verification("file:///archive");
        navigator_only["restore_scope"]["paired_manifest"]["databases"]
            .as_array_mut()
            .unwrap()
            .pop();
        let mut registered = verification("file:///archive");
        registered["restore_scope"]["capture_kind"] = "registered_navigator".into();
        let mut atomic = verification("file:///archive");
        atomic["restore_scope"]["paired_manifest"]["cross_database_atomic"] = true.into();
        let mut foreign = verification("s3://elsewhere");
        foreign["bucket_policy_checked"] = false.into();
        for refused in [short, navigator_only, registered, atomic, foreign] {
            assert!(parse(refused).receipt_facts(now).is_err());
        }
    }

    #[test]
    fn a_pair_that_names_one_database_twice_or_cannot_be_read_yields_no_receipt() {
        let now = chrono::Utc::now();
        let mut twice = verification("file:///archive");
        twice["restore_scope"]["paired_manifest"]["databases"][1]["database"] = "navigator".into();
        let refused = parse(twice).receipt_facts(now).err().unwrap();
        assert!(refused.to_string().contains("must name"));
        let mut unreadable = verification("file:///archive");
        unreadable["restore_scope"]["paired_manifest"] = serde_json::json!({"databases": 7});
        assert!(parse(unreadable).receipt_facts(now).is_err());
    }
}
