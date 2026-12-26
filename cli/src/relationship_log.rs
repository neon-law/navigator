use std::{path::Path, process::ExitCode, time::Duration};

use anyhow::{Context, Result};
use clap::{Args, Subcommand};
use model::relationship_kinds::{EntityRole, RelationshipKind};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{projects, remote};

#[derive(Subcommand)]
pub(super) enum Command {
    /// Append an observation about a Person or Entity to a Project. The
    /// lawyer and Firm graphs derive from Project observations.
    Add(Add),
    /// Record a Relationship Edge between two existing records addressed by ID.
    Edge(Edge),
    /// Record a Person-Entity Role between an existing Person and Entity addressed by ID.
    Role(RoleArgs),
}

#[derive(Args)]
#[command(group(clap::ArgGroup::new("subject").args(["person", "person_email", "entity"]).required(true)))]
pub(super) struct Add {
    /// Project code. Defaults to the current checkout's Project.
    #[arg(long)]
    project: Option<String>,
    /// ID of an existing Person.
    #[arg(long)]
    person: Option<Uuid>,
    /// Email address of an existing Person visible to the Project's Firm.
    #[arg(long)]
    person_email: Option<String>,
    /// ID of an existing Entity.
    #[arg(long)]
    entity: Option<Uuid>,
    /// Relationship type in lower `snake_case`, such as `witness` or `co_counsel`.
    #[arg(long = "type")]
    action: String,
    /// Audit detail.
    #[arg(long)]
    detail: String,
    /// Reuse this ID to retry an observation.
    #[arg(long)]
    request_id: Option<Uuid>,
    #[command(flatten)]
    host: super::HostOpt,
}

#[derive(Args)]
#[command(
    group(clap::ArgGroup::new("from").args(["from_person", "from_entity"]).required(true)),
    group(clap::ArgGroup::new("to").args(["to_person", "to_entity"]).required(true)),
)]
pub(super) struct Edge {
    /// ID of an existing source Person.
    #[arg(long)]
    from_person: Option<Uuid>,
    /// ID of an existing source Entity.
    #[arg(long)]
    from_entity: Option<Uuid>,
    /// ID of an existing target Person.
    #[arg(long)]
    to_person: Option<Uuid>,
    /// ID of an existing target Entity.
    #[arg(long)]
    to_entity: Option<Uuid>,
    /// Canonical Relationship Edge kind, such as `employs` or `agent_of`.
    #[arg(long)]
    kind: String,
    /// Project code. Defaults to the current checkout's Project when `--firm` is omitted.
    #[arg(long)]
    project: Option<String>,
    /// Firm ID for a Firm-scoped write.
    #[arg(long)]
    firm: Option<Uuid>,
    /// Optional detail recorded on the edge.
    #[arg(long)]
    detail: Option<String>,
    /// Reuse this ID to retry a Relationship Edge write.
    #[arg(long)]
    request_id: Option<Uuid>,
    #[command(flatten)]
    host: super::HostOpt,
}

#[derive(Args)]
pub(super) struct RoleArgs {
    /// ID of an existing Person.
    #[arg(long)]
    person: Uuid,
    /// ID of an existing Entity.
    #[arg(long)]
    entity: Uuid,
    /// Canonical Person-Entity Role, such as `officer` or `manager`.
    #[arg(long)]
    role: String,
    /// Project code. Defaults to the current checkout's Project when `--firm` is omitted.
    #[arg(long)]
    project: Option<String>,
    /// Firm ID for a Firm-scoped write.
    #[arg(long)]
    firm: Option<Uuid>,
    #[command(flatten)]
    host: super::HostOpt,
}

#[derive(Serialize)]
struct ObservationInput<'a> {
    request_id: Uuid,
    scope: &'static str,
    project_id: Uuid,
    subject: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    subject_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    person_email: Option<&'a str>,
    action: &'a str,
    detail: &'a str,
}

#[derive(Serialize)]
struct EdgeInput<'a> {
    request_id: Uuid,
    from: &'static str,
    from_id: Uuid,
    to: &'static str,
    to_id: Uuid,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    firm_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    detail: Option<&'a str>,
}

#[derive(Serialize)]
struct RoleInput {
    person_id: Uuid,
    entity_id: Uuid,
    role: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    firm_id: Option<Uuid>,
}

#[derive(Deserialize)]
struct Receipt {
    id: Uuid,
}

#[derive(Deserialize)]
struct EdgeReceipt {
    id: Uuid,
    kind: String,
}

#[derive(Deserialize)]
struct RoleReceipt {
    person_id: Uuid,
    entity_id: Uuid,
    role: String,
}

pub(super) async fn run(command: Command) -> ExitCode {
    match command {
        Command::Add(args) => match add(args).await {
            Ok(receipt) => {
                println!("Recorded Relationship Log {}", receipt.id);
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("navigator relationship add: {error:#}");
                ExitCode::FAILURE
            }
        },
        Command::Edge(args) => match record_edge(args).await {
            Ok(receipt) => {
                println!(
                    "Recorded Relationship Edge {} ({})",
                    receipt.id, receipt.kind
                );
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("navigator relationship edge: {error:#}");
                ExitCode::FAILURE
            }
        },
        Command::Role(args) => match record_role(args).await {
            Ok(receipt) => {
                println!(
                    "Recorded Person-Entity Role {} (person {}, entity {})",
                    receipt.role, receipt.person_id, receipt.entity_id
                );
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("navigator relationship role: {error:#}");
                ExitCode::FAILURE
            }
        },
    }
}

async fn resolve_optional_scope(
    host_opt: Option<String>,
    project_opt: Option<String>,
    firm_id: Option<Uuid>,
) -> Result<(String, String, Option<Uuid>)> {
    let manifest = projects::manifest::read(Path::new("."));
    let host = host_opt.or_else(|| manifest.as_ref().and_then(|m| m.host.clone()));
    let project = project_opt.or_else(|| {
        if firm_id.is_some() {
            None
        } else {
            manifest.and_then(|m| m.project)
        }
    });
    let (base, token) = remote::resolve(host.as_deref())?;
    let project_id = match project {
        Some(code) => Some(projects::surfaces::resolve_project_id(&base, &token, &code).await?),
        None => None,
    };
    Ok((base, token, project_id))
}

fn endpoint_pair(
    person: Option<Uuid>,
    entity: Option<Uuid>,
    side: &str,
) -> Result<(&'static str, Uuid)> {
    match (person, entity) {
        (Some(id), None) => Ok(("person", id)),
        (None, Some(id)) => Ok(("entity", id)),
        _ => anyhow::bail!("pass exactly one of --{side}-person or --{side}-entity"),
    }
}

async fn record_edge(args: Edge) -> Result<EdgeReceipt> {
    let kind: RelationshipKind = args.kind.parse().map_err(|_| {
        anyhow::anyhow!(
            "unknown Relationship Edge kind {:?}; expected one of: {}",
            args.kind,
            RelationshipKind::ALL.join(", ")
        )
    })?;
    let (from, from_id) = endpoint_pair(args.from_person, args.from_entity, "from")?;
    let (to, to_id) = endpoint_pair(args.to_person, args.to_entity, "to")?;
    let (base, token, project_id) =
        resolve_optional_scope(args.host.host, args.project, args.firm).await?;
    let request = EdgeInput {
        request_id: args.request_id.unwrap_or_else(Uuid::now_v7),
        from,
        from_id,
        to,
        to_id,
        kind: kind.as_str(),
        project_id,
        firm_id: args.firm,
        detail: args.detail.as_deref(),
    };
    send_edge(&base, &token, &request).await
}

async fn send_edge(base: &str, token: &str, request: &EdgeInput<'_>) -> Result<EdgeReceipt> {
    let response = reqwest::Client::new()
        .post(format!("{base}/app/api/graph/relationships"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(request)
        .send()
        .await
        .with_context(|| {
            format!(
                "connection failed; retry with --request-id {}",
                request.request_id
            )
        })?;
    let status = response.status();
    if status != reqwest::StatusCode::CREATED {
        anyhow::bail!("site refused the Relationship Edge (HTTP {status})");
    }
    response
        .json()
        .await
        .context("read the Relationship Edge receipt")
}

async fn record_role(args: RoleArgs) -> Result<RoleReceipt> {
    let role: EntityRole = args.role.parse().map_err(|_| {
        anyhow::anyhow!(
            "unknown Person-Entity Role {:?}; expected one of: {}",
            args.role,
            EntityRole::ALL.join(", ")
        )
    })?;
    let (base, token, project_id) =
        resolve_optional_scope(args.host.host, args.project, args.firm).await?;
    let request = RoleInput {
        person_id: args.person,
        entity_id: args.entity,
        role: role.as_str(),
        project_id,
        firm_id: args.firm,
    };
    send_role(&base, &token, &request).await
}

async fn send_role(base: &str, token: &str, request: &RoleInput) -> Result<RoleReceipt> {
    let response = reqwest::Client::new()
        .post(format!("{base}/app/api/graph/entity-roles"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(request)
        .send()
        .await
        .context("send the Person-Entity Role to the site")?;
    let status = response.status();
    if status != reqwest::StatusCode::CREATED {
        anyhow::bail!("site refused the Person-Entity Role (HTTP {status})");
    }
    response
        .json()
        .await
        .context("read the Person-Entity Role receipt")
}

async fn add(args: Add) -> Result<Receipt> {
    let manifest = projects::manifest::read(Path::new("."));
    let host = args
        .host
        .host
        .or_else(|| manifest.as_ref().and_then(|m| m.host.clone()));
    let project = args
        .project
        .or_else(|| manifest.and_then(|m| m.project))
        .context("pass --project or run from a Project checkout")?;
    let (subject, subject_id) = match (args.person, args.person_email.as_deref(), args.entity) {
        (Some(id), None, None) => ("person", Some(id)),
        (None, Some(_), None) => ("person", None),
        (None, None, Some(id)) => ("entity", Some(id)),
        _ => anyhow::bail!("pass exactly one of --person, --person-email or --entity"),
    };
    let (base, token) = remote::resolve(host.as_deref())?;
    let project_id = projects::surfaces::resolve_project_id(&base, &token, &project).await?;
    let request = ObservationInput {
        request_id: args.request_id.unwrap_or_else(Uuid::now_v7),
        scope: "project",
        project_id,
        subject,
        subject_id,
        person_email: args.person_email.as_deref(),
        action: &args.action,
        detail: &args.detail,
    };
    send(&base, &token, &request).await
}

async fn send(base: &str, token: &str, request: &ObservationInput<'_>) -> Result<Receipt> {
    let response = reqwest::Client::new()
        .post(format!("{base}/app/api/graph/relationship-log"))
        .timeout(Duration::from_secs(30))
        .bearer_auth(token)
        .json(request)
        .send()
        .await
        .with_context(|| {
            format!(
                "connection failed; retry with --request-id {}",
                request.request_id
            )
        })?;
    let status = response.status();
    if status != reqwest::StatusCode::CREATED {
        anyhow::bail!("site refused the observation (HTTP {status})");
    }
    response
        .json()
        .await
        .context("read the Relationship Log receipt")
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn add_posts_scope_and_subject_without_an_actor() {
        let server = MockServer::start().await;
        let request = ObservationInput {
            request_id: Uuid::now_v7(),
            scope: "project",
            project_id: Uuid::now_v7(),
            subject: "person",
            subject_id: Some(Uuid::now_v7()),
            person_email: None,
            action: "witness",
            detail: "Observed the signing",
        };
        Mock::given(method("POST"))
            .and(path("/app/api/graph/relationship-log"))
            .and(body_json(serde_json::json!({
                "request_id": request.request_id, "scope": "project",
                "project_id": request.project_id, "subject": "person", "subject_id": request.subject_id,
                "action": "witness", "detail": "Observed the signing",
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": request.request_id})))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            send(&server.uri(), "token", &request).await.unwrap().id,
            request.request_id
        );
    }

    #[tokio::test]
    async fn a_lost_observation_prints_the_id_that_retries_it() {
        let request = ObservationInput {
            request_id: Uuid::now_v7(),
            scope: "project",
            project_id: Uuid::nil(),
            subject: "entity",
            subject_id: Some(Uuid::nil()),
            person_email: None,
            action: "witness",
            detail: "Synthetic detail",
        };
        let lost = send("http://127.0.0.1:1", "synthetic", &request).await;
        let error = lost.err().unwrap().to_string();
        assert!(error.contains(&request.request_id.to_string()), "{error}");
    }

    #[tokio::test]
    async fn an_entity_is_observed_and_two_subjects_are_refused() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::an_entity_is_observed_and_two_subjects_are_refused"
        )) {
            return;
        }
        let project = Uuid::from_u128(1);
        let (server, _login) = crate::projects::test_login::site(serde_json::json!([
            {"id": project, "code": "sample-matter"}
        ]))
        .await;
        let entity = Uuid::from_u128(2);
        let (id, request_id) = (Uuid::from_u128(3), Uuid::from_u128(4));
        Mock::given(method("POST"))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "subject": "entity", "subject_id": entity, "project_id": project
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": id})))
            .expect(2)
            .mount(&server)
            .await;
        let args = |person: Option<Uuid>| Add {
            project: Some("sample-matter".into()),
            person,
            person_email: None,
            entity: Some(entity),
            action: "co_counsel".into(),
            detail: "Synthetic detail".into(),
            request_id: Some(request_id),
            host: crate::HostOpt {
                host: Some(server.uri()),
            },
        };
        assert_eq!(add(args(None)).await.unwrap().id, id);
        Mock::given(method("POST"))
            .and(wiremock::matchers::body_partial_json(serde_json::json!({
                "subject": "person", "subject_id": entity, "project_id": project
            })))
            .respond_with(ResponseTemplate::new(201).set_body_json(serde_json::json!({"id": id})))
            .expect(1)
            .mount(&server)
            .await;
        let person = Add {
            entity: None,
            ..args(Some(entity))
        };
        assert_eq!(add(person).await.unwrap().id, id);
        // In a checkout the manifest names both the site and the Project.
        let dir = tempfile::tempdir().unwrap();
        let manifest = format!("host: {}\nproject: sample-matter\n", server.uri());
        std::fs::write(dir.path().join("navigator.yaml"), manifest).unwrap();
        std::env::set_current_dir(dir.path()).unwrap();
        let bound = Add {
            project: None,
            host: crate::HostOpt { host: None },
            ..args(None)
        };
        assert_eq!(add(bound).await.unwrap().id, id);
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403))
            .with_priority(1)
            .mount(&server)
            .await;
        let refused = add(args(None)).await.err().unwrap().to_string();
        assert!(refused.contains("refused the observation (HTTP 403"));
        let both = add(args(Some(id))).await.err().unwrap().to_string();
        assert!(both.contains("exactly one of"), "{both}");
    }

    #[test]
    fn endpoint_pair_requires_exactly_one_side() {
        let id = Uuid::from_u128(9);
        assert_eq!(
            endpoint_pair(Some(id), None, "from").unwrap(),
            ("person", id)
        );
        assert_eq!(endpoint_pair(None, Some(id), "to").unwrap(), ("entity", id));
        assert!(endpoint_pair(None, None, "from").is_err());
        assert!(endpoint_pair(Some(id), Some(id), "to").is_err());
    }

    #[tokio::test]
    async fn a_lost_edge_prints_the_id_that_retries_it() {
        let request = EdgeInput {
            request_id: Uuid::now_v7(),
            from: "entity",
            from_id: Uuid::nil(),
            to: "person",
            to_id: Uuid::nil(),
            kind: "employs",
            project_id: None,
            firm_id: None,
            detail: None,
        };
        let lost = send_edge("http://127.0.0.1:1", "synthetic", &request).await;
        let error = lost.err().unwrap().to_string();
        assert!(error.contains(&request.request_id.to_string()), "{error}");
    }
}
