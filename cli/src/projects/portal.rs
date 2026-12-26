//! Read Matter Page links for clients of the signed-in lawyer's Projects.

use std::process::ExitCode;

use anyhow::{ensure, Context, Result};
use views::project_portal::{Link, Readiness};

use crate::{commands::HostOpt, remote};

#[derive(clap::Args)]
pub struct Args {
    /// Project code. Defaults to the Project declared in this checkout.
    #[arg(conflicts_with = "all")]
    project: Option<String>,
    /// Read every Project available through firm-side participation.
    #[arg(long)]
    all: bool,
    /// Print the results as JSON.
    #[arg(long)]
    json: bool,
    #[command(flatten)]
    host: HostOpt,
}

impl Args {
    fn target(&self) -> Result<(Option<String>, Option<String>)> {
        if self.all {
            return Ok((self.host.host.clone(), None));
        }
        let (host, code) =
            super::project_target(self.host.host.as_deref(), self.project.as_deref())
                .context("specify a Project code or pass --all")?;
        ensure!(
            model::projects::is_valid_code(&code),
            "invalid Project code"
        );
        Ok((host, Some(code)))
    }
}

async fn read<T: serde::de::DeserializeOwned>(args: &Args, path: &str) -> Result<Vec<T>> {
    let (host, project) = args.target()?;
    let (base, token) = remote::resolve(host.as_deref())?;
    let mut request = remote::authenticated_client_builder(&base)?
        .build()?
        .get(format!("{base}{path}"))
        .bearer_auth(token);
    if let Some(project) = project {
        request = request.query(&[("project", project)]);
    }
    let response = request.send().await.context("read Project portals")?;
    let status = response.status();
    ensure!(
        status.is_success(),
        "Project portal read failed ({status}): {}",
        response.text().await.unwrap_or_default()
    );
    response.json().await.context("decode Project portals")
}

pub async fn links(args: Args) -> ExitCode {
    let result = async {
        let rows: Vec<Link> = read(&args, "/app/api/projects/portal-links").await?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            for row in rows {
                print_link(&row);
            }
        }
        Ok::<_, anyhow::Error>(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator project portal-link: {error:#}");
            ExitCode::FAILURE
        }
    }
}

pub async fn check(args: Args) -> ExitCode {
    let result = async {
        let rows: Vec<Readiness> = read(&args, "/app/api/projects/portal-readiness").await?;
        if args.json {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        } else {
            for row in &rows {
                print_link(&row.link);
                let status = if row.ready {
                    "Ready"
                } else {
                    "Needs attention"
                };
                println!("  {status}. Visible answers: {}.", row.visible_answers);
                let page = if row.page_renders { "available" } else { "unavailable" };
                let letter = if row.signed_engagement_letter_visible { "visible" } else { "unavailable" };
                let channel = if row.private_slack_channel_recorded { "recorded" } else { "missing" };
                println!("  Client page {page}. Signed engagement letter {letter}. Private Slack channel {channel}.");
                for reason in &row.reasons {
                    println!("  {}", reason.description());
                }
            }
        }
        Ok::<_, anyhow::Error>(rows.iter().all(|row| row.ready))
    }
    .await;
    match result {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("navigator project portal-check: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn print_link(row: &Link) {
    let destination = row.portal_url.as_deref().unwrap_or_else(|| {
        row.host_gap.map_or(
            "Portal link unavailable.",
            views::project_portal::HostGap::description,
        )
    });
    println!("{}  {destination}", row.project_code);
    if let Some(email) = &row.sign_in_email {
        let qualifier = if row.placeholder_address {
            " (placeholder)"
        } else {
            ""
        };
        println!("  Client sign-in: {email}{qualifier}");
    } else {
        println!("  Client sign-in address unavailable.");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{run_projects, ProjectsCmd};
    use serde_json::json;
    use wiremock::{
        matchers::{header, method, path, query_param},
        Mock, ResponseTemplate,
    };

    #[tokio::test]
    async fn a_named_link_uses_the_firm_session_and_all_requests_the_full_scope() {
        let (server, _login) = crate::projects::test_login::site(json!([])).await;
        let response = json!([{
            "project_code": "sample", "brand": views::brand::BrandKey::GuiebShook.as_str(), "portal_url": null,
            "host_gap": "no_serving_host", "sign_in_email": "client@placeholder.invalid",
            "placeholder_address": true,
        }]);
        let endpoint = "/app/api/projects/portal-links";
        Mock::given(method("GET"))
            .and(path(endpoint))
            .and(query_param("project", "sample"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&response))
            .expect(1)
            .mount(&server)
            .await;
        let args = |all: bool| Args {
            project: (!all).then(|| "sample".to_owned()),
            all,
            json: false,
            host: HostOpt {
                host: Some(server.uri()),
            },
        };
        assert_eq!(
            Box::pin(run_projects(ProjectsCmd::PortalLink(args(false)))).await,
            ExitCode::SUCCESS
        );
        let mut missing = args(false);
        missing.project = Some("missing".into());
        assert_eq!(links(missing).await, ExitCode::FAILURE);
        crate::projects::test_login::answer(&server, "GET", endpoint, 200, response).await;
        let mut all = args(true);
        all.json = true;
        assert_eq!(links(all).await, ExitCode::SUCCESS);
        let requests = server.received_requests().await.unwrap();
        assert!(requests
            .iter()
            .any(|request| request.url.path() == endpoint && request.url.query().is_none()));
    }

    #[tokio::test]
    async fn a_single_unready_project_fails_the_fleet_check() {
        let (server, _login) = crate::projects::test_login::site(json!([])).await;
        let endpoint = "/app/api/projects/portal-readiness";
        let ready = json!({
            "project_code": "sample", "brand": views::brand::BrandKey::GuiebShook.as_str(), "portal_url": "https://brand.example.test/portal/projects/sample",
            "host_gap": null, "sign_in_email": "client@example.test", "placeholder_address": false,
            "client_dri_present": true, "page_renders": true, "signed_engagement_letter_visible": true,
            "visible_answers": 0, "private_slack_channel_recorded": true, "ready": true, "reasons": [],
        });
        Mock::given(method("GET"))
            .and(path(endpoint))
            .and(query_param("project", "sample"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([ready])))
            .expect(1)
            .mount(&server)
            .await;
        let args = |all: bool| Args {
            project: (!all).then(|| "sample".to_owned()),
            all,
            json: !all,
            host: HostOpt {
                host: Some(server.uri()),
            },
        };
        assert_eq!(
            Box::pin(run_projects(ProjectsCmd::PortalCheck(args(false)))).await,
            ExitCode::SUCCESS
        );
        let mut missing = args(false);
        missing.project = Some("missing".into());
        assert_eq!(check(missing).await, ExitCode::FAILURE);
        let mut rows = vec![ready.clone()];
        for (index, reason) in [
            "no_serving_host",
            "wrong_brand_host",
            "no_client_dri",
            "placeholder_address",
            "client_page_unavailable",
            "signed_engagement_letter_not_visible",
            "no_private_slack_channel",
        ]
        .into_iter()
        .enumerate()
        {
            let mut unready = ready.clone();
            unready["project_code"] = format!("unready-{index}").into();
            unready["ready"] = false.into();
            unready["reasons"] = json!([reason]);
            if reason == "no_client_dri" {
                unready["sign_in_email"] = serde_json::Value::Null;
            }
            rows.push(unready);
        }
        crate::projects::test_login::answer(&server, "GET", endpoint, 200, json!(rows)).await;
        assert_eq!(check(args(true)).await, ExitCode::FAILURE);
    }
}
