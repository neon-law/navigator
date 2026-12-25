//! Explicit archive operations. Writer and verifier are separate invocations/ADC identities.
use std::{path::PathBuf, process::ExitCode};

use anyhow::{ensure, Result};
use archives::write_only::operations::{self, Config, LocalReceipt, Request};
use clap::Subcommand;
use serde::Serialize;

#[derive(Debug, Subcommand)]
pub enum ArchivesCmd {
    /// Bind admitted source identities and reviewed paired coverage into private config.
    Config {
        #[arg(
            long,
            conflicts_with = "object_store",
            required_unless_present = "object_store"
        )]
        local_root: Option<PathBuf>,
        /// Explicit source bucket/prefix, credential path and byte/object limits JSON.
        #[arg(
            long,
            conflicts_with = "local_root",
            required_unless_present = "local_root"
        )]
        object_store: Option<PathBuf>,
        #[arg(long)]
        destinations: PathBuf,
        #[arg(long)]
        source_project_number: Option<u64>,
        #[arg(
            long,
            conflicts_with = "registered_navigator_only",
            required_unless_present = "registered_navigator_only"
        )]
        coverage: Option<PathBuf>,
        #[arg(long)]
        registered_navigator_only: bool,
        #[arg(long)]
        out: PathBuf,
    },
    /// Read the admitted source's immutable authority fingerprint for private config review.
    SourceIdentity {
        #[arg(long)]
        out: PathBuf,
    },
    /// Seal Navigator rows once in the configured local/object store, then create offsite objects.
    /// Acknowledged uploads still require separate verification/catalog registration.
    Capture {
        #[arg(long)]
        config: PathBuf,
        /// Exact sealed source receipt; never reads PostgreSQL or re-extracts when supplied.
        #[arg(long, alias = "reuse-sealed")]
        reuse_local: Option<PathBuf>,
        /// Stable operator-selected identity for object capture/recovery; changed cutoffs need new identities.
        #[arg(long)]
        capture_id: Option<String>,
        /// Explicit bounded retry from an existing sealed generation.
        #[arg(long, default_value_t=0, value_parser=clap::value_parser!(u8).range(0..=3))]
        delivery_attempt: u8,
        #[arg(long)]
        out: PathBuf,
    },
    /// Verify the sealed source objects and query Iceberg without PostgreSQL reads.
    #[command(alias = "verify-local")]
    VerifySealed {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        receipt: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Separate reader ADC verifies project/UBLA/retention and complete Iceberg closure.
    /// Does not publish a catalog or attest effective writer IAM or PITR/DBOS recovery.
    VerifyCloud {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        destination: usize,
        #[arg(long)]
        report: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// Archive Receipts worker: claim one requested rollout capture, take the paired capture once, verify the sealed
    /// generation, and record its immutable receipt. Without settings it leaves requests pending.
    ReceiptsWorker {
        /// Private worker settings: `local_root` or `object_store`, `destinations`, `source_project_number`.
        #[arg(long)]
        settings: PathBuf,
        /// The reviewed paired coverage manifest.
        #[arg(long)]
        coverage: PathBuf,
    },
    /// Independently check both source watermarks of the latest verified scheduled receipt.
    Freshness {
        #[arg(long, default_value_t = 13, value_parser = clap::value_parser!(i64).range(1..=168))]
        max_age_hours: i64,
    },
    /// Print the public Archive Receipt facts a saved `verify-sealed` or `verify-cloud` output yields.
    Receipt {
        #[arg(long)]
        verification: PathBuf,
    },
    /// Render proposed create-only writer/separate-verifier bucket policy; applies NOTHING.
    ProvisioningPlan {
        #[arg(long)]
        config: PathBuf,
        #[arg(long)]
        writer: String,
        #[arg(long)]
        verifier: String,
        #[arg(long)]
        out: PathBuf,
    },
}

async fn read<T: serde::de::DeserializeOwned>(path: &PathBuf) -> Result<T> {
    Ok(serde_json::from_slice(&tokio::fs::read(path).await?)?)
}

async fn read_local(path: &PathBuf) -> Result<LocalReceipt> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Receipt(LocalReceipt),
        Report(operations::Report),
    }
    Ok(match read(path).await? {
        Saved::Receipt(receipt) => receipt,
        Saved::Report(report) => report.local,
    })
}

async fn write(path: &PathBuf, value: &impl Serialize) -> Result<()> {
    use tokio::io::AsyncWriteExt as _;
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .await?;
    file.write_all(&serde_json::to_vec_pretty(value)?).await?;
    file.sync_all().await?;
    Ok(())
}

pub async fn run(command: ArchivesCmd) -> ExitCode {
    if let Ok(code) = execute(command).await {
        code
    } else {
        // Storage/database details can include private content. Keep them out of CLI logs.
        eprintln!(
            "hudson: archive operation failed; no verified backup/catalog success was declared"
        );
        ExitCode::FAILURE
    }
}

async fn execute(command: ArchivesCmd) -> Result<ExitCode> {
    match command {
        ArchivesCmd::Config {
            local_root,
            object_store,
            destinations,
            source_project_number,
            coverage,
            registered_navigator_only: _,
            out,
        } => {
            configure(
                local_root,
                object_store,
                destinations,
                source_project_number,
                coverage,
                out,
            )
            .await
        }
        ArchivesCmd::SourceIdentity { out } => {
            let pg = store::postgres::PostgresDb::application().await?;
            let hash = operations::source_identity(pg.pool()).await?;
            write(&out, &serde_json::json!({"source_identity_sha256":hash})).await?;
            Ok(ExitCode::SUCCESS)
        }
        ArchivesCmd::Capture {
            config,
            reuse_local,
            capture_id,
            delivery_attempt,
            out,
        } => {
            let config: Config = read(&config).await?;
            let reuse_local = match reuse_local {
                Some(path) => Some(read_local(&path).await?),
                None => None,
            };
            let request = Request {
                capture_id,
                delivery_attempt,
                config_sha256: config.digest()?,
                config,
                reuse_local,
            };
            let report = operations::execute(&request).await?;
            let code = if report.all_destinations_acknowledged {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
            write(&out, &report).await?;
            eprintln!("Archive transport report written; cloud verification/catalog promotion remain separate");
            Ok(code)
        }
        ArchivesCmd::VerifySealed {
            config,
            receipt,
            out,
        } => {
            let config: Config = read(&config).await?;
            let receipt = read_local(&receipt).await?;
            config.validate()?;
            let sealed = operations::verify::sealed(&receipt, &config).await;
            write_verified(&out, sealed.map_err(Into::into)).await
        }
        ArchivesCmd::VerifyCloud {
            config,
            destination,
            report,
            out,
        } => {
            let config: Config = read(&config).await?;
            let previous = read(&report).await?;
            let verified = verify_cloud_report(&config, &previous, destination).await;
            write_verified(&out, verified).await
        }
        ArchivesCmd::ReceiptsWorker { settings, coverage } => {
            receipts_worker(&settings, &coverage).await
        }
        ArchivesCmd::Freshness { max_age_hours } => freshness(max_age_hours).await,
        ArchivesCmd::Receipt { verification } => print_receipt(&verification).await,
        ArchivesCmd::ProvisioningPlan {
            config,
            writer,
            verifier,
            out,
        } => {
            let plan = operations::provisioning_plan(&read(&config).await?, &writer, &verifier)?;
            write(&out, &plan).await?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

async fn configure(
    local_root: Option<PathBuf>,
    object_store: Option<PathBuf>,
    destinations: PathBuf,
    source_project_number: Option<u64>,
    coverage: Option<PathBuf>,
    out: PathBuf,
) -> Result<ExitCode> {
    let pg = store::postgres::PostgresDb::application().await?;
    let coverage = match coverage {
        Some(path) => Some(read(&path).await?),
        None => None,
    };
    let object_store = match object_store {
        Some(path) => Some(read(&path).await?),
        None => None,
    };
    let settings = WorkerSettings {
        local_root,
        object_store,
        destinations: read(&destinations).await?,
        source_project_number,
    };
    write(&out, &bind_config(&pg, settings, coverage).await?).await?;
    Ok(ExitCode::SUCCESS)
}

/// The deployment's reviewed capture settings, bound to the live source identities at each run.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerSettings {
    #[serde(default)]
    local_root: Option<PathBuf>,
    #[serde(default)]
    object_store: Option<operations::object_store::Config>,
    destinations: Vec<operations::Destination>,
    source_project_number: Option<u64>,
}

async fn bind_config(
    pg: &store::postgres::PostgresDb,
    settings: WorkerSettings,
    coverage: Option<archives::coverage::ConfiguredCoverage>,
) -> Result<Config> {
    let capture = match coverage {
        Some(coverage) => operations::CaptureScope::Paired {
            coverage,
            forgejo_identity_sha256: operations::forgejo_source_identity(pg).await?,
        },
        None => operations::CaptureScope::RegisteredNavigator,
    };
    ensure!(
        settings.local_root.is_some() != settings.object_store.is_some(),
        "select exactly one of a local root or an object store"
    );
    let config = Config {
        format_version: if settings.object_store.is_some() {
            2
        } else {
            1
        },
        object_store: settings.object_store,
        local_root: settings.local_root.unwrap_or_default(),
        destinations: settings.destinations,
        source_project_number: settings.source_project_number,
        source_identity_sha256: operations::source_identity(pg.pool()).await?,
        capture,
    };
    config.validate()?;
    Ok(config)
}

/// Reduce a saved verification to the public receipt facts, for checking the format offline.
async fn print_receipt(verification: &PathBuf) -> Result<ExitCode> {
    let verification: operations::verify::Verification = read(verification).await?;
    let facts = verification.receipt_facts(chrono::Utc::now())?;
    println!("{}", serde_json::to_string_pretty(&facts)?);
    Ok(ExitCode::SUCCESS)
}

/// Write a verification that succeeded; a refused one declares nothing.
async fn write_verified(
    out: &PathBuf,
    verification: Result<operations::verify::Verification>,
) -> Result<ExitCode> {
    write(out, &verification?).await?;
    Ok(ExitCode::SUCCESS)
}

/// The deployment environment whose scheduled receipts this process answers for.
fn environment() -> Result<&'static str> {
    let staging = store::config::staging_from(crate::process_env)?;
    Ok(if staging { "staging" } else { "production" })
}

async fn freshness(max_age_hours: i64) -> Result<ExitCode> {
    let environment = environment()?;
    let pg = store::postgres::PostgresDb::application().await?;
    let now = chrono::Utc::now();
    let cutoff = store::archive_receipts::latest_scheduled_cutoff(&pg, environment, now).await?;
    let fresh = cutoff.is_some_and(|cutoff| now - cutoff <= chrono::Duration::hours(max_age_hours));
    println!(
        "{}",
        serde_json::json!({
            "environment": environment,
            "state": if fresh { "fresh" } else { "stale" },
            "oldest_source_cutoff_at": cutoff,
        })
    );
    Ok(if fresh {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// One claimed request per run. A failure is recorded as a stable code; details that can name private storage or
/// relations never leave the process.
async fn receipts_worker(settings: &PathBuf, coverage: &PathBuf) -> Result<ExitCode> {
    use store::archive_receipts as receipts;
    if !tokio::fs::try_exists(settings).await? {
        eprintln!("hudson: archive receipts are not configured here; requests stay pending");
        return Ok(ExitCode::SUCCESS);
    }
    let pg = store::postgres::PostgresDb::application().await?;
    let Some(claim) = receipts::claim_next(&pg, chrono::Utc::now()).await? else {
        return Ok(ExitCode::SUCCESS);
    };
    let outcome = capture_and_verify(&pg, &claim, settings, coverage).await;
    record_outcome(&pg, claim.id, outcome).await
}

/// Record what one claimed attempt came to, and exit by whether its receipt is verified.
async fn record_outcome(
    pg: &store::postgres::PostgresDb,
    claim: uuid::Uuid,
    outcome: std::result::Result<store::archive_receipts::VerifiedFacts, &'static str>,
) -> Result<ExitCode> {
    use store::archive_receipts as receipts;
    let now = chrono::Utc::now();
    let receipt = match outcome {
        Ok(facts) => receipts::record_verified(pg, claim, &facts, now).await?,
        Err(code) => receipts::record_failed(pg, claim, code, now).await?,
    };
    eprintln!(
        "hudson: archive receipt {} {} attempt {} is {}",
        receipt.rollout_id,
        receipt.phase.as_str(),
        receipt.attempt,
        receipt.state.as_str()
    );
    Ok(if receipt.state == receipts::State::Verified {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

async fn capture_and_verify(
    pg: &store::postgres::PostgresDb,
    claim: &store::archive_receipts::Claim,
    settings: &PathBuf,
    coverage: &PathBuf,
) -> std::result::Result<store::archive_receipts::VerifiedFacts, &'static str> {
    let config = async {
        let settings: WorkerSettings = read(settings).await?;
        bind_config(pg, settings, Some(read(coverage).await?)).await
    }
    .await
    .map_err(|_| "configuration_refused")?;
    capture_config(pg, claim, &config).await
}

/// Capture the bound configuration, or reopen what an earlier attempt of this claim sealed, then reopen and verify it.
async fn capture_config(
    pg: &store::postgres::PostgresDb,
    claim: &store::archive_receipts::Claim,
    config: &Config,
) -> std::result::Result<store::archive_receipts::VerifiedFacts, &'static str> {
    let reuse_local = match &claim.sealed_report {
        Some(report) => Some(
            serde_json::from_value::<operations::Report>(report.clone())
                .map_err(|_| "sealed_report_unreadable")?
                .local,
        ),
        None => None,
    };
    let receipt = &claim.receipt;
    let request = Request {
        capture_id: Some(format!(
            "archive-receipt-{}-{}-{}",
            receipt.rollout_id,
            receipt.phase.as_str(),
            receipt.attempt
        )),
        delivery_attempt: 0,
        config_sha256: config.digest().map_err(|_| "configuration_refused")?,
        config: config.clone(),
        reuse_local,
    };
    let report = operations::execute(&request)
        .await
        .map_err(|_| "capture_failed")?;
    let sealed = serde_json::to_value(&report).map_err(|_| "capture_failed")?;
    store::archive_receipts::record_sealed(pg, claim.id, &sealed)
        .await
        .map_err(|_| "claim_lost")?;
    let verification = operations::verify::sealed(&report.local, config)
        .await
        .map_err(|_| "verification_failed")?;
    verification
        .receipt_facts(chrono::Utc::now())
        .map_err(|_| "verification_mismatch")
}

async fn verify_cloud_report(
    config: &Config,
    previous: &operations::Report,
    destination: usize,
) -> Result<operations::verify::Verification> {
    ensure!(
        previous.config_sha256 == config.digest()?,
        "verification configuration differs from original request"
    );
    let entry = previous
        .destinations
        .iter()
        .find(|entry| entry.destination == destination)
        .ok_or_else(|| anyhow::anyhow!("destination attempt is missing"))?;
    let prepared = entry
        .prepared
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("destination was never prepared"))?;
    let generation = match &entry.outcome {
        Some(operations::DestinationOutcome::Acknowledged { generation, .. }) => Some(*generation),
        _ => None,
    };
    let report = operations::verify::cloud(
        config,
        destination,
        &prepared.inventory_key,
        generation,
        &prepared.inventory_sha256,
        &previous.local.inventory_sha256,
    )
    .await;
    report.map_err(anyhow::Error::from).and_then(unpromoted)
}

/// A verification reads; one that claims to have moved the catalog is refused.
fn unpromoted(
    report: operations::verify::Verification,
) -> Result<operations::verify::Verification> {
    ensure!(
        !report.catalog_promoted,
        "verification cannot promote a catalog"
    );
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser as _;

    /// A private directory holding a valid local-root configuration with one destination.
    fn configured() -> (tempfile::TempDir, PathBuf, Config) {
        let dir = tempfile::tempdir().unwrap();
        let value = serde_json::json!({
            "format_version": 1,
            "local_root": dir.path().join("sealed"),
            "source_project_number": null,
            "source_identity_sha256": "a".repeat(64),
            "capture": {"scope": "registered_navigator"},
            "destinations": [{
                "project_number": 7,
                "bucket": "example-offsite-archive",
                "location": "us-west1",
                "minimum_retention_seconds":
                    cloud::archives_project::OFFSITE_ARCHIVES_RETENTION_SECONDS,
            }],
        });
        let path = dir.path().join("config.json");
        std::fs::write(&path, value.to_string()).unwrap();
        let config = serde_json::from_value(value).unwrap();
        (dir, path, config)
    }

    fn receipt(root: &std::path::Path) -> serde_json::Value {
        serde_json::json!({
            "root": root,
            "root_uri": "file:///synthetic",
            "inventory_key": "inventory.json",
            "inventory_sha256": "b".repeat(64),
            "cutoff_at": "2026-01-02T03:04:05Z",
            "tables": 1,
            "rows": 2,
        })
    }

    fn report(config: &Config, root: &std::path::Path) -> serde_json::Value {
        serde_json::json!({
            "config_sha256": config.digest().unwrap(),
            "local": receipt(root),
            "destinations": [
                {"destination": 0, "prepared": null, "outcome": null, "preparation_failed": true}
            ],
            "all_destinations_acknowledged": false,
            "catalog_promoted": false,
        })
    }

    #[tokio::test]
    async fn the_provisioning_plan_is_written_once_as_a_private_proposal() {
        use std::os::unix::fs::PermissionsExt as _;
        let (dir, config, _) = configured();
        let out = dir.path().join("plan.json");
        let plan = |writer: &str, out: &PathBuf| ArchivesCmd::ProvisioningPlan {
            config: config.clone(),
            writer: writer.to_owned(),
            verifier: "serviceAccount:example-verifier".to_owned(),
            out: out.clone(),
        };
        assert_eq!(
            run(plan("serviceAccount:example-writer", &out)).await,
            ExitCode::SUCCESS
        );
        assert_eq!(out.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        let written: serde_json::Value = read(&out).await.unwrap();
        let destination = &written["destinations"][0];
        assert_eq!(destination["bucket"]["name"], "example-offsite-archive");
        assert_eq!(
            destination["writer_binding"],
            serde_json::json!({
                "role": "roles/storage.objectCreator",
                "member": "serviceAccount:example-writer"
            })
        );
        assert_eq!(destination["automatic_apply"], false);

        let before = std::fs::read(&out).unwrap();
        assert_eq!(
            run(plan("serviceAccount:example-other", &out)).await,
            ExitCode::FAILURE,
            "an existing output is never replaced"
        );
        assert_eq!(std::fs::read(&out).unwrap(), before);
        let same_identity = dir.path().join("same.json");
        assert_eq!(
            run(plan("serviceAccount:example-verifier", &same_identity)).await,
            ExitCode::FAILURE
        );
        assert!(!same_identity.exists());
    }

    #[tokio::test]
    async fn a_saved_report_or_its_receipt_names_the_same_sealed_source() {
        let (dir, _, config) = configured();
        let (receipt_path, report_path) = (
            dir.path().join("receipt.json"),
            dir.path().join("report.json"),
        );
        std::fs::write(&receipt_path, receipt(dir.path()).to_string()).unwrap();
        std::fs::write(&report_path, report(&config, dir.path()).to_string()).unwrap();
        let from_receipt = read_local(&receipt_path).await.unwrap();
        let from_report = read_local(&report_path).await.unwrap();
        assert_eq!(from_receipt.inventory_sha256, "b".repeat(64));
        assert_eq!(
            serde_json::to_value(from_receipt).unwrap(),
            serde_json::to_value(from_report).unwrap()
        );
        std::fs::write(&receipt_path, "{}").unwrap();
        assert!(read_local(&receipt_path).await.is_err());
    }

    #[tokio::test]
    async fn cloud_verification_is_bound_to_the_original_config_and_a_prepared_destination() {
        let (dir, config_path, config) = configured();
        let previous: operations::Report =
            serde_json::from_value(report(&config, dir.path())).unwrap();
        let refusal = |config: Config, previous: operations::Report, destination| async move {
            verify_cloud_report(&config, &previous, destination)
                .await
                .map(drop)
                .expect_err("refused")
                .to_string()
        };
        assert_eq!(
            refusal(config.clone(), previous.clone(), 0).await,
            "destination was never prepared"
        );
        assert_eq!(
            refusal(config.clone(), previous.clone(), 1).await,
            "destination attempt is missing"
        );
        let mut retargeted = config.clone();
        retargeted.destinations[0].bucket = "example-other-archive".to_owned();
        assert_eq!(
            refusal(retargeted, previous, 0).await,
            "verification configuration differs from original request"
        );

        let report_path = dir.path().join("report.json");
        std::fs::write(&report_path, report(&config, dir.path()).to_string()).unwrap();
        let out = dir.path().join("verification.json");
        assert_eq!(
            run(ArchivesCmd::VerifyCloud {
                config: config_path,
                destination: 0,
                report: report_path,
                out: out.clone(),
            })
            .await,
            ExitCode::FAILURE
        );
        assert!(!out.exists(), "a refusal declares no verification");
    }

    #[tokio::test]
    async fn an_unsealed_source_fails_capture_and_verification_without_writing_a_result() {
        let (dir, config, _) = configured();
        let receipt_path = dir.path().join("receipt.json");
        std::fs::write(
            &receipt_path,
            receipt(&dir.path().join("sealed")).to_string(),
        )
        .unwrap();
        let out = dir.path().join("out.json");
        for command in [
            ArchivesCmd::Capture {
                config: config.clone(),
                reuse_local: Some(receipt_path.clone()),
                capture_id: None,
                delivery_attempt: 0,
                out: out.clone(),
            },
            ArchivesCmd::VerifySealed {
                config: config.clone(),
                receipt: receipt_path.clone(),
                out: out.clone(),
            },
            ArchivesCmd::Capture {
                config: dir.path().join("missing-config.json"),
                reuse_local: None,
                capture_id: None,
                delivery_attempt: 0,
                out: out.clone(),
            },
        ] {
            assert_eq!(run(command).await, ExitCode::FAILURE);
            assert!(!out.exists());
        }
    }

    #[test]
    fn a_verification_that_claims_a_promotion_is_refused() {
        let report = |promoted: bool| {
            serde_json::from_value::<operations::verify::Verification>(serde_json::json!({
                "inventory_uri": "file:///synthetic/inventory.json",
                "inventory_sha256": "a".repeat(64),
                "objects": 1,
                "query_counts": [],
                "bucket_policy_checked": false,
                "writer_authorization_review_required": true,
                "catalog_promoted": promoted,
                "restore_scope": {
                    "capture_kind": "registered_navigator",
                    "cutoff_at": "2026-01-01T00:00:00Z",
                    "snapshot": "synthetic",
                    "target_writes_authorized": false,
                    "activation_accepted": false,
                    "provider_effect_recovery_accepted": false
                },
                "payloads": {
                    "copied": 0, "referenced": 0, "references_exhaustive": true,
                    "missing_recovery_dependencies": []
                }
            }))
            .unwrap()
        };
        assert_eq!(unpromoted(report(false)).unwrap().objects, 1);
        let refused = unpromoted(report(true)).unwrap_err();
        assert_eq!(refused.to_string(), "verification cannot promote a catalog");
    }

    #[tokio::test]
    async fn freshness_requires_a_recent_cutoff_from_each_scheduled_source() {
        use store::archive_receipts::{self as receipts, VerificationScope, VerifiedFacts};
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let environment = environment().unwrap();
            let freshness = || run(ArchivesCmd::Freshness { max_age_hours: 13 });
            assert_eq!(freshness().await, ExitCode::FAILURE);

            let now = chrono::Utc::now();
            // One future source must not be hidden by the other source's older cutoff.
            for (slot_age, forgejo_age, expected) in [
                (60, -1, ExitCode::FAILURE),
                (36, 24, ExitCode::FAILURE),
                (24, 2, ExitCode::SUCCESS),
            ] {
                let slot = now - chrono::Duration::hours(slot_age);
                receipts::request_scheduled(&pg, environment, "26.12.13", slot)
                    .await
                    .unwrap();
                let claimed = receipts::claim_next(&pg, now).await.unwrap().unwrap();
                let facts = VerifiedFacts {
                    generation_id: uuid::Uuid::now_v7(),
                    inventory_sha256: "a".repeat(64),
                    navigator_cutoff_at: now - chrono::Duration::hours(1),
                    forgejo_cutoff_at: now - chrono::Duration::hours(forgejo_age),
                    verified_at: now,
                    objects: 3,
                    tables: 2,
                    rows: 1,
                    verification_scope: VerificationScope::SealedLocal,
                };
                let recorded = record_outcome(&pg, claimed.id, Ok(facts)).await.unwrap();
                assert_eq!(recorded, ExitCode::SUCCESS);
                assert_eq!(freshness().await, expected);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn archive_config_binds_the_same_source_authority_in_local_and_object_modes() {
        store::test_support::with_postgres(async {
            let dir = tempfile::tempdir().unwrap();
            let settings = dir.path().join("object.json");
            let destinations = dir.path().join("destinations.json");
            let identity = dir.path().join("identity.json");
            std::fs::write(&destinations, "[]").unwrap();
            std::fs::write(
                &settings,
                serde_json::json!({
                    "bucket": "example-sealed-archive",
                    "prefix": "synthetic/source",
                    "authentication": "gke_metadata",
                    "max_generation_bytes": 1_000_000,
                    "max_object_bytes": 100_000,
                    "max_objects": 2048,
                    "max_rows_per_table": 100
                })
                .to_string(),
            )
            .unwrap();
            assert_eq!(
                run(ArchivesCmd::SourceIdentity {
                    out: identity.clone()
                })
                .await,
                ExitCode::SUCCESS
            );
            let identity: serde_json::Value = read(&identity).await.unwrap();
            for local in [true, false] {
                let out = dir.path().join(format!("config-{local}.json"));
                let command = ArchivesCmd::Config {
                    local_root: local.then(|| dir.path().to_owned()),
                    object_store: (!local).then(|| settings.clone()),
                    destinations: destinations.clone(),
                    source_project_number: None,
                    coverage: None,
                    registered_navigator_only: true,
                    out: out.clone(),
                };
                assert_eq!(run(command).await, ExitCode::SUCCESS);
                let config: Config = read(&out).await.unwrap();
                assert_eq!(
                    config.source_identity_sha256,
                    identity["source_identity_sha256"]
                );
                assert_eq!(config.object_store.is_none(), local);
                assert_eq!(config.format_version, if local { 1 } else { 2 });
                assert!(matches!(
                    config.capture,
                    operations::CaptureScope::RegisteredNavigator
                ));
            }
        })
        .await;
    }

    #[tokio::test]
    async fn an_operator_can_reopen_a_local_generation_but_cannot_claim_a_paired_receipt() {
        store::test_support::with_postgres(async {
            let (dir, config_path, mut config) = configured();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            config.source_identity_sha256 = operations::source_identity(pg.pool()).await.unwrap();
            config.destinations.clear();
            std::fs::create_dir(&config.local_root).unwrap();
            std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();

            let initial = dir.path().join("first.json");
            let replay = dir.path().join("replay.json");
            let verify = dir.path().join("verified.json");
            let capture = |reuse_local, out| ArchivesCmd::Capture {
                config: config_path.clone(),
                reuse_local,
                capture_id: None,
                delivery_attempt: 0,
                out,
            };
            assert_eq!(run(capture(None, initial.clone())).await, ExitCode::SUCCESS);
            assert_eq!(
                run(capture(Some(initial.clone()), replay.clone())).await,
                ExitCode::SUCCESS
            );
            let first: operations::Report = read(&initial).await.unwrap();
            let repeated: operations::Report = read(&replay).await.unwrap();
            assert_eq!(
                first.local.inventory_sha256,
                repeated.local.inventory_sha256
            );
            assert_eq!(first.local.cutoff_at, repeated.local.cutoff_at);
            assert_eq!(
                run(ArchivesCmd::VerifySealed {
                    config: config_path,
                    receipt: replay,
                    out: verify.clone(),
                })
                .await,
                ExitCode::SUCCESS
            );
            assert_eq!(
                run(ArchivesCmd::Receipt {
                    verification: verify
                })
                .await,
                ExitCode::FAILURE
            );
        })
        .await;
    }

    #[tokio::test]
    async fn the_receipts_worker_waits_for_settings_then_records_a_refusal_as_a_failed_receipt() {
        use store::archive_receipts::{self as receipts, Phase, State};
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            let operator = uuid::Uuid::now_v7();
            sqlx::query(
                "INSERT INTO person (id, name, email) VALUES ($1, 'Operator', 'ops@example.com')",
            )
            .bind(operator)
            .execute(pg.pool())
            .await
            .unwrap();
            let rollout = "navigator-fleet-26.12.9";
            receipts::request(
                &pg,
                "staging",
                "26.12.9",
                rollout,
                Phase::Pre,
                operator,
                chrono::Utc::now(),
            )
            .await
            .unwrap();
            let dir = tempfile::tempdir().unwrap();
            let (settings, coverage) = (
                dir.path().join("settings.json"),
                dir.path().join("coverage.json"),
            );
            let worker = || ArchivesCmd::ReceiptsWorker {
                settings: settings.clone(),
                coverage: coverage.clone(),
            };
            let state = || async {
                receipts::latest(&pg, rollout, Phase::Pre)
                    .await
                    .unwrap()
                    .unwrap()
            };
            assert_eq!(run(worker()).await, ExitCode::SUCCESS);
            assert_eq!(
                state().await.state,
                State::Pending,
                "unconfigured: the request waits"
            );

            std::fs::write(
                &settings,
                r#"{"destinations": [], "source_project_number": 7}"#,
            )
            .unwrap();
            assert_eq!(run(worker()).await, ExitCode::FAILURE);
            let failed = state().await;
            assert_eq!(failed.state, State::Failed);
            assert_eq!(failed.failure.as_deref(), Some("configuration_refused"));
            assert!(failed.verified.is_none());

            // Nothing is left to claim: the worker succeeds and the failed receipt stands.
            assert_eq!(run(worker()).await, ExitCode::SUCCESS);
            assert_eq!(state().await.state, State::Failed);
        })
        .await;
    }

    /// Settings that bind to both databases reach the capture, which its unset Navigator reader refuses.
    #[tokio::test]
    async fn bound_settings_reach_the_capture_and_its_failure_is_recorded() {
        use sqlx::Connection as _;
        use store::archive_receipts as receipts;
        store::test_support::with_postgres(async {
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            // The server holds one `forgejo` database. The archive tests take it in turn under this lock, which
            // PostgreSQL scopes to the database it is taken in.
            let shared = std::env::var("NAVIGATOR_TEST_POSTGRES_DATABASE");
            let server = pg.pool().connect_options().as_ref().clone();
            let server = server.database(shared.as_deref().unwrap_or("smoke"));
            let mut owner = sqlx::PgConnection::connect_with(&server).await.unwrap();
            for statement in [
                "SELECT pg_advisory_lock(hashtext('synthetic-forgejo'))",
                "DROP DATABASE IF EXISTS forgejo WITH (FORCE)",
                "CREATE DATABASE forgejo",
            ] {
                sqlx::raw_sql(statement).execute(&mut owner).await.unwrap();
            }
            let previous = crate::test_env::RestoreEnv::of([
                "NAVIGATOR_ARCHIVE_POSTGRES_USER",
                "NAVIGATOR_ARCHIVE_FORGEJO_USER",
                "NAVIGATOR_ARCHIVE_FORGEJO_PASSWORD",
            ]);
            std::env::remove_var("NAVIGATOR_ARCHIVE_POSTGRES_USER");
            std::env::set_var("NAVIGATOR_ARCHIVE_FORGEJO_USER", "postgres");
            std::env::set_var("NAVIGATOR_ARCHIVE_FORGEJO_PASSWORD", "synthetic");
            let (dir, _, config) = configured();
            std::fs::create_dir(&config.local_root).unwrap();
            let settings = dir.path().join("settings.json");
            let bound = serde_json::json!({
                "local_root": config.local_root, "destinations": config.destinations,
                "source_project_number": null,
            });
            std::fs::write(&settings, bound.to_string()).unwrap();
            let coverage = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../k8s/postgres/archive/coverage.json");
            let now = chrono::Utc::now();
            receipts::request_scheduled(&pg, "staging", "26.12.13", now)
                .await
                .unwrap();
            let claim = receipts::claim_next(&pg, now).await.unwrap().unwrap();
            let outcome = capture_and_verify(&pg, &claim, &settings, &coverage).await;
            drop(previous);
            sqlx::raw_sql("DROP DATABASE forgejo WITH (FORCE)")
                .execute(&mut owner)
                .await
                .unwrap();
            owner.close().await.unwrap();
            assert_eq!(outcome.unwrap_err(), "capture_failed");
        })
        .await;
    }

    #[test]
    fn cloud_archive_config_accepts_object_source_and_refuses_ambiguous_backing() {
        let base = [
            "hudson",
            "ops",
            "archives",
            "config",
            "--destinations",
            "/synthetic/destinations.json",
            "--coverage",
            "/synthetic/coverage.json",
            "--out",
            "/synthetic/config.json",
        ];
        assert!(crate::Cli::try_parse_from(base).is_err());
        let object = base
            .into_iter()
            .chain(["--object-store", "/synthetic/source-store.json"]);
        assert!(crate::Cli::try_parse_from(object.clone()).is_ok());
        assert!(
            crate::Cli::try_parse_from(object.chain(["--local-root", "/synthetic/local"])).is_err()
        );
        assert!(crate::Cli::try_parse_from([
            "hudson",
            "ops",
            "archives",
            "verify-sealed",
            "--config",
            "/synthetic/config.json",
            "--receipt",
            "/synthetic/receipt.json",
            "--out",
            "/synthetic/verification.json"
        ])
        .is_ok());
    }

    #[test]
    fn archive_commands_require_explicit_reviewed_scope_and_report_bound_verification() {
        assert!(crate::Cli::try_parse_from([
            "hudson",
            "ops",
            "archives",
            "config",
            "--local-root",
            "/synthetic-private-archive",
            "--destinations",
            "/synthetic/destinations.json",
            "--out",
            "/synthetic/config.json"
        ])
        .is_err());
        assert!(crate::Cli::try_parse_from([
            "hudson",
            "ops",
            "archives",
            "config",
            "--local-root",
            "/synthetic-private-archive",
            "--destinations",
            "/synthetic/destinations.json",
            "--coverage",
            "/synthetic/coverage.json",
            "--out",
            "/synthetic/config.json"
        ])
        .is_ok());
        assert!(crate::Cli::try_parse_from([
            "hudson",
            "ops",
            "archives",
            "verify-cloud",
            "--config",
            "/synthetic/config.json",
            "--destination",
            "0",
            "--report",
            "/synthetic/report.json",
            "--out",
            "/synthetic/verification.json"
        ])
        .is_ok());
        assert!(crate::Cli::try_parse_from([
            "hudson",
            "ops",
            "archives",
            "verify-cloud",
            "--config",
            "/synthetic/config.json",
            "--destination",
            "0",
            "--out",
            "/synthetic/verification.json"
        ])
        .is_err());
    }

    /// Offsite delivery that is refused still leaves a report of the sealed local generation, and the command fails.
    /// Verifying that destination in the cloud then fails too, and declares no verification.
    #[tokio::test]
    async fn an_unreachable_destination_is_reported_and_never_verified() {
        store::test_support::with_postgres(async {
            let (dir, config_path, mut config) = configured();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            config.source_identity_sha256 = operations::source_identity(pg.pool()).await.unwrap();
            std::fs::create_dir(&config.local_root).unwrap();
            std::fs::write(&config_path, serde_json::to_vec(&config).unwrap()).unwrap();
            let (_refused, _identity) = crate::test_https::offline_google().await;
            let out = dir.path().join("report.json");
            let capture = ArchivesCmd::Capture {
                config: config_path.clone(),
                reuse_local: None,
                capture_id: None,
                delivery_attempt: 0,
                out: out.clone(),
            };
            assert_eq!(run(capture).await, ExitCode::FAILURE);
            let mut report: operations::Report = read(&out).await.unwrap();
            assert!(!report.all_destinations_acknowledged);
            assert!(!report.catalog_promoted);
            let entry = &mut report.destinations[0];
            let prepared = entry.prepared.clone().unwrap();
            entry.outcome = Some(operations::DestinationOutcome::Acknowledged {
                inventory_uri: "gs://example-offsite-archive/inventory.json".into(),
                inventory_key: prepared.inventory_key,
                generation: 1,
            });
            for outcome in [entry.outcome.clone(), None] {
                report.destinations[0].outcome = outcome;
                assert!(verify_cloud_report(&config, &report, 0).await.is_err());
            }
            std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS_JSON");
        })
        .await;
    }

    /// The offline check prints a receipt only for a paired verification whose counts agree.
    #[tokio::test]
    async fn a_paired_verification_reduces_to_a_receipt() {
        let database = |name: &str, rows: usize| {
            serde_json::json!({
                "database": name, "database_name": name, "cutoff_at": "2026-12-08T21:10:12Z",
                "snapshot": "00000003-00000002-1", "server_version": "16.16",
                "extensions": [], "column_schema_sha256": "c".repeat(64),
                "coverage": {"relations": []},
                "tables": [{
                    "table": format!("{name}_0"), "rows": rows, "bytes": 10,
                    "key": format!("synthetic/{name}_0/data/snapshot.parquet"), "sha256": "d".repeat(64),
                }],
                "non_mvcc_relations": [], "iceberg_metadata_keys": [], "schemas": [],
            })
        };
        let count = |rows: usize| {
            serde_json::json!({
                "metadata_uri": "file:///synthetic/metadata/v1.metadata.json", "rows": rows
            })
        };
        let mut verification = serde_json::json!({
            "inventory_uri": "file:///synthetic/inventory.json",
            "inventory_sha256": "b".repeat(64),
            "objects": 4,
            "query_counts": [count(3), count(5)],
            "bucket_policy_checked": false,
            "writer_authorization_review_required": true,
            "catalog_promoted": false,
            "restore_scope": {
                "capture_kind": "paired_relational",
                "source_identity_sha256": "e".repeat(64),
                "forgejo_identity_sha256": "f".repeat(64),
                "cutoff_at": "2026-12-08 21:10:12 UTC",
                "snapshot": "paired",
                "paired_manifest": {
                    "format_version": 1,
                    "generation": "0193f0a0-0000-7000-8000-000000000001",
                    "cross_database_atomic": false,
                    "databases": [database("navigator", 3), database("forgejo", 5)],
                },
                "target_writes_authorized": false,
                "activation_accepted": false,
                "provider_effect_recovery_accepted": false,
            },
            "payloads": {"copied": 0, "referenced": 0, "references_exhaustive": false,
                "missing_recovery_dependencies": []},
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("verification.json");
        for (rows, expected) in [(5, ExitCode::SUCCESS), (6, ExitCode::FAILURE)] {
            verification["query_counts"][1] = count(rows);
            std::fs::write(&path, verification.to_string()).unwrap();
            let command = ArchivesCmd::Receipt {
                verification: path.clone(),
            };
            assert_eq!(run(command).await, expected);
        }
    }

    /// Every stage of a claimed capture answers with its own stable code, an
    /// earlier attempt's sealed generation is reopened instead of captured
    /// again, and a Navigator-only generation never becomes a receipt.
    #[tokio::test]
    async fn a_claimed_capture_seals_once_and_names_the_stage_that_refused_it() {
        use store::archive_receipts as receipts;
        store::test_support::with_postgres(async {
            let (_dir, _, mut config) = configured();
            let pg = store::postgres::PostgresDb::application().await.unwrap();
            config.source_identity_sha256 = operations::source_identity(pg.pool()).await.unwrap();
            config.destinations.clear();
            let now = chrono::Utc::now();
            receipts::request_scheduled(&pg, "staging", "26.12.13", now)
                .await
                .unwrap();
            let mut claim = receipts::claim_next(&pg, now).await.unwrap().unwrap();
            let sealed = || async {
                sqlx::query_scalar::<_, Option<serde_json::Value>>(
                    "SELECT sealed_report FROM archive_receipt WHERE id = $1",
                )
                .bind(claim.id)
                .fetch_one(pg.pool())
                .await
                .unwrap()
            };

            // Nowhere to seal it: nothing is recorded.
            let refused = capture_config(&pg, &claim, &config).await;
            assert_eq!(refused.unwrap_err(), "capture_failed");
            assert!(sealed().await.is_none());

            std::fs::create_dir(&config.local_root).unwrap();
            let unpaired = capture_config(&pg, &claim, &config).await;
            assert_eq!(unpaired.unwrap_err(), "verification_mismatch");
            let first = sealed().await.unwrap();

            claim.sealed_report = Some(first.clone());
            let reopened = capture_config(&pg, &claim, &config).await;
            assert_eq!(reopened.unwrap_err(), "verification_mismatch");
            assert_eq!(
                sealed().await.unwrap()["local"],
                first["local"],
                "the second attempt captured nothing new"
            );

            claim.sealed_report = Some(serde_json::json!({"local": 1}));
            let unreadable = capture_config(&pg, &claim, &config).await;
            assert_eq!(unreadable.unwrap_err(), "sealed_report_unreadable");

            claim.sealed_report = None;
            claim.id = uuid::Uuid::now_v7();
            let lost = capture_config(&pg, &claim, &config).await;
            assert_eq!(lost.unwrap_err(), "claim_lost");
        })
        .await;
    }

    /// A paired scope needs the Forgejo reader identity: without it no
    /// configuration is written.
    #[tokio::test]
    async fn a_paired_configuration_is_refused_without_the_forgejo_reader() {
        store::test_support::with_postgres(async {
            let dir = tempfile::tempdir().unwrap();
            let destinations = dir.path().join("destinations.json");
            std::fs::write(&destinations, "[]").unwrap();
            let coverage = dir.path().join("coverage.json");
            std::fs::write(
                &coverage,
                include_str!("../../k8s/postgres/archive/coverage.json"),
            )
            .unwrap();
            let config = |coverage, out| ArchivesCmd::Config {
                local_root: Some(dir.path().to_owned()),
                object_store: None,
                destinations: destinations.clone(),
                source_project_number: None,
                coverage,
                registered_navigator_only: false,
                out,
            };
            let paired = dir.path().join("paired.json");
            assert_eq!(
                run(config(Some(coverage), paired.clone())).await,
                ExitCode::FAILURE
            );
            assert!(!paired.exists());
            let alone = dir.path().join("navigator.json");
            assert_eq!(run(config(None, alone.clone())).await, ExitCode::SUCCESS);
            assert!(alone.exists(), "only the pairing was refused");
        })
        .await;
    }
}
