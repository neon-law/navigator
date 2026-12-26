//! `navigator firm docusign-contacts sync` — one-way sync of a Firm's
//! open-Project Persons into its `DocuSign` address book, with `--dry-run`.

use std::fmt::Write as _;
use std::process::ExitCode;

use serde_json::{json, Value};
use uuid::Uuid;

#[derive(clap::Subcommand)]
pub enum DocuSignContactsCmd {
    /// Sync active Persons on open Projects into the Firm's `DocuSign` address book.
    Sync {
        /// Firm UUID to sync.
        #[arg(long)]
        firm: Uuid,
        /// Show planned creates, updates, removals, and reviews without writing.
        #[arg(long)]
        dry_run: bool,
        /// Emit the raw JSON sync report.
        #[arg(long)]
        json: bool,
    },
}

pub async fn run(host: Option<&str>, action: DocuSignContactsCmd) -> ExitCode {
    let DocuSignContactsCmd::Sync {
        firm,
        dry_run,
        json: as_json,
    } = action;
    let result = async {
        let (base, token) = crate::remote::resolve(host)?;
        let response = crate::remote::authenticated_client_builder(&base)?
            .build()?
            .post(format!("{base}/app/api/firms/{firm}/docusign/contacts"))
            .timeout(std::time::Duration::from_secs(120))
            .bearer_auth(token)
            .json(&json!({ "dry_run": dry_run }))
            .send()
            .await?;
        let status = response.status();
        let body = response.text().await?;
        anyhow::ensure!(
            status.is_success(),
            "{}",
            crate::remote::server_error(status, &body)
        );
        let report: Value = serde_json::from_str(&body)?;
        if as_json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            print!("{}", format_report(&report));
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if let Err(error) = result {
        eprintln!("navigator firm docusign-contacts: {error:#}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Format a `DocuSign` contacts sync report for human review.
#[must_use]
pub fn format_report(report: &Value) -> String {
    let dry_run = report["dry_run"].as_bool().unwrap_or(false);
    let mode = if dry_run { "dry-run" } else { "applied" };
    let created = report["created"].as_u64().unwrap_or(0);
    let updated = report["updated"].as_u64().unwrap_or(0);
    let removed = report["removed"].as_u64().unwrap_or(0);
    let unchanged = report["unchanged"].as_u64().unwrap_or(0);
    let needs_review = report["needs_review"].as_u64().unwrap_or(0);
    let ambiguous = report["ambiguous"].as_u64().unwrap_or(0);
    let mut out = format!(
        "DocuSign contacts sync ({mode}): {created} created, {updated} updated, {removed} removed, {unchanged} unchanged, {needs_review} needs_review, {ambiguous} ambiguous\n"
    );
    if let Some(changes) = report["changes"].as_array() {
        for change in changes {
            let action = change["action"].as_str().unwrap_or("unknown");
            let person_id = change["person_id"].as_str().unwrap_or("unknown");
            let email = change["preferred_email"].as_str().unwrap_or("-");
            let name = change["name"].as_str().unwrap_or("-");
            let _ = writeln!(out, "  {action}: {person_id} ({name} <{email}>)");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn formats_dry_run_and_applied_reports() {
        let dry = json!({
            "dry_run": true,
            "created": 1,
            "updated": 0,
            "removed": 1,
            "unchanged": 2,
            "needs_review": 0,
            "ambiguous": 0,
            "changes": [
                {
                    "person_id": "00000000-0000-0000-0000-000000000001",
                    "action": "create",
                    "name": "Synthetic Signer",
                    "preferred_email": "primary@example.test"
                }
            ]
        });
        let text = format_report(&dry);
        assert!(text.contains("dry-run"));
        assert!(text.contains("1 created, 0 updated, 1 removed, 2 unchanged"));
        assert!(text.contains("create: 00000000-0000-0000-0000-000000000001 (Synthetic Signer <primary@example.test>)"));

        let live = json!({
            "dry_run": false,
            "created": 0,
            "updated": 1,
            "removed": 0,
            "unchanged": 0,
            "needs_review": 1,
            "ambiguous": 1,
            "changes": []
        });
        let live_text = format_report(&live);
        assert!(live_text.contains("applied"));
        assert!(live_text.contains("1 needs_review, 1 ambiguous"));
    }

    #[test]
    fn parses_firm_docusign_contacts_sync_cli_command() {
        #[derive(Parser)]
        struct TestCli {
            #[command(subcommand)]
            action: DocuSignContactsCmd,
        }

        let firm = Uuid::new_v4();
        let firm_str = firm.to_string();
        assert!(crate::commands::Cli::try_parse_from([
            "navigator",
            "firm",
            "docusign-contacts",
            "sync",
            "--firm",
            &firm_str,
            "--dry-run",
            "--json",
        ])
        .is_ok());

        let parsed = TestCli::try_parse_from([
            "docusign-contacts",
            "sync",
            "--firm",
            &firm_str,
            "--dry-run",
            "--json",
        ])
        .expect("parses docusign-contacts sync");
        let DocuSignContactsCmd::Sync {
            firm: parsed_firm,
            dry_run,
            json,
        } = parsed.action;
        assert_eq!(parsed_firm, firm);
        assert!(dry_run);
        assert!(json);
    }
}
