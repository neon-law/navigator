//! Resolve overdue Deadlines across the caller's participating Projects, and
//! complete a court-filing Deadline early with the accepted filing that
//! satisfied it.

use std::{collections::HashSet, path::Path, process::ExitCode};

use anyhow::{anyhow, ensure, Context, Result};
use chrono::{DateTime, FixedOffset, NaiveDate, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

use super::{deadline_brief, manifest, remote, Deadline, Project};

const SHORT_ID_LEN: usize = 12;

pub(super) fn short_id(id: Uuid) -> String {
    let id = id.simple().to_string();
    id[id.len() - SHORT_ID_LEN..].to_owned()
}

#[derive(Clone, Copy)]
pub(crate) enum Action<'a> {
    /// Complete; naming an accepted e-filing lets a filing Deadline close before it is due.
    Complete(Option<&'a str>),
    Cancel,
    Defer(DeferTarget),
}

#[derive(Clone, Copy, Debug)]
pub enum DeferTarget {
    On(NaiveDate),
    After(u64),
}

impl std::str::FromStr for DeferTarget {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        if let Ok(date) = value.parse() {
            return Ok(Self::On(date));
        }
        value
            .strip_prefix('+')
            .and_then(|days| days.strip_suffix('d'))
            .and_then(|days| days.parse::<u64>().ok())
            .filter(|days| *days > 0)
            .map(Self::After)
            .ok_or_else(|| "use YYYY-MM-DD or a positive relative date such as +3d".into())
    }
}

impl DeferTarget {
    fn preview(self, expected: &str) -> Value {
        let mut request = json!({"action":"defer", "expected_due_at":expected, "preview":true});
        match self {
            Self::On(date) => request["target_due_on"] = json!(date),
            Self::After(days) => request["relative_days"] = json!(days),
        }
        request
    }
}

#[derive(serde::Deserialize)]
struct DeferralPlan {
    target_due_on: NaiveDate,
    target_due_at: DateTime<FixedOffset>,
    already_applied: bool,
    requires_court_review: bool,
    confirmation_needed: bool,
}

fn triage_url(base: &str, project: &Project, row: &Deadline) -> String {
    format!(
        "{base}/app/api/projects/{}/deadlines/{}/triage",
        project.id, row.id
    )
}

impl Action<'_> {
    const fn verb(self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Cancel => "cancel",
            Self::Defer(_) => "defer",
        }
    }

    const fn target(self) -> &'static str {
        match self {
            Self::Complete(_) => "complete",
            Self::Cancel => "cancelled",
            Self::Defer(_) => "open",
        }
    }
}

pub(crate) async fn run(
    host: Option<&str>,
    project: Option<&str>,
    ids: &[String],
    dry_run: bool,
    confirmed: bool,
    action: Action<'_>,
) -> ExitCode {
    let local = manifest::read(Path::new("."));
    if let [id] = ids {
        if let Ok(id) = id.parse::<Uuid>() {
            if !dry_run
                && !confirmed
                && (project.is_some() || local.as_ref().is_some_and(|row| row.project.is_some()))
            {
                match action {
                    Action::Complete(None) => return super::complete(host, project, id).await,
                    Action::Cancel => return super::cancel(host, project, id).await,
                    Action::Complete(Some(_)) | Action::Defer(_) => {}
                }
            }
        }
    }
    let host = host.or_else(|| local.as_ref().and_then(|row| row.host.as_deref()));
    match apply(host, project, ids, dry_run, confirmed, action).await {
        Ok(report) => {
            println!("{report}");
            crate::commands::passed(report["complete"] == true)
        }
        Err(error) => {
            eprintln!("navigator project deadline: {error:#}");
            ExitCode::FAILURE
        }
    }
}

struct Planned<'a> {
    project: &'a Project,
    row: &'a Deadline,
    already: bool,
    confirmation_needed: bool,
    deferral: Option<DeferralPlan>,
}

async fn apply(
    host: Option<&str>,
    project: Option<&str>,
    ids: &[String],
    dry_run: bool,
    confirmed: bool,
    action: Action<'_>,
) -> Result<Value> {
    let (base, token) = remote::resolve(host)?;
    let client = remote::authenticated_client_builder(&base)?.build()?;
    let batch: deadline_brief::DeadlineBatch = deadline_brief::list(
        &client,
        format!("{base}{}?scope=participating&include_deadlines=true&status=open&status=complete&status=cancelled",
            deadline_brief::INVENTORY_PATH),
        &token,
    ).await.context("read the participating Deadline inventory")?;
    ensure!(
        batch.confirms_participation_scope(),
        "the site did not confirm participation-wide Deadline coverage"
    );
    let groups = deadline_brief::partition_batch(batch)?;
    let now = Utc::now();
    let mut seen = HashSet::new();
    let mut planned = Vec::new();
    for input in ids {
        let (project, row) = resolve(&groups, project, input)?;
        if !seen.insert(row.id) {
            continue;
        }
        let deferral = if let Action::Defer(target) = action {
            let request = client
                .post(triage_url(&base, project, row))
                .bearer_auth(&token)
                .json(&target.preview(&row.due_at));
            let plan: DeferralPlan =
                serde_json::from_value(super::call(request, "preview deferral").await?)
                    .context("read the deferral preview")?;
            Some(plan)
        } else {
            None
        };
        let already = deferral
            .as_ref()
            .map_or(row.status == action.target(), |plan| plan.already_applied);
        let filed = matches!(action, Action::Complete(Some(_)));
        ensure!(
            already
                || (row.status == "open"
                    && (filed || deadline_brief::due_utc(row).is_some_and(|due| due < now))),
            "Deadline {} is not open and overdue; complete a filing Deadline early with --filing",
            short_id(row.id),
        );
        let confirmation_needed = deferral.as_ref().map_or_else(
            || {
                !already
                    && matches!(
                        row.authority_kind.as_str(),
                        "court_order" | "court_setting" | "contract"
                    )
            },
            |plan| plan.confirmation_needed,
        );
        ensure!(
            dry_run || confirmed || !confirmation_needed,
            "Deadline {} requires --confirm; use --dry-run to review the complete plan",
            short_id(row.id),
        );
        planned.push(Planned {
            project,
            row,
            already,
            confirmation_needed,
            deferral,
        });
    }

    let mut results = Vec::new();
    for plan in planned {
        results.push(apply_plan(&client, &base, &token, plan, dry_run, confirmed, action).await);
    }
    Ok(
        json!({"dry_run": dry_run, "complete": results.iter().all(|row| row["outcome"] != "failed"), "results": results}),
    )
}

async fn apply_plan(
    client: &reqwest::Client,
    base: &str,
    token: &str,
    plan: Planned<'_>,
    dry_run: bool,
    confirmed: bool,
    action: Action<'_>,
) -> Value {
    let Planned {
        project,
        row,
        already,
        confirmation_needed,
        deferral,
    } = plan;
    let mut result = json!({"id": row.id, "short_id": short_id(row.id), "project_code": project.code,
        "title": row.title, "authority_kind": row.authority_kind, "due_at": row.due_at,
        "current_status": row.status, "target_status": action.target(),
        "confirmation_needed": confirmation_needed && !confirmed});
    if let Some(plan) = &deferral {
        result["target_due_on"] = json!(plan.target_due_on);
        result["target_due_at"] = json!(plan.target_due_at);
        result["requires_court_review"] = json!(plan.requires_court_review);
    }
    result["outcome"] = if already {
        json!("already_applied")
    } else if dry_run {
        json!("planned")
    } else {
        let mut body = json!({"action": action.verb(), "confirmed": confirmed});
        if let Action::Complete(Some(filing)) = action {
            body["filing"] = json!(filing);
        }
        if let Some(plan) = &deferral {
            body["expected_due_at"] = json!(row.due_at);
            body["target_due_on"] = json!(plan.target_due_on);
        }
        let request = client
            .post(triage_url(base, project, row))
            .bearer_auth(token)
            .json(&body);
        match super::call(request, action.verb()).await {
            Ok(saved)
                if saved["id"] == json!(row.id)
                    && saved["status"] == action.target()
                    && deferral.as_ref().is_none_or(|plan| {
                        saved["due_at"]
                            .as_str()
                            .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
                            == Some(plan.target_due_at)
                    }) =>
            {
                result["deadline"] = saved;
                json!("applied")
            }
            Ok(_) => {
                result["error"] =
                    json!("the response did not verify the requested Deadline change");
                json!("failed")
            }
            Err(error) => {
                result["error"] = json!(format!("{error:#}"));
                json!("failed")
            }
        }
    };
    result
}

fn resolve<'a>(
    groups: &'a [(Project, Vec<Deadline>)],
    project: Option<&str>,
    input: &str,
) -> Result<(&'a Project, &'a Deadline)> {
    let full = input.parse::<Uuid>().ok();
    ensure!(
        full.is_some()
            || (input.len() == SHORT_ID_LEN && input.bytes().all(|b| b.is_ascii_hexdigit())),
        "use a full Deadline UUID or a {SHORT_ID_LEN}-digit ID from deadline list"
    );
    let prefix = input.to_ascii_lowercase();
    let mut candidates = groups
        .iter()
        .filter(|(row, _)| project.is_none_or(|code| row.code == code))
        .flat_map(|(project, rows)| rows.iter().map(move |row| (project, row)))
        .filter(|(_, row)| full.map_or_else(|| short_id(row.id) == prefix, |id| row.id == id));
    let row = candidates
        .next()
        .ok_or_else(|| anyhow!("no visible Deadline matches `{input}`"))?;
    ensure!(
        candidates.next().is_none(),
        "ambiguous Deadline ID `{input}`; use the full UUID"
    );
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferral_preview_sends_the_target_without_local_time_zone_conversions() {
        let start = "2030-12-31T16:00:00-05:00";
        let relative = "+2d".parse::<DeferTarget>().unwrap();
        assert_eq!(relative.preview(start)["relative_days"], 2);
        let absolute = "2031-02-01".parse::<DeferTarget>().unwrap();
        assert_eq!(absolute.preview(start)["target_due_on"], "2031-02-01");
        assert!("+0d".parse::<DeferTarget>().is_err());
        assert!("-2d".parse::<DeferTarget>().is_err());
    }

    fn row(project: Uuid, due_at: &str, status: &str, authority_kind: &str) -> Value {
        json!({"id": Uuid::new_v4(), "project_id": project, "due_at": due_at,
            "status": status, "title": "Synthetic deadline", "authority_kind": authority_kind})
    }

    async fn inventory(
        rows: &[Value],
    ) -> (
        wiremock::MockServer,
        crate::projects::test_login::Login,
        Uuid,
    ) {
        let project = rows[0]["project_id"]
            .as_str()
            .unwrap()
            .parse::<Uuid>()
            .unwrap();
        let server = wiremock::MockServer::start().await;
        let body = json!({
            "scope": "participating",
            "projects": [{"id": project, "code": "synthetic-matter", "name": "Synthetic", "status": "open"}],
            "project_scheduling_policies": {project.to_string(): model::project_deadlines::SchedulingPolicy::default()},
            "deadlines": rows,
        });
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(deadline_brief::INVENTORY_PATH))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        let login = crate::projects::test_login::signed_in(&server.uri()).await;
        (server, login, project)
    }

    async fn on_triage(
        server: &wiremock::MockServer,
        project: Uuid,
        row: &Value,
        matcher: Value,
        reply: Value,
    ) {
        use wiremock::matchers::{body_partial_json, method, path};
        let route = format!(
            "/app/api/projects/{project}/deadlines/{}/triage",
            row["id"].as_str().unwrap()
        );
        wiremock::Mock::given(method("POST"))
            .and(path(route))
            .and(body_partial_json(matcher))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(reply))
            .mount(server)
            .await;
    }

    fn id_of(row: &Value) -> String {
        row["id"].as_str().unwrap().to_owned()
    }

    fn short_of(row: &Value) -> String {
        short_id(id_of(row).parse().unwrap())
    }

    #[tokio::test]
    async fn completing_overdue_deadlines_applies_once_and_verifies_the_saved_row() {
        let project = Uuid::new_v4();
        let past = "2020-01-02T17:00:00Z";
        let statute = row(project, past, "open", "statute");
        let order = row(project, past, "open", "court_order");
        let done = row(project, past, "complete", "statute");
        let rows = [statute.clone(), order.clone(), done.clone()];
        let (server, _login, project) = inventory(&rows).await;
        let host = server.uri();
        on_triage(
            &server,
            project,
            &statute,
            json!({"action": "complete"}),
            json!({"id": statute["id"], "status": "complete"}),
        )
        .await;
        on_triage(
            &server,
            project,
            &order,
            json!({"action": "complete"}),
            json!({"id": order["id"], "status": "open"}),
        )
        .await;

        // A short ID and the full UUID of the same row apply it once.
        let ids = [short_of(&statute), id_of(&statute), id_of(&done)];
        let report = apply(
            Some(&host),
            None,
            &ids,
            false,
            false,
            Action::Complete(None),
        )
        .await
        .unwrap();
        assert_eq!(report["complete"], true);
        let results = report["results"].as_array().unwrap();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0]["outcome"], "applied");
        assert_eq!(results[0]["deadline"]["status"], "complete");
        assert_eq!(results[1]["outcome"], "already_applied");

        // A court order needs --confirm, a dry run plans it, and an
        // unverified response fails the batch.
        let order_id = [id_of(&order)];
        let error = apply(
            Some(&host),
            None,
            &order_id,
            false,
            false,
            Action::Complete(None),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("requires --confirm"));
        let planned = apply(
            Some(&host),
            None,
            &order_id,
            true,
            false,
            Action::Complete(None),
        )
        .await
        .unwrap();
        assert_eq!(planned["results"][0]["outcome"], "planned");
        assert_eq!(planned["results"][0]["confirmation_needed"], true);
        let failed = apply(
            Some(&host),
            None,
            &order_id,
            false,
            true,
            Action::Complete(None),
        )
        .await
        .unwrap();
        assert_eq!(failed["complete"], false);
        assert_eq!(failed["results"][0]["outcome"], "failed");
        assert!(failed["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("did not verify"));
    }

    #[tokio::test]
    async fn a_deadline_not_yet_due_completes_only_with_a_filing() {
        let project = Uuid::new_v4();
        let future = row(project, "2999-01-02T17:00:00Z", "open", "statute");
        let done = row(project, "2020-01-02T17:00:00Z", "complete", "statute");
        let (server, _login, _) = inventory(&[future.clone(), done.clone()]).await;
        let host = server.uri();
        // No triage route answers, so the filing completion is a failed row.
        let future_id = [id_of(&future)];
        let error = apply(
            Some(&host),
            None,
            &future_id,
            false,
            false,
            Action::Complete(None),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("is not open and overdue"));
        let refused = apply(
            Some(&host),
            None,
            &future_id,
            false,
            false,
            Action::Complete(Some("TX-1")),
        )
        .await
        .unwrap();
        assert_eq!(refused["results"][0]["outcome"], "failed");
        assert_eq!(
            run(
                Some(&host),
                None,
                &future_id,
                false,
                false,
                Action::Complete(Some("TX-1"))
            )
            .await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run(
                Some(&host),
                None,
                &[id_of(&done)],
                true,
                false,
                Action::Complete(None)
            )
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn a_deferral_previews_then_moves_the_deadline_to_the_planned_time() {
        let project = Uuid::new_v4();
        let overdue = row(project, "2020-01-02T17:00:00Z", "open", "statute");
        let (server, _login, project) = inventory(std::slice::from_ref(&overdue)).await;
        let host = server.uri();
        let target_at = "2020-01-05T17:00:00+00:00";
        on_triage(&server, project, &overdue, json!({"preview": true}), json!({
            "target_due_on": "2020-01-05", "target_due_at": target_at,
            "already_applied": false, "requires_court_review": false, "confirmation_needed": false,
        })).await;
        on_triage(
            &server,
            project,
            &overdue,
            json!({"action": "defer", "target_due_on": "2020-01-05"}),
            json!({"id": overdue["id"], "status": "open", "due_at": target_at}),
        )
        .await;
        let target = "+3d".parse::<DeferTarget>().unwrap();
        let report = apply(
            Some(&host),
            Some("synthetic-matter"),
            &[id_of(&overdue)],
            false,
            false,
            Action::Defer(target),
        )
        .await
        .unwrap();
        assert_eq!(report["results"][0]["outcome"], "applied");
        assert_eq!(report["results"][0]["target_due_on"], "2020-01-05");
        assert_eq!(report["results"][0]["requires_court_review"], false);
        assert_eq!(report["results"][0]["target_status"], "open");
    }

    #[tokio::test]
    async fn an_id_must_be_a_uuid_or_short_id_that_matches_one_visible_deadline() {
        let project = Uuid::new_v4();
        let overdue = row(project, "2020-01-02T17:00:00Z", "open", "statute");
        let (server, _login, _) = inventory(std::slice::from_ref(&overdue)).await;
        let host = server.uri();
        for (input, message) in [
            ("not-an-id", "use a full Deadline UUID"),
            ("abcdefabcdef", "no visible Deadline matches"),
        ] {
            let error = apply(
                Some(&host),
                None,
                &[input.to_owned()],
                true,
                false,
                Action::Cancel,
            )
            .await
            .unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
        }
        let error = apply(
            Some(&host),
            Some("another-matter"),
            &[id_of(&overdue)],
            true,
            false,
            Action::Cancel,
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("no visible Deadline matches"));
        let planned = apply(
            Some(&host),
            None,
            &[id_of(&overdue)],
            true,
            false,
            Action::Cancel,
        )
        .await
        .unwrap();
        assert_eq!(planned["results"][0]["target_status"], "cancelled");

        // The verb plans one row, and changes a short ID through triage.
        let full = [id_of(&overdue)];
        let short = [short_of(&overdue)];
        let saved = json!({"id": overdue["id"], "status": "cancelled"});
        let asked = json!({"action": "cancel"});
        on_triage(&server, project, &overdue, asked, saved).await;
        for (ids, dry_run) in [(&full, true), (&short, false)] {
            let code = run(Some(&host), None, ids, dry_run, false, Action::Cancel).await;
            assert_eq!(code, ExitCode::SUCCESS);
        }
        let both = [full[0].clone(), "not-an-id".to_owned()];
        let code = run(Some(&host), None, &both, false, true, Action::Cancel).await;
        assert_eq!(code, ExitCode::FAILURE);
        let sent = server.received_requests().await.unwrap();
        let changes = sent.iter().filter(|request| request.method == "POST");
        assert_eq!(changes.count(), 1);
    }

    #[test]
    fn ambiguous_short_ids_are_refused() {
        let project = Project {
            id: Uuid::new_v4(),
            code: "synthetic-matter".into(),
            name: "Synthetic".into(),
            status: "open".into(),
        };
        let project_id = project.id;
        let deadline = |id: Uuid| -> Deadline {
            serde_json::from_value(json!({"id": id, "project_id": project_id,
                "due_at": "2020-01-02T17:00:00Z", "due_on": null, "status": "open",
                "hearing": null, "replay_key": null, "effort_source": null}))
            .unwrap()
        };
        let first = Uuid::parse_str("00000000-0000-4000-8000-0000000000aa").unwrap();
        let second = Uuid::parse_str("11111111-1111-4111-8111-0000000000aa").unwrap();
        let groups = vec![(project, vec![deadline(first), deadline(second)])];
        let error = resolve(&groups, None, "0000000000aa").unwrap_err();
        assert!(error.to_string().contains("ambiguous Deadline ID"));
    }

    #[tokio::test]
    async fn one_deadline_in_its_own_checkout_is_changed_without_a_plan() {
        use crate::projects::test_login::{answer, site};
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::one_deadline_in_its_own_checkout_is_changed_without_a_plan"
        )) {
            return;
        }
        let (id, deadline) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let (server, _login) = site(json!([{"id": id, "code": "acme"}])).await;
        let dir = tempfile::tempdir().unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        std::fs::write(
            "navigator.yaml",
            format!("host: {}\nproject: acme\n", server.uri()),
        )
        .unwrap();
        let ids = [deadline.to_string()];
        for (action, verb) in [
            (Action::Cancel, "cancel"),
            (Action::Complete(None), "complete"),
        ] {
            let route = format!("/app/api/projects/{id}/deadlines/{deadline}/{verb}");
            answer(&server, "POST", &route, 200, json!({"id": deadline})).await;
            assert_eq!(
                run(None, None, &ids, false, false, action).await,
                ExitCode::SUCCESS
            );
        }
        let target = DeferTarget::After(2);
        let deferred = run(None, None, &ids, false, false, Action::Defer(target)).await;
        assert_eq!(deferred, ExitCode::FAILURE);
    }
}
