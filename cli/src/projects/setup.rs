//! `navigator project setup` — converge the existing Project setup doors.
//!
//! This is deliberately an HTTP composition. The surface, Slack, and Notion
//! operations keep their own authenticated server-side authorization and
//! provider semantics; this command only joins their per-resource outcomes
//! into one operator report. A retry therefore reuses the recorded resources
//! through the same doors instead of inventing a second provisioning path.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{anyhow, Result};
use serde::Serialize;

use crate::projects::manifest;
use crate::projects::surfaces::{self, VisibleProject};
use crate::remote::{self, IntegrationOutcome};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct ResourceOutcome {
    outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
struct ProjectSetupOutcome {
    project_code: String,
    resources: BTreeMap<String, ResourceOutcome>,
}

#[derive(Debug, Serialize)]
struct SetupReport {
    results: Vec<ProjectSetupOutcome>,
}

fn resource(outcome: impl Into<String>) -> ResourceOutcome {
    ResourceOutcome {
        outcome: outcome.into(),
        detail: None,
    }
}

fn resource_with_detail(outcome: impl Into<String>, detail: impl Into<String>) -> ResourceOutcome {
    ResourceOutcome {
        outcome: outcome.into(),
        detail: Some(detail.into()),
    }
}

fn integration_result(code: &str, result: Result<IntegrationOutcome>) -> ResourceOutcome {
    match result {
        Ok(outcome) if outcome.project_code.as_deref() == Some(code) => match outcome.detail {
            Some(detail) => resource_with_detail(outcome.outcome, detail),
            None => resource(outcome.outcome),
        },
        Ok(_) => resource("malformed_result"),
        Err(error) => resource_with_detail("request_failed", format!("{error:#}")),
    }
}

fn surface_outcome(
    status: model::project_surfaces::SurfaceStatus,
    detail: Option<String>,
) -> ResourceOutcome {
    match status {
        model::project_surfaces::SurfaceStatus::Created => resource("created"),
        model::project_surfaces::SurfaceStatus::Adopted => resource("adopted"),
        model::project_surfaces::SurfaceStatus::Reopened => resource("reopened"),
        // The detail says how a recorded resource was found: for Drive, that
        // the folder already set on the Project was adopted, not created.
        model::project_surfaces::SurfaceStatus::Present => match detail {
            Some(detail) => resource_with_detail("present", detail),
            None => resource("present"),
        },
        model::project_surfaces::SurfaceStatus::Skipped => resource_with_detail(
            "skipped",
            detail.unwrap_or_else(|| "provider is not configured".to_string()),
        ),
    }
}

fn surface_results(
    result: Result<model::project_surfaces::ProjectSurfaces>,
) -> [(String, ResourceOutcome); 2] {
    match result {
        Ok(surfaces) => [
            (
                "drive".to_string(),
                surface_outcome(surfaces.drive_status, surfaces.drive_detail),
            ),
            (
                repository_provider(surfaces.repository_url.as_deref()).to_owned(),
                surface_outcome(surfaces.repository_status, surfaces.repository_detail),
            ),
        ],
        Err(error) => {
            let detail = format!("{error:#}");
            [
                (
                    "drive".to_string(),
                    resource_with_detail("request_failed", detail.clone()),
                ),
                (
                    "repository".to_string(),
                    resource_with_detail("request_failed", detail),
                ),
            ]
        }
    }
}

fn repository_provider(url: Option<&str>) -> &'static str {
    match url {
        Some(url) if super::forge_forgejo::ForgejoForge::remote_root(url).is_ok() => "forgejo",
        _ => "repository",
    }
}

#[cfg(test)]
#[test]
fn setup_names_the_provider_returned_by_repository_reconciliation() {
    assert_eq!(
        repository_provider(Some("https://forge.example.test/firm/sample")),
        "forgejo"
    );
    assert_eq!(repository_provider(None), "repository");
}

fn succeeded(outcome: &ResourceOutcome) -> bool {
    matches!(
        outcome.outcome.as_str(),
        "created"
            | "present"
            | "adopted"
            | "unchanged"
            | "repaired"
            | "notified"
            | "read_only"
            | "synced"
            | "verified"
            | "deferred"
    )
}

fn print_report(report: &SetupReport, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::to_string(report).expect("setup report is serializable")
        );
        return;
    }
    for project in &report.results {
        for (name, outcome) in &project.resources {
            match &outcome.detail {
                Some(detail) => println!(
                    "{} {name}: {} ({detail})",
                    project.project_code, outcome.outcome
                ),
                None => println!("{} {name}: {}", project.project_code, outcome.outcome),
            }
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum WorkspaceMode {
    Finish,
    Pending,
    Deferred,
}

async fn setup_one(
    base: &str,
    token: &str,
    project: &VisibleProject,
    workspace_mode: WorkspaceMode,
) -> ProjectSetupOutcome {
    let mut resources = BTreeMap::new();
    let reconciled = surfaces::post_reconcile(base, token, project.id).await;
    let repository_attached = reconciled
        .as_ref()
        .ok()
        .and_then(|surface| surface.repository_url.as_ref())
        .is_some();
    resources.extend(surface_results(reconciled));
    match surfaces::project_team(base, token, project.id, true).await {
        Ok(Some(team)) => {
            resources.insert(
                "forgejo_project_team".into(),
                resource_with_detail("verified", team.team),
            );
        }
        Ok(None) => {}
        Err(error) => {
            resources.insert(
                "forgejo_project_team".into(),
                resource_with_detail("request_failed", format!("{error:#}")),
            );
        }
    }
    // Contacts runs after the calendar so a matter's people reach each
    // member's phone once the matter is set up.
    for (name, door) in [
        ("slack", "/app/api/integrations/slack/ensure"),
        ("calendar", "/app/api/integrations/calendar/ensure"),
        ("contacts", "/app/api/integrations/contacts/sync"),
        ("notion", "/app/api/integrations/notion/ensure"),
    ] {
        resources.insert(
            name.to_string(),
            integration_result(
                &project.code,
                remote::post_integration_door(
                    base,
                    token,
                    door,
                    serde_json::json!({ "project_code": project.code }),
                )
                .await
                .and_then(|report| one_integration_result(&report.results)),
            ),
        );
    }
    let workspace = match workspace_mode {
        WorkspaceMode::Finish if repository_attached => {
            let mut progress = super::workspace::SetupProgress::default();
            let result = super::workspace::finish_at(
                base,
                token,
                project.id,
                &project.code,
                &mut progress,
            )
            .await;
            for step in progress.verified {
                resources.insert(step.to_owned(), resource("verified"));
            }
            match (progress.checkout, result) {
                (Some(path), result) => {
                    if let Err(error) = result {
                        resources.insert(
                            "workspace_checks".to_owned(),
                            resource_with_detail("incomplete", format!("{error:#}")),
                        );
                    }
                    Some(resource_with_detail("verified", path.display().to_string()))
                }
                (None, Ok(_)) => Some(resource("read_only")),
                (None, Err(error)) => Some(resource_with_detail("incomplete", format!("{error:#}"))),
            }
        }
        WorkspaceMode::Finish => Some(resource_with_detail(
            "blocked",
            "link the source repository and rerun setup",
        )),
        WorkspaceMode::Pending if repository_attached => Some(resource_with_detail(
            "pending",
            "run navigator project setup for this Project to verify source, branch protection, mirror, and checkout",
        )),
        WorkspaceMode::Deferred if repository_attached => Some(resource_with_detail(
            "deferred",
            "run setup for this Project by code to finish its repository and checkout",
        )),
        _ => None,
    };
    if let Some(workspace) = workspace {
        resources.insert("workspace".to_owned(), workspace);
    }
    ProjectSetupOutcome {
        project_code: project.code.clone(),
        resources,
    }
}

fn one_integration_result(results: &[IntegrationOutcome]) -> Result<IntegrationOutcome> {
    match results {
        [result] => Ok(result.clone()),
        _ => Err(anyhow!(
            "integration door returned an unexpected result count"
        )),
    }
}

/// Finish opening a Project by running the same idempotent setup `navigator
/// project setup` runs, so a new Project gets its Drive folder, repository,
/// Slack channel, shared calendar, contacts, and Notion page without anyone
/// remembering a second command. It prints one line per resource and never
/// fails the open: a resource whose runtime is not configured reports that,
/// and the Project stays open. Returns whether every resource succeeded.
pub(crate) async fn after_create(
    base: &str,
    token: &str,
    id: uuid::Uuid,
    code: &str,
    workspace: WorkspaceMode,
) -> bool {
    let project = VisibleProject {
        id,
        code: code.to_string(),
        firm_id: None,
        brand: None,
        status: None,
    };
    let report = SetupReport {
        results: vec![setup_one(base, token, &project, workspace).await],
    };
    print_report(&report, false);
    let complete = report
        .results
        .iter()
        .flat_map(|project| project.resources.values())
        .all(succeeded);
    if !complete {
        println!(
            "The Project is open; setup is incomplete. Fix the lines above, then run `navigator project setup {code}`."
        );
    }
    complete
}

/// Resolve `--host` and the Project code against `navigator.yaml` in `dir`
/// before touching the network. A repository root already names both, the
/// same way `project gate` reads them, so a bare `navigator project setup`
/// run there needs neither flag. An explicit `--host` that disagrees with the
/// manifest is refused rather than guessed at — the two can only name
/// different deployments by mistake.
fn resolve_from_manifest(
    dir: &Path,
    host: Option<&str>,
    project_code: Option<&str>,
    all: bool,
) -> Result<(Option<String>, Option<String>)> {
    let found = manifest::read(dir);
    let manifest_host = found
        .as_ref()
        .and_then(|manifest| manifest::non_empty(manifest.host.as_deref()));
    let manifest_project = found
        .as_ref()
        .and_then(|manifest| manifest::non_empty(manifest.project.as_deref()));

    if let (Some(flag), Some(declared)) = (host, manifest_host.as_deref()) {
        if flag != declared {
            return Err(anyhow!(
                "--host {flag} disagrees with navigator.yaml's project.host {declared}; refusing to guess which deployment you mean"
            ));
        }
    }

    let resolved_host = host.map(str::to_string).or(manifest_host);
    let resolved_project = if all {
        project_code.map(str::to_string)
    } else {
        project_code.map(str::to_string).or(manifest_project)
    };
    Ok((resolved_host, resolved_project))
}

/// Run setup for one visible Project or every visible Project admitted by the
/// authenticated list. Each resource is attempted even if an earlier one
/// fails, so a later invocation can retry only the incomplete provider work.
pub async fn run(
    host: Option<&str>,
    project_code: Option<&str>,
    all: bool,
    json: bool,
) -> ExitCode {
    let (host, project_code) = match resolve_from_manifest(Path::new("."), host, project_code, all)
    {
        Ok(resolved) => resolved,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            return ExitCode::from(2);
        }
    };
    let host = host.as_deref();
    let project_code = project_code.as_deref();
    let (base, token) = match remote::resolve(host) {
        Ok(pair) => pair,
        Err(error) => {
            eprintln!("navigator: {error:#}");
            return ExitCode::from(2);
        }
    };
    let projects = if all {
        match surfaces::list_visible_projects(&base, &token).await {
            Ok(projects) => projects,
            Err(error) => {
                eprintln!("navigator: {error:#}");
                return ExitCode::from(2);
            }
        }
    } else {
        let Some(code) = project_code else {
            eprintln!("navigator: provide a Project code or --all");
            return ExitCode::from(2);
        };
        if !model::projects::is_valid_code(code) {
            eprintln!("navigator: invalid project code");
            return ExitCode::from(2);
        }
        match surfaces::resolve_project_id(&base, &token, code).await {
            Ok(id) => vec![VisibleProject {
                firm_id: None,
                brand: None,
                status: None,
                id,
                code: code.to_string(),
            }],
            Err(error) => {
                eprintln!("navigator: {error:#}");
                return ExitCode::from(2);
            }
        }
    };
    let mut report = SetupReport {
        results: Vec::new(),
    };
    let workspace_mode = if all {
        WorkspaceMode::Deferred
    } else {
        WorkspaceMode::Finish
    };
    for project in &projects {
        report
            .results
            .push(setup_one(&base, &token, project, workspace_mode).await);
    }
    let success = report
        .results
        .iter()
        .flat_map(|project| project.resources.values())
        .all(succeeded);
    print_report(&report, json);
    if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(1)
    }
}

#[cfg(test)]
mod tests {
    use super::{resolve_from_manifest, resource, succeeded, surface_results};
    use store::project_surfaces::{ProjectSurfaces, SurfaceStatus};

    fn manifest_dir(contents: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("navigator.yaml"), contents).unwrap();
        dir
    }

    #[test]
    fn no_flags_resolves_host_and_code_from_the_manifest() {
        let dir = manifest_dir("project:\n  host: www.neonlaw.com\n  name: acme\n");
        let (host, code) = resolve_from_manifest(dir.path(), None, None, false).unwrap();
        assert_eq!(host.as_deref(), Some("www.neonlaw.com"));
        assert_eq!(code.as_deref(), Some("acme"));
    }

    #[test]
    fn an_explicit_flag_overrides_a_manifest_with_no_conflict() {
        let dir = manifest_dir("project:\n  host: www.neonlaw.com\n  name: acme\n");
        let (host, code) =
            resolve_from_manifest(dir.path(), None, Some("other-code"), false).unwrap();
        assert_eq!(host.as_deref(), Some("www.neonlaw.com"));
        assert_eq!(code.as_deref(), Some("other-code"));
    }

    #[test]
    fn a_conflicting_host_flag_is_refused_rather_than_guessed() {
        let dir = manifest_dir("project:\n  host: www.neonlaw.com\n  name: acme\n");
        let error =
            resolve_from_manifest(dir.path(), Some("www.guiebshook.com"), None, false).unwrap_err();
        assert!(error.to_string().contains("disagrees"));
    }

    #[test]
    fn all_ignores_the_manifest_project_code() {
        let dir = manifest_dir("project:\n  host: www.neonlaw.com\n  name: acme\n");
        let (host, code) = resolve_from_manifest(dir.path(), None, None, true).unwrap();
        assert_eq!(host.as_deref(), Some("www.neonlaw.com"));
        assert_eq!(code, None);
    }

    #[test]
    fn no_manifest_resolves_to_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (host, code) = resolve_from_manifest(dir.path(), None, None, false).unwrap();
        assert_eq!(host, None);
        assert_eq!(code, None);
    }

    #[test]
    fn skipped_existing_surfaces_are_required_setup_failures() {
        let outcomes = surface_results(Ok(ProjectSurfaces {
            code: "acme".to_string(),
            documents_prefix: "projects/acme/documents".to_string(),
            drive_folder_id: None,
            drive_status: SurfaceStatus::Skipped,
            drive_detail: Some("Drive provider is not configured".to_string()),
            repository_url: Some("https://forge.example/acme".to_string()),
            repository_status: SurfaceStatus::Present,
            repository_detail: None,
        }));
        assert_eq!(outcomes[0].1.outcome, "skipped");
        assert_eq!(
            outcomes[0].1.detail.as_deref(),
            Some("Drive provider is not configured")
        );
        assert_eq!(outcomes[1].1.outcome, "present");
        assert!(!succeeded(&outcomes[0].1));
        assert!(succeeded(&outcomes[1].1));
    }

    /// A folder set with `--drive-folder` before setup is reported as adopted
    /// in place, never as created, and setup counts it as converged.
    #[test]
    fn a_folder_already_set_is_reported_as_adopted_not_created() {
        let outcomes = surface_results(Ok(ProjectSurfaces {
            code: "acme".to_string(),
            documents_prefix: "projects/acme/documents".to_string(),
            drive_folder_id: Some("1SyntheticFolderId".to_string()),
            drive_status: SurfaceStatus::Present,
            drive_detail: Some(store::project_surfaces::DRIVE_FOLDER_ALREADY_SET.to_string()),
            repository_url: None,
            repository_status: SurfaceStatus::Skipped,
            repository_detail: Some("repository provider is not configured".to_string()),
        }));
        assert_eq!(outcomes[0].1.outcome, "present");
        assert_eq!(
            outcomes[0].1.detail.as_deref(),
            Some(store::project_surfaces::DRIVE_FOLDER_ALREADY_SET)
        );
        assert!(succeeded(&outcomes[0].1));
    }

    #[test]
    fn unknown_provider_outcomes_fail_closed() {
        assert!(!succeeded(&resource("provider_unknown")));
    }

    fn outcome(code: Option<&str>, detail: Option<&str>) -> crate::remote::IntegrationOutcome {
        crate::remote::IntegrationOutcome {
            project_code: code.map(str::to_owned),
            outcome: "created".into(),
            detail: detail.map(str::to_owned),
        }
    }

    #[test]
    fn an_integration_result_counts_only_for_its_own_project() {
        use super::{integration_result, one_integration_result};
        let plain = integration_result("acme", Ok(outcome(Some("acme"), None)));
        assert_eq!((plain.outcome.as_str(), plain.detail), ("created", None));
        let detailed = integration_result("acme", Ok(outcome(Some("acme"), Some("channel #acme"))));
        assert_eq!(detailed.detail.as_deref(), Some("channel #acme"));
        assert_eq!(
            integration_result("acme", Ok(outcome(Some("other"), None))).outcome,
            "malformed_result"
        );
        let failed = integration_result("acme", Err(anyhow::anyhow!("door closed")));
        assert_eq!(failed.outcome, "request_failed");
        assert_eq!(failed.detail.as_deref(), Some("door closed"));

        let one = [outcome(Some("acme"), None)];
        assert_eq!(one_integration_result(&one).unwrap().outcome, "created");
        assert!(one_integration_result(&[]).is_err());
        assert!(one_integration_result(&[one[0].clone(), one[0].clone()]).is_err());
    }

    #[test]
    fn surfaces_report_each_status_and_a_failed_read_fails_both() {
        let outcomes = surface_results(Ok(ProjectSurfaces {
            code: "acme".to_string(),
            documents_prefix: "projects/acme/documents".to_string(),
            drive_folder_id: None,
            drive_status: SurfaceStatus::Adopted,
            drive_detail: None,
            repository_url: Some("not a url".to_string()),
            repository_status: SurfaceStatus::Reopened,
            repository_detail: None,
        }));
        assert_eq!(outcomes[0].1.outcome, "adopted");
        assert_eq!(outcomes[1].0, "repository");
        assert_eq!(outcomes[1].1.outcome, "reopened");
        let created = super::surface_outcome(SurfaceStatus::Created, None);
        assert_eq!(created.outcome, "created");
        let present = super::surface_outcome(SurfaceStatus::Present, None);
        assert_eq!(present, resource("present"));
        let skipped = super::surface_outcome(SurfaceStatus::Skipped, None);
        assert_eq!(
            skipped.detail.as_deref(),
            Some("provider is not configured")
        );
        let failed = surface_results(Err(anyhow::anyhow!("surfaces unavailable")));
        assert!(failed.iter().all(|(_, row)| row.outcome == "request_failed"
            && row.detail.as_deref() == Some("surfaces unavailable")));
    }

    /// A verified Forgejo team and a refused team read each become the
    /// `forgejo_project_team` resource; neither alone completes setup.
    #[tokio::test]
    async fn the_forgejo_team_read_is_reported_as_verified_or_failed() {
        for (status, body) in [
            (
                200,
                serde_json::json!({"team": "sample-team", "missing_member": false}),
            ),
            (400, serde_json::json!({"error": "refused"})),
        ] {
            let server = wiremock::MockServer::start().await;
            let id = uuid::Uuid::now_v7();
            crate::projects::test_login::answer(
                &server,
                "POST",
                &format!("/app/api/project-forgejo-team/{id}"),
                status,
                body,
            )
            .await;
            assert!(
                !super::after_create(
                    &server.uri(),
                    "fixture-token",
                    id,
                    "sample-matter",
                    super::WorkspaceMode::Deferred,
                )
                .await
            );
        }
    }

    #[tokio::test]
    async fn setup_refuses_a_missing_invalid_or_unknown_project_before_any_provider_work() {
        use std::process::ExitCode;
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([])).await;
        let host = server.uri();
        for code in [None, Some("Not A Code"), Some("unknown-matter")] {
            assert_eq!(
                super::run(Some(&host), code, false, false).await,
                ExitCode::from(2),
                "{code:?}"
            );
        }
        assert_eq!(
            super::run(Some("http://127.0.0.1:9"), Some("acme"), false, true).await,
            ExitCode::from(2)
        );
    }

    /// Opening a Project whose repository is attached leaves the checkout for
    /// the follow-up setup run and says so.
    #[tokio::test]
    async fn a_new_project_with_a_repository_reports_its_checkout_as_pending() {
        let server = wiremock::MockServer::start().await;
        let id = uuid::Uuid::now_v7();
        let surfaces = ProjectSurfaces {
            code: "sample-matter".to_string(),
            documents_prefix: "projects/sample-matter/documents".to_string(),
            drive_folder_id: None,
            drive_status: SurfaceStatus::Created,
            drive_detail: None,
            repository_url: Some("https://forge.example.test/firm/sample-matter".to_string()),
            repository_status: SurfaceStatus::Created,
            repository_detail: None,
        };
        crate::projects::test_login::answer(
            &server,
            "POST",
            &format!("/app/api/project-surfaces/{id}"),
            200,
            serde_json::to_value(surfaces).unwrap(),
        )
        .await;
        let project = super::VisibleProject {
            id,
            code: "sample-matter".to_string(),
            firm_id: None,
            brand: None,
            status: None,
        };
        let outcome = super::setup_one(
            &server.uri(),
            "fixture-token",
            &project,
            super::WorkspaceMode::Pending,
        )
        .await;
        assert_eq!(outcome.resources["forgejo"].outcome, "created");
        let workspace = &outcome.resources["workspace"];
        assert_eq!(workspace.outcome, "pending");
        assert!(!succeeded(workspace));
    }

    #[tokio::test]
    async fn setup_for_every_project_stops_when_the_project_list_is_refused() {
        use std::process::ExitCode;
        let server = wiremock::MockServer::start().await;
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        crate::projects::test_login::answer(
            &server,
            "GET",
            "/app/api/projects",
            500,
            serde_json::json!({"error": "unavailable"}),
        )
        .await;
        let host = server.uri();
        assert_eq!(
            super::run(Some(&host), None, true, true).await,
            ExitCode::from(2)
        );
        let posts = server.received_requests().await.unwrap();
        assert!(posts.iter().all(|request| request.method.as_str() == "GET"));
    }

    /// Answer every setup door for `id`, with a linked repository.
    async fn ready_doors(server: &wiremock::MockServer, id: uuid::Uuid, code: &str) {
        let answer = crate::projects::test_login::answer;
        answer(
            server,
            "POST",
            &format!("/app/api/project-surfaces/{id}"),
            200,
            serde_json::json!({
                "code": code, "documents_prefix": "projects/sample/documents",
                "drive_folder_id": "drive-1", "drive_status": "created",
                "repository_url": "https://forge.example.test/firm/sample-matter",
                "repository_status": "present",
            }),
        )
        .await;
        let done = serde_json::json!({"results": [{"project_code": code, "outcome": "synced"}]});
        for door in [
            "slack/ensure",
            "calendar/ensure",
            "contacts/sync",
            "notion/ensure",
        ] {
            let route = format!("/app/api/integrations/{door}");
            answer(server, "POST", &route, 200, done.clone()).await;
        }
    }

    fn live_project(code: &str, status: &str) -> serde_json::Value {
        serde_json::json!({
            "code": code, "status": status, "firm_id": null, "brand": "neon",
            "repository_remotes": { "origin": null, "github": null, "forgejo": null,
                "forgejo_status": "verified" },
        })
    }

    /// A closed Project keeps its checkout read-only and setup succeeds; an open
    /// one whose source is not linked is reported incomplete.
    #[tokio::test]
    async fn setup_reports_the_checkout_of_closed_and_unlinked_projects() {
        use std::process::ExitCode;
        let (closed, open) = (uuid::Uuid::now_v7(), uuid::Uuid::now_v7());
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": closed, "code": "closed-matter"}, {"id": open, "code": "sample-matter"},
        ]))
        .await;
        let host = server.uri();
        for (id, code, status) in [
            (closed, "closed-matter", "closed"),
            (open, "sample-matter", "open"),
        ] {
            ready_doors(&server, id, code).await;
            crate::projects::test_login::answer(
                &server,
                "GET",
                &format!("/app/api/projects/{id}"),
                200,
                live_project(code, status),
            )
            .await;
        }
        // The doors name the first Project, so only that Project's rows match.
        for json in [false, true] {
            assert_eq!(
                super::run(Some(&host), Some("closed-matter"), false, json).await,
                ExitCode::SUCCESS
            );
        }
        assert_eq!(
            super::run(Some(&host), Some("sample-matter"), false, false).await,
            ExitCode::from(1)
        );
        // Every visible Project at once defers its checkout to the workspace sync.
        assert_eq!(
            super::run(Some(&host), None, true, false).await,
            ExitCode::from(1)
        );
        for (mode, code) in [
            (super::WorkspaceMode::Pending, "closed-matter"),
            (super::WorkspaceMode::Deferred, "closed-matter"),
        ] {
            let complete = super::after_create(&host, "test-token", closed, code, mode).await;
            assert_eq!(complete, matches!(mode, super::WorkspaceMode::Deferred));
        }
    }

    fn sample_project(id: uuid::Uuid) -> super::VisibleProject {
        super::VisibleProject {
            id,
            code: "sample-matter".to_string(),
            firm_id: None,
            brand: None,
            status: None,
        }
    }

    /// Without a linked repository there is nothing to check out.
    #[tokio::test]
    async fn setup_without_a_repository_blocks_its_checkout() {
        let id = uuid::Uuid::now_v7();
        let server = wiremock::MockServer::start().await;
        crate::projects::test_login::answer(
            &server,
            "POST",
            &format!("/app/api/project-surfaces/{id}"),
            200,
            serde_json::json!({
                "code": "sample-matter", "documents_prefix": "projects/sample/documents",
                "drive_folder_id": "drive-1", "drive_status": "created",
                "repository_url": null, "repository_status": "skipped",
            }),
        )
        .await;
        let project = sample_project(id);
        let mode = super::WorkspaceMode::Finish;
        let outcome = super::setup_one(&server.uri(), "fixture-token", &project, mode).await;
        let workspace = &outcome.resources["workspace"];
        assert_eq!(workspace.outcome, "blocked");
        assert_eq!(
            workspace.detail.as_deref(),
            Some("link the source repository and rerun setup")
        );
    }

    /// Setup reports each proof it reached before the checkout stopped it.
    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn setup_reports_the_source_it_verified_before_the_checkout_stops() {
        use crate::projects::{test_forge, test_login};
        use wiremock::{matchers, Mock, ResponseTemplate};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::setup_reports_the_source_it_verified_before_the_checkout_stops"
        )) {
            return;
        }
        let id = uuid::Uuid::now_v7();
        let (server, _login) = test_login::site(serde_json::json!([
            {"id": id, "code": "sample-matter", "status": "open"}
        ]))
        .await;
        ready_doors(&server, id, "sample-matter").await;
        let forge = test_forge::TestForge::start("firm/sample-matter").await;
        forge.cache_credential();
        test_forge::bind(&server, id, "sample-matter", &forge.remote()).await;
        let manifest = format!(
            "version: {}\nproject:\n  host: {}\n  name: sample-matter\n",
            crate::cli_version(),
            server.uri()
        );
        let project = sample_project(id);
        let host = server.uri();
        let stopped = || async {
            let mode = super::WorkspaceMode::Finish;
            let outcome = super::setup_one(&host, "test-token", &project, mode).await;
            outcome.resources["workspace"].detail.clone().unwrap()
        };
        let empty = tempfile::tempdir().unwrap();
        let in_workspace = |root: &std::path::Path| {
            crate::test_paths::Override::new(&crate::test_paths::WORKSPACE, root.into())
        };
        let nowhere = in_workspace(empty.path());
        let detail = stopped().await;
        drop(nowhere);
        assert!(detail.contains("repository has no main"), "{detail}");
        let checkout = forge.checkout("sample-matter", &[("navigator.yaml", &manifest)]);
        let _root = in_workspace(checkout.parent().unwrap());
        std::env::set_var("NAVIGATOR_FORGEJO_ROOT_URL", "https://other.example.test");
        let detail = stopped().await;
        assert!(detail.contains("Forgejo primary"), "{detail}");
        std::env::remove_var("NAVIGATOR_FORGEJO_ROOT_URL");
        let _jj = test_login::jj_stand_in();
        let mode = super::WorkspaceMode::Finish;
        let outcome = super::setup_one(&server.uri(), "test-token", &project, mode).await;
        assert_eq!(outcome.resources["source"].outcome, "verified");
        let workspace = &outcome.resources["workspace"];
        assert_eq!(workspace.outcome, "incomplete");
        let detail = workspace.detail.as_deref().unwrap();
        assert!(detail.contains("no repository URL is visible"), "{detail}");

        // Once the inventory names the source, the checkout is reported beside
        // the handles its manifest still has to record.
        // Git reaches the loopback forge under the transport a source needs.
        let origin = "ssh://git@127.0.0.1/firm/sample-matter.git";
        std::env::set_var("NAVIGATOR_FORGEJO_ROOT_URL", forge.server.uri());
        let git = |args: &[&str]| crate::projects::lifecycle::git_text(&checkout, args).unwrap();
        let rewrite = format!("url.{}.insteadOf", forge.remote());
        git(&["config", "--global", &rewrite, origin]);
        git(&["config", "remote.origin.url", origin]);
        let listed = serde_json::json!([{
            "id": id, "code": "sample-matter", "status": "open", "repository_url": origin
        }]);
        let record = serde_json::json!({
            "code": "sample-matter", "status": "open", "firm_id": null, "brand": "neon",
            "repository_remotes": {"origin": origin},
        });
        let project_route = format!("/app/api/projects/{id}");
        for (route, body) in [("/app/api/projects", listed), (&project_route, record)] {
            Mock::given(matchers::method("GET"))
                .and(matchers::path(route))
                .respond_with(ResponseTemplate::new(200).set_body_json(body))
                .with_priority(1)
                .mount(&server)
                .await;
        }
        let handles = serde_json::json!({
            "code": "sample-matter", "repository_url": origin,
            "lawyer_dri": ["lawyer@example.test"], "client_dri": ["client@example.com"],
            "private_slack_channel": null, "private_notion_page": null,
            "calendar_id": null, "legal_plan": null, "dangling_dri_person_ids": [],
        });
        let surfaces = format!("/app/api/project-surfaces/{id}");
        test_login::answer(&server, "GET", &surfaces, 200, handles).await;
        let mode = super::WorkspaceMode::Finish;
        let outcome = super::setup_one(&host, "test-token", &project, mode).await;
        let path = checkout.display().to_string();
        assert_eq!(outcome.resources["workspace"].detail, Some(path));
        assert_eq!(outcome.resources["workspace"].outcome, "verified");
        let checks = &outcome.resources["workspace_checks"];
        assert_eq!(checks.outcome, "incomplete");
        let detail = checks.detail.as_deref().unwrap();
        assert!(detail.contains("project set --from-live"), "{detail}");

        // A main that records them finishes once its own Actions run passes.
        let recorded = format!(
            "{manifest}  lawyer_dri: lawyer@example.test\n  client_dri: client@example.com\n  \
             private_slack_channel: not provisioned\n  private_notion_page: not provisioned\n"
        );
        std::fs::write(checkout.join("navigator.yaml"), recorded).unwrap();
        git(&["commit", "--quiet", "-am", "Record the live handles"]);
        git(&["push", "--quiet", &forge.remote(), "main"]);
        for (deployment, reported) in [("success", None), ("failure", Some("unsuccessful"))] {
            forge.state.lock().unwrap().deployment = deployment;
            let mode = super::WorkspaceMode::Finish;
            let outcome = super::setup_one(&host, "test-token", &project, mode).await;
            assert_eq!(outcome.resources["workspace"].outcome, "verified");
            let checks = outcome.resources.get("workspace_checks");
            let detail = checks.and_then(|checks| checks.detail.as_deref());
            assert_eq!(detail.is_some(), reported.is_some(), "{detail:?}");
            assert!(reported.is_none_or(|words| detail.unwrap().contains(words)));
        }
    }

    #[tokio::test]
    async fn setup_refuses_a_host_that_disagrees_with_the_checkout() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::setup_refuses_a_host_that_disagrees_with_the_checkout"
        )) {
            return;
        }
        let dir = manifest_dir("project:\n  host: navigator.example.test\n  name: acme\n");
        std::env::set_current_dir(dir.path()).unwrap();
        assert_eq!(
            super::run(Some("other.example.test"), None, false, false).await,
            std::process::ExitCode::from(2)
        );
        // The declared host resolves, and has no stored session.
        let _login = crate::projects::test_login::signed_in("http://127.0.0.1:1").await;
        assert_eq!(
            super::run(Some("navigator.example.test"), None, false, false).await,
            std::process::ExitCode::from(2)
        );
    }
}
