//! Privileged, PG-only resolution of retained client-view posting evidence.
//! The Person UUID attributes the operator decision; it is not a login credential.

use anyhow::{Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use store::project_slack_deliveries::reconciliation::{self, Decision, Request};
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Operation {
    /// Resolve verified retained client-view evidence without sending a notice.
    ReconcileClientView(ReconcileArgs),
}

#[derive(Clone, Copy, ValueEnum)]
pub enum DecisionArg {
    Posted,
    VerifiedNotPosted,
}

/// Record an operator-verified decision. This command never sends to Slack.
#[derive(Args)]
pub struct ReconcileArgs {
    /// Stable audit operation; reuse only for the identical decision.
    #[arg(long)]
    operation: Uuid,
    #[arg(long)]
    project: Uuid,
    /// Expected current native ownership epoch, never a Source capture override.
    #[arg(long)]
    ownership_epoch: Uuid,
    /// Attributed Person, verified for current Firm-management authority.
    /// The privileged PostgreSQL connection authorizes this operator command;
    /// supplying a Person UUID does not authenticate that Person.
    #[arg(long)]
    actor_person: Uuid,
    /// Opaque UUID of private evidence the operator independently reviewed.
    /// No evidence content or provider credentials belong on the command line.
    #[arg(long)]
    evidence_reference: Uuid,
    #[arg(long, value_enum)]
    decision: DecisionArg,
}

impl ReconcileArgs {
    fn request(self) -> Request {
        Request {
            operation_id: self.operation,
            project_id: self.project,
            ownership_epoch: self.ownership_epoch,
            actor_person_id: self.actor_person,
            evidence_reference: self.evidence_reference,
            decision: match self.decision {
                DecisionArg::Posted => Decision::Posted,
                DecisionArg::VerifiedNotPosted => Decision::VerifiedNotPosted,
            },
        }
    }
}

pub fn run(operation: Operation) -> Result<()> {
    crate::postgres_ops::command_runtime()
        .context("build operator runtime")?
        .block_on(reconcile(operation))
}

async fn reconcile(operation: Operation) -> Result<()> {
    let Operation::ReconcileClientView(args) = operation;
    crate::application_store()
        .await
        .context("verify PostgreSQL application authority")?;
    let pg = store::postgres::PostgresDb::application()
        .await
        .context("connect to admitted PostgreSQL")?;
    reconciliation::reconcile(&pg, args.request())
        .await
        .map_err(|error| anyhow::anyhow!("{error}"))?;
    println!("Project Slack reconciliation recorded; no provider request made");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Command {
        #[command(subcommand)]
        operation: Operation,
    }

    fn argv() -> Vec<String> {
        let id = Uuid::from_u128(1).to_string();
        [
            "project-slack",
            "reconcile-client-view",
            "--operation",
            &id,
            "--project",
            &id,
            "--ownership-epoch",
            &id,
            "--actor-person",
            &id,
            "--evidence-reference",
            &id,
            "--decision",
            "verified-not-posted",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    }

    #[test]
    fn reconciliation_cli_requires_typed_evidence_actor_epoch_and_explicit_decision() {
        let parsed = Command::try_parse_from(argv()).unwrap();
        let Operation::ReconcileClientView(args) = parsed.operation;
        assert_eq!(args.request().decision, Decision::VerifiedNotPosted);
        let mut posted = argv();
        *posted.last_mut().unwrap() = "posted".into();
        let Operation::ReconcileClientView(args) =
            Command::try_parse_from(posted).unwrap().operation;
        assert_eq!(args.request().decision, Decision::Posted);
        for flag in [
            "--operation",
            "--project",
            "--ownership-epoch",
            "--actor-person",
            "--evidence-reference",
            "--decision",
        ] {
            let mut args = argv();
            let index = args.iter().position(|arg| arg == flag).unwrap();
            args.drain(index..=index + 1);
            assert!(Command::try_parse_from(args).is_err());
        }
        for (flag, value) in [
            ("--actor-person", "operator"),
            ("--evidence-reference", "private body"),
            ("--decision", "retry"),
        ] {
            let mut args = argv();
            let index = args.iter().position(|arg| arg == flag).unwrap();
            args[index + 1] = value.into();
            assert!(Command::try_parse_from(args).is_err());
        }
    }

    #[test]
    fn a_decision_is_refused_when_the_application_database_is_not_configured() {
        let parsed = Command::try_parse_from(argv()).unwrap();
        assert!(run(parsed.operation).is_err());
    }

    #[tokio::test]
    async fn a_decision_is_refused_without_the_current_active_ownership_epoch() {
        store::test_support::with_postgres(async {
            let parsed = Command::try_parse_from(argv()).unwrap();
            let error = reconcile(parsed.operation).await.unwrap_err();
            assert_eq!(
                error.to_string(),
                "Project Slack reconciliation requires the current active ownership epoch"
            );
        })
        .await;
    }

    /// A Firm administrator's decision under the current epoch is recorded once and settles the handover.
    #[tokio::test]
    async fn an_administrators_decision_under_the_current_epoch_is_recorded() {
        store::test_support::with_native_application_fixture(|db, pg| async move {
            let (firm, admin) =
                store::test_support::seed_firm_with_new_brand(&db, "synthetic-slack-firm").await;
            let project = store::test_support::seed_project_on_firm(
                &db,
                Some(firm),
                "Synthetic Slack Project",
            )
            .await
            .id;
            for sql in [
                "UPDATE project SET brand='synthetic-slack-firm' WHERE id=$1",
                "UPDATE project_slack_handover SET native_active=true,\
                 client_view_disposition='unresolved' WHERE project_id=$1",
            ] {
                sqlx::query(sql)
                    .bind(project)
                    .execute(pg.pool())
                    .await
                    .unwrap();
            }
            let epoch: Uuid = sqlx::query_scalar(
                "SELECT ownership_epoch FROM project_slack_handover WHERE project_id=$1",
            )
            .bind(project)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            let decision = Operation::ReconcileClientView(ReconcileArgs {
                operation: Uuid::now_v7(),
                project,
                ownership_epoch: epoch,
                actor_person: admin,
                evidence_reference: Uuid::now_v7(),
                decision: DecisionArg::VerifiedNotPosted,
            });
            reconcile(decision).await.unwrap();
            let disposition: String = sqlx::query_scalar(
                "SELECT client_view_disposition FROM project_slack_handover WHERE project_id=$1",
            )
            .bind(project)
            .fetch_one(pg.pool())
            .await
            .unwrap();
            assert_eq!(disposition, "not_posted");
        })
        .await;
    }
}
