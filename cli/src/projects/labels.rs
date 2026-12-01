//! Read and change Project Labels through Navigator's authenticated API.

use std::{process::ExitCode, time::Duration};

use anyhow::{bail, Context, Result};
use clap::{Args as ClapArgs, Subcommand};
use serde_json::{json, Value};

use crate::{projects, remote};

#[derive(ClapArgs)]
pub struct Args {
    #[arg(long, global = true)]
    project: Option<String>,
    #[arg(long, global = true)]
    host: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show the Firm catalog and which labels this Project carries.
    List,
    /// Create a Firm label by stable key. Requires Firm administration.
    Create {
        key: String,
        #[arg(long)]
        name: String,
        #[arg(long)]
        category: String,
    },
    /// Hide a label from filters and new assignments. Requires Firm administration.
    Retire { key: String },
    /// Make a retired label available again. Requires Firm administration.
    Restore { key: String },
    /// Apply one or more active Firm labels to this Project.
    Add {
        #[arg(required = true)]
        keys: Vec<String>,
    },
    /// Remove one or more label assignments from this Project.
    Remove {
        #[arg(required = true)]
        keys: Vec<String>,
    },
}

pub(crate) async fn run(args: Args) -> ExitCode {
    match request(args).await {
        Ok(labels) => {
            println!("{labels}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project labels: {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn request(args: Args) -> Result<Value> {
    let (host, code) = projects::project_target(args.host.as_deref(), args.project.as_deref())?;
    let (base, token) = remote::resolve(host.as_deref())?;
    let project = projects::surfaces::resolve_project_id(&base, &token, &code).await?;
    let url = format!("{base}/app/api/projects/{project}/labels");

    let body = match args.command {
        Command::List => None,
        Command::Create {
            key,
            name,
            category,
        } => Some(json!({ "action": "create", "key": key, "name": name, "category": category })),
        Command::Retire { key } => Some(json!({ "action": "retire", "key": key })),
        Command::Restore { key } => Some(json!({ "action": "restore", "key": key })),
        Command::Add { keys } => Some(json!({ "action": "add", "keys": keys })),
        Command::Remove { keys } => Some(json!({ "action": "remove", "keys": keys })),
    };
    let client = reqwest::Client::new();
    let request = match body {
        Some(body) => client.post(url).json(&body),
        None => client.get(url),
    };
    let response = request
        .bearer_auth(token)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .context("request Project Labels")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read Project Labels response")?;
    if !status.is_success() {
        bail!("label command refused: {status} {body}");
    }
    serde_json::from_str(&body).context("parse Project Labels response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::projects::test_login;
    use uuid::Uuid;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const PROJECT: &str = "sample-matter";

    fn args(host: Option<&str>, project: Option<&str>, command: Command) -> Args {
        Args {
            project: project.map(str::to_owned),
            host: host.map(str::to_owned),
            command,
        }
    }

    #[tokio::test]
    async fn labels_fail_before_login_without_a_project() {
        let error = request(args(None, None, Command::List)).await.unwrap_err();
        assert!(
            error
                .to_string()
                .contains("run in a Project checkout or provide --project"),
            "{error:#}"
        );
        assert_eq!(
            run(args(None, None, Command::List)).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn each_label_command_uses_the_project_catalog() {
        let server = MockServer::start().await;
        let project_id = Uuid::new_v4();
        let _login = test_login::signed_in(&server.uri()).await;
        let host = server.uri();
        let route = format!("/app/api/projects/{project_id}/labels");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        let catalog = json!({"labels": ["trial"]});
        Mock::given(method("GET"))
            .and(path(route.clone()))
            .respond_with(ResponseTemplate::new(200).set_body_json(&catalog))
            .expect(2)
            .mount(&server)
            .await;
        let listed = request(args(Some(&host), Some(PROJECT), Command::List))
            .await
            .unwrap();
        assert_eq!(listed, catalog);
        assert_eq!(
            run(args(Some(&host), Some(PROJECT), Command::List)).await,
            ExitCode::SUCCESS
        );

        let commands = [
            (
                Command::Create {
                    key: "trial".into(),
                    name: "Trial".into(),
                    category: "matter".into(),
                },
                json!({"action": "create", "key": "trial", "name": "Trial", "category": "matter"}),
            ),
            (
                Command::Retire {
                    key: "trial".into(),
                },
                json!({"action": "retire", "key": "trial"}),
            ),
            (
                Command::Restore {
                    key: "trial".into(),
                },
                json!({"action": "restore", "key": "trial"}),
            ),
            (
                Command::Add {
                    keys: vec!["trial".into()],
                },
                json!({"action": "add", "keys": ["trial"]}),
            ),
            (
                Command::Remove {
                    keys: vec!["trial".into(), "appeal".into()],
                },
                json!({"action": "remove", "keys": ["trial", "appeal"]}),
            ),
        ];
        for (command, body) in commands {
            server.reset().await;
            Mock::given(method("GET"))
                .and(path("/app/api/projects"))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                    {"id": project_id, "code": PROJECT}
                ])))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path(route.clone()))
                .and(body_json(body))
                .respond_with(ResponseTemplate::new(200).set_body_json(&catalog))
                .expect(1)
                .mount(&server)
                .await;
            assert_eq!(
                request(args(Some(&host), Some(PROJECT), command))
                    .await
                    .unwrap(),
                catalog
            );
        }
    }

    #[tokio::test]
    async fn a_refused_label_command_names_the_failure() {
        let server = MockServer::start().await;
        let project_id = Uuid::now_v7();
        let _login = test_login::signed_in(&server.uri()).await;
        let host = server.uri();
        let route = format!("/app/api/projects/{project_id}/labels");
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(route.clone()))
            .respond_with(
                ResponseTemplate::new(403).set_body_string("firm administration required"),
            )
            .mount(&server)
            .await;
        let refused = request(args(
            Some(&host),
            Some(PROJECT),
            Command::Retire {
                key: "trial".into(),
            },
        ))
        .await
        .unwrap_err();
        let message = refused.to_string();
        assert!(message.contains("label command refused: 403"), "{message}");
        assert!(
            message.contains("firm administration required"),
            "{message}"
        );
        assert_eq!(
            run(args(
                Some(&host),
                Some(PROJECT),
                Command::Retire {
                    key: "trial".into()
                },
            ))
            .await,
            ExitCode::FAILURE
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .mount(&server)
            .await;
        let missing = request(args(Some(&host), Some(PROJECT), Command::List))
            .await
            .unwrap_err();
        assert!(
            missing
                .to_string()
                .contains("no visible matter with that code"),
            "{missing:#}"
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/projects"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id": project_id, "code": PROJECT}
            ])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_string("not-json"))
            .mount(&server)
            .await;
        let unparsed = request(args(Some(&host), Some(PROJECT), Command::List))
            .await
            .unwrap_err();
        assert!(
            format!("{unparsed:#}").contains("parse Project Labels response"),
            "{unparsed:#}"
        );
    }
}
