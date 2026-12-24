//! `hudson ops forgejo setup|auto-merge|schedule-open`: the operator's
//! door onto the shared Forgejo governance in [`cloud::forgejo_governance`].

use anyhow::Result;
pub(in crate::devx) use cloud::forgejo_governance::Forgejo;

fn client(root: &str) -> Result<(Forgejo, tokio::runtime::Runtime)> {
    let token = cli::forgejo_release::Credential::operator(root);
    let forgejo = Forgejo::with_bearer(root, &token.read()?)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    Ok((forgejo, runtime))
}

pub(in crate::devx) fn run(
    root: &str,
    repository: &str,
    context: &str,
    dry_run: bool,
    pull_request: Option<u64>,
) -> Result<()> {
    let (forgejo, runtime) = client(root)?;
    if let Some(number) = pull_request {
        runtime.block_on(forgejo.schedule(repository, context, number))?;
        println!("Governed squash auto-merge accepted for PR {number}");
    } else {
        let drift = runtime.block_on(forgejo.reconcile(repository, context, dry_run))?;
        println!("{}", reconciliation_report(&drift, dry_run));
    }
    Ok(())
}

/// What a reconcile pass tells the operator about the controls it found drifted.
fn reconciliation_report(drift: &[String], dry_run: bool) -> String {
    let mut report = match (drift.is_empty(), dry_run) {
        (true, _) => "Readable merge controls already match".to_owned(),
        (false, true) => format!("Would reconcile: {}", drift.join(", ")),
        (false, false) => format!(
            "Reconciled and verified readable controls: {}",
            drift.join(", ")
        ),
    };
    if !dry_run {
        report += "\nManual-merge controls written off; the API cannot verify their state";
    }
    report
}

pub(in crate::devx) mod scheduler {
    use anyhow::Result;
    pub(in crate::devx) use cloud::forgejo_governance::scheduler::{
        require_no_actionable_outcomes, schedule_open, PullRequestOutcome,
    };

    pub(in crate::devx) fn run(root: &str, repository: &str, context: &str) -> Result<()> {
        let (forgejo, runtime) = super::client(root)?;
        let outcomes = runtime.block_on(schedule_open(&forgejo, repository, context))?;
        for outcome in &outcomes {
            println!("{}", serde_json::to_string(&outcome)?);
        }
        require_no_actionable_outcomes(&outcomes)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reconcile_names_its_drift_and_only_a_real_run_claims_a_write() {
        let drift = ["required checks".to_owned(), "merge style".to_owned()];
        assert_eq!(
            super::reconciliation_report(&drift, true),
            "Would reconcile: required checks, merge style"
        );
        assert_eq!(
            super::reconciliation_report(&drift, false),
            "Reconciled and verified readable controls: required checks, merge style\n\
             Manual-merge controls written off; the API cannot verify their state"
        );
        assert_eq!(
            super::reconciliation_report(&[], true),
            "Readable merge controls already match"
        );
        assert!(super::reconciliation_report(&[], false)
            .starts_with("Readable merge controls already match\nManual-merge"));
    }

    #[test]
    fn the_shared_required_context_is_what_the_gate_workflow_posts_on_a_pull_request() {
        assert_eq!(
            super::super::actions_context(super::super::GATE_WORKFLOW, "pull_request").unwrap(),
            cloud::forgejo_governance::REQUIRED_CHECK_CONTEXT
        );
    }

    /// The operator's credential comes from `git credential fill`; a `git` on
    /// `PATH` answers for the loopback origin, which serves one repository
    /// whose only open pull request is a draft.
    #[test]
    fn the_operator_door_reads_drift_skips_a_draft_and_reports_a_refused_schedule() {
        use std::os::unix::fs::PermissionsExt as _;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            let mut repository = cloud::forgejo_governance::Policy::repository();
            repository["private"] = true.into();
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/example/sample"))
                .respond_with(ResponseTemplate::new(200).set_body_json(repository))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/example/sample/branch_protections"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/example/sample/pulls"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("x-total-count", "1")
                        .set_body_json(serde_json::json!([{
                            "number": 7, "state": "open", "merged": false, "draft": true,
                            "base": {"ref": "main"}, "head": {"sha": "example-head"},
                        }])),
                )
                .mount(&server)
                .await;
            let mut governed = cloud::forgejo_governance::Policy::repository();
            governed["private"] = true.into();
            let required = cloud::forgejo_governance::Policy::new("ci").unwrap();
            let ready = serde_json::json!({
                "number": 8, "state": "open", "merged": false, "draft": false,
                "title": "Synthetic change", "base": {"ref": "main"}, "head": {"sha": "example-head"},
            });
            for (at, answer) in [
                ("", governed),
                ("/branch_protections", serde_json::json!([required.branch()])),
                ("/branch_protections/main", required.branch()),
                ("/pulls/8", ready),
                ("/pulls/8/reviews", serde_json::json!([])),
                ("/commits/example-head/status", serde_json::json!({"statuses": []})),
            ] {
                let answer = ResponseTemplate::new(200)
                    .insert_header("x-total-count", "0")
                    .set_body_json(answer);
                Mock::given(method("GET"))
                    .and(path(format!("/api/v1/repos/example/governed{at}")))
                    .respond_with(answer)
                    .mount(&server)
                    .await;
            }
            Mock::given(method("POST"))
                .and(path("/api/v1/repos/example/governed/pulls/8/merge"))
                .respond_with(ResponseTemplate::new(201))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let bin = tempfile::tempdir().unwrap();
        let git = bin.path().join("git");
        std::fs::write(&git, "#!/bin/sh\ncat\necho password=example-value\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
        let previous = crate::test_env::RestoreEnv::of(["PATH"]);
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let root = format!("{}/", server.uri());

        let drift = super::run(&root, "example/sample", "ci", true, None);
        let schedule = super::run(&root, "example/sample", "ci", true, Some(7));
        let accepted = super::run(&root, "example/governed", "ci", false, Some(8));
        let open = super::scheduler::run(&root, "example/sample", "ci");
        let unknown = super::scheduler::run(&root, "example/absent", "ci");
        drop(previous);

        drift.expect("a dry run only reads");
        assert!(schedule.is_err(), "the merge request was never accepted");
        accepted.expect("a ready pull request under the policy is scheduled");
        open.expect("a draft is skipped, not actionable");
        assert!(unknown.is_err(), "an unreadable repository is refused");
        let requests = server_runtime
            .block_on(server.received_requests())
            .unwrap_or_default();
        assert!(!requests.is_empty());
        assert!(
            requests.iter().all(|request| {
                request.method != "PATCH"
                    && request
                        .headers
                        .get("authorization")
                        .is_some_and(|value| value.as_bytes().starts_with(b"Bearer "))
            }),
            "every call carries the operator bearer and none rewrites a control"
        );
        drop(server);
        drop(server_runtime);
    }
}
