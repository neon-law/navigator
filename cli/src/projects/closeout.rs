//! `navigator project closeout reconcile` — report the open Tasks and
//! Deadlines a Project closed with and their proposed dispositions, and —
//! with `--apply` — apply them through the same receipted store path a
//! close-with-plan writes. Receipts are keyed to the closeout id, so a
//! repeated apply is a replay, not a double charge.

use crate::remote;
use std::process::ExitCode;

pub(crate) async fn reconcile(
    host: Option<&str>,
    project_code: &str,
    _dry_run: bool,
    apply: bool,
) -> ExitCode {
    let result: Result<(), anyhow::Error> = async {
        if apply {
            let report = remote::closeout_reconcile_apply(host, project_code, None).await?;
            print_report("reconciled", project_code, &report);
            return Ok(());
        }
        let report = remote::closeout_reconcile_report(host, project_code).await?;
        print_report("would reconcile (dry run)", project_code, &report);
        Ok(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project closeout reconcile: {error:#}");
            ExitCode::from(2)
        }
    }
}

fn print_report(verb: &str, code: &str, report: &serde_json::Value) {
    let status = report["project_status"].as_str().unwrap_or("unknown");
    println!("{verb} {code} (status {status}):");
    let mut any = false;
    for task in report["tasks"].as_array().into_iter().flatten() {
        any = true;
        println!(
            "  Task {} \"{}\" (state {}) — {}",
            task["id"].as_str().unwrap_or("?"),
            task["title"].as_str().unwrap_or("Task"),
            task["state"].as_str().unwrap_or("?"),
            task["proposed_decision"].as_str().unwrap_or("?"),
        );
    }
    for deadline in report["deadlines"].as_array().into_iter().flatten() {
        any = true;
        println!(
            "  Deadline {} \"{}\" (due {}) — {}",
            deadline["id"].as_str().unwrap_or("?"),
            deadline["title"].as_str().unwrap_or("Deadline"),
            deadline["due_at"].as_str().unwrap_or("?"),
            deadline["proposed_decision"].as_str().unwrap_or("?"),
        );
    }
    if !any {
        println!("  no open Tasks or Deadlines to reconcile");
    }
    if let Some(report_id) = report["closeout_id"].as_str() {
        println!("closeout {report_id}");
    }
}
