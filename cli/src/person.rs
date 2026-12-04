//! People commands use the same stored Navigator session as Project commands.
use anyhow::{anyhow, Context, Result};
use clap::Subcommand;
use std::process::ExitCode;

#[derive(Subcommand)]
pub enum PersonCmd {
    /// Create a contact, or administer a Firm's Firm roles.
    Create {
        #[arg(long)]
        name: String,
        #[arg(long)]
        email: String,
        /// Firm name or UUID. Requires Admin for that Firm, or Owner.
        #[arg(long, conflicts_with = "project")]
        firm: Option<String>,
        /// Optional Project context. Grant access separately with project participant add.
        #[arg(long, conflicts_with = "firm")]
        project: Option<String>,
        #[arg(long, default_value = "client", value_parser = ["client", "clerk", "lawyer", "admin", "owner"])]
        role: String,
        #[command(flatten)]
        host: crate::HostOpt,
    },
    /// Find a Person by email.
    Show {
        #[arg(long)]
        email: String,
        #[command(flatten)]
        host: crate::HostOpt,
    },
    /// Add a secondary email address.
    AddEmail {
        person_id: uuid::Uuid,
        #[arg(long)]
        email: String,
        #[command(flatten)]
        host: crate::HostOpt,
    },
    /// Merge a duplicate client Person through the authorized site boundary.
    Merge {
        keep: String,
        drop: String,
        #[command(flatten)]
        host: crate::HostOpt,
    },
}

pub async fn run(action: PersonCmd) -> ExitCode {
    match action {
        PersonCmd::Create {
            name,
            email,
            firm: Some(firm),
            project: None,
            role,
            host,
        } => crate::remote::create_person(host.host, &firm, &name, &email, &role).await,
        PersonCmd::Create {
            name,
            email,
            firm: None,
            project,
            role,
            host,
        } => match create_contact(
            host.host.as_deref(),
            project.as_deref(),
            &name,
            &email,
            &role,
        )
        .await
        {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("navigator: {error:#}");
                ExitCode::FAILURE
            }
        },
        PersonCmd::Create { .. } => {
            eprintln!("navigator: --firm and --project cannot be combined");
            ExitCode::FAILURE
        }
        PersonCmd::Show { email, host } => {
            person_email(host.host.as_deref(), "/app/api/people/resolve", &email).await
        }
        PersonCmd::AddEmail {
            person_id,
            email,
            host,
        } => {
            person_email(
                host.host.as_deref(),
                &format!("/app/api/people/{person_id}/emails"),
                &email,
            )
            .await
        }
        PersonCmd::Merge { keep, drop, host } => {
            crate::remote::merge_people(host.host, &keep, &drop).await
        }
    }
}

async fn create_contact(
    host: Option<&str>,
    code: Option<&str>,
    name: &str,
    email: &str,
    role: &str,
) -> Result<()> {
    let (base, token) = crate::remote::resolve(host)?;
    let project = if let Some(code) = code {
        Some(
            crate::remote::visible_projects_on(&base, &token)
                .await?
                .into_iter()
                .find(|(_, project_code)| project_code == code)
                .map(|(id, _)| id)
                .ok_or_else(|| anyhow!("Project is not available to this session"))?,
        )
    } else {
        None
    };
    let response = reqwest::Client::new()
        .post(format!("{base}/app/api/people"))
        .bearer_auth(token)
        .json(&serde_json::json!({"name":name,"email":email,"role":role,"project_id":project}))
        .send()
        .await
        .context("create Project Person")?
        .error_for_status()
        .context("Person creation refused")?;
    let person: serde_json::Value = response.json().await.context("read created Person")?;
    let id = person["id"]
        .as_str()
        .ok_or_else(|| anyhow!("Person response omitted its id"))?;
    println!("{id}");
    if code.is_some() {
        eprintln!(
            "Project access is assigned separately with `navigator project participant add {id}`."
        );
    }
    Ok(())
}

async fn person_email(host: Option<&str>, endpoint: &str, email: &str) -> ExitCode {
    let result: Result<serde_json::Value> = async {
        let (base, token) = crate::remote::resolve(host)?;
        let response = reqwest::Client::new()
            .post(format!("{base}{endpoint}"))
            .timeout(std::time::Duration::from_secs(30))
            .bearer_auth(token)
            .json(&serde_json::json!({"email": email}))
            .send()
            .await
            .context("request Person email action")?;
        let status = response.status();
        let json: serde_json::Value = response.json().await.context("read Person response")?;
        if !status.is_success() {
            let message = json["message"].as_str().unwrap_or("Person request refused");
            anyhow::bail!("{message} (HTTP {status})");
        }
        Ok(json)
    }
    .await;
    match result {
        Ok(person) => {
            println!("{person}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator site person: {error:#}");
            ExitCode::FAILURE
        }
    }
}
