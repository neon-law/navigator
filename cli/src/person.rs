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
    /// Work with a Person's phone numbers.
    Phone {
        #[command(subcommand)]
        action: PhoneCmd,
    },
    /// Correct the primary email on an existing Person and verify the saved address.
    SetEmail {
        person_id: uuid::Uuid,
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

#[derive(Subcommand)]
pub enum PhoneCmd {
    /// Add a labeled number to an existing Person and read it back.
    Add {
        #[arg(long)]
        email: String,
        #[arg(long)]
        phone: String,
        #[arg(long, default_value = "mobile", value_parser = ["mobile", "work", "home", "fax", "other"])]
        label: String,
        /// Preview the change without saving it.
        #[arg(long)]
        dry_run: bool,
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
        PersonCmd::Phone {
            action:
                PhoneCmd::Add {
                    email,
                    phone,
                    label,
                    dry_run,
                    host,
                },
        } => print_result(
            async {
                let session = crate::remote::resolve(host.host.as_deref())?;
                add_phone(&session, &email, &phone, &label, dry_run).await
            }
            .await,
        ),
        PersonCmd::SetEmail {
            person_id,
            email,
            host,
        } => set_email(host.host.as_deref(), person_id, &email).await,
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

async fn set_email(host: Option<&str>, person_id: uuid::Uuid, email: &str) -> ExitCode {
    let result: Result<()> = async {
        let (base, token) = crate::remote::resolve(host)?;
        let response = reqwest::Client::new()
            .patch(format!("{base}/app/api/people/{person_id}"))
            .timeout(std::time::Duration::from_secs(30))
            .bearer_auth(token)
            .json(&serde_json::json!({"email": email}))
            .send()
            .await
            .context("update primary email")?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            anyhow::bail!("{}", crate::remote::server_error(status, &body));
        }
        let person: serde_json::Value = response.json().await.context("read saved Person")?;
        anyhow::ensure!(
            person["id"] == person_id.to_string()
                && person["email"]
                    .as_str()
                    .is_some_and(|saved| saved.eq_ignore_ascii_case(email.trim())),
            "the server did not confirm that Person's primary email"
        );
        println!(
            "{person_id} {}",
            person["email"].as_str().unwrap_or_default()
        );
        Ok(())
    }
    .await;
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("navigator site person set-email: {error:#}");
            ExitCode::FAILURE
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

async fn add_phone(
    session: &(String, String),
    email: &str,
    phone: &str,
    label: &str,
    dry_run: bool,
) -> Result<serde_json::Value> {
    let number = model::person_phones::normalize_e164(phone)
        .map_err(|_| anyhow!("supply a phone number in E.164 format"))?;
    let endpoint = "/app/api/people/resolve";
    let person = request_person(session, endpoint, email).await?;
    let primary_email = person["email"]
        .as_str()
        .context("Person response omitted its email")?;
    let counts =
        crate::remote::import_person_phone(session, primary_email, &number, label, dry_run).await?;
    if dry_run {
        let outcome = if counts.updated == 1 {
            "would_add"
        } else {
            "unchanged"
        };
        return Ok(serde_json::json!({ "outcome": outcome, "e164": number }));
    }

    let saved = request_person(session, endpoint, primary_email).await?;
    anyhow::ensure!(
        saved["id"] == person["id"],
        "the Person changed before phone readback"
    );
    let phone = saved["phones"]
        .as_array()
        .and_then(|phones| phones.iter().find(|phone| phone["e164"] == number))
        .context("the server did not confirm the saved Person Phone")?;
    let outcome = if counts.updated == 1 {
        "saved"
    } else {
        "already_present"
    };
    Ok(serde_json::json!({ "outcome": outcome, "phone": phone }))
}

async fn request_person(
    (base, token): &(String, String),
    endpoint: &str,
    email: &str,
) -> Result<serde_json::Value> {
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

async fn person_email(host: Option<&str>, endpoint: &str, email: &str) -> ExitCode {
    let result = async {
        let session = crate::remote::resolve(host)?;
        request_person(&session, endpoint, email).await
    }
    .await;
    print_result(result)
}

fn print_result(result: Result<serde_json::Value>) -> ExitCode {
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

#[cfg(test)]
mod tests {
    use super::add_phone;
    use serde_json::json;
    use wiremock::matchers::{body_json, body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn phone_add_previews_then_reads_back_the_saved_number() {
        let server = MockServer::start().await;
        let session = (server.uri(), "test-token".to_string());
        let email = "contact@example.test";
        let phone = format!("+1{}{}", 202, 5_550_101);
        let held = json!({ "id": "synthetic", "email": email, "phones": [] });
        Mock::given(method("POST"))
            .and(path("/app/api/people/resolve"))
            .and(body_json(json!({ "email": email })))
            .respond_with(ResponseTemplate::new(200).set_body_json(held))
            .up_to_n_times(2)
            .expect(2)
            .mount(&server)
            .await;
        for dry_run in [true, false] {
            Mock::given(method("POST"))
                .and(path("/app/api/seed"))
                .and(body_partial_json(
                    json!({ "model": "person", "dry_run": dry_run }),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "updated": 1 })))
                .expect(1)
                .mount(&server)
                .await;
        }
        Mock::given(method("POST"))
            .and(path("/app/api/people/resolve"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": "synthetic", "email": email,
                "phones": [{ "e164": phone, "label": "mobile", "is_primary": true }],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let preview = add_phone(&session, email, &phone, "mobile", true)
            .await
            .unwrap();
        assert_eq!(preview["outcome"], "would_add");
        let saved = add_phone(&session, email, &phone, "mobile", false)
            .await
            .unwrap();
        assert_eq!(saved["outcome"], "saved");
        assert_eq!(saved["phone"]["e164"], phone);
        assert_eq!(saved["phone"]["is_primary"], true);
    }
}
