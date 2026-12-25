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
        /// Project code. The new Person joins it under the participation `--role` derives; a refused participation
        /// exits non-zero and names the created Person.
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
    /// Correct the primary email on an existing Person and verify the saved address. An address
    /// the Person already holds as a secondary becomes the primary; the old primary stays a secondary.
    /// Warns when a Firm the caller administers approves a different email domain.
    SetEmail {
        person_id: uuid::Uuid,
        #[arg(long)]
        email: String,
        /// Attest that you verified the corrected primary address with this Person.
        #[arg(long)]
        attest: bool,
        #[command(flatten)]
        host: crate::HostOpt,
    },
    /// Set the email a lawyer practices under, printed in counsel blocks and used for the Firm signer, and verify it.
    /// Pass an empty address to clear it. Sign-in keeps the primary email.
    SetAttorneyEmail {
        person_id: uuid::Uuid,
        #[arg(long)]
        email: String,
        #[command(flatten)]
        host: crate::HostOpt,
    },
    /// Set a Person's system-wide role and verify the saved role.
    SetRole {
        person_id: uuid::Uuid,
        #[arg(long, value_parser = ["client", "clerk", "lawyer", "admin", "owner"])]
        role: String,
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
    /// Add a labeled number to an existing Person and read it back. A saved number reports the command that syncs
    /// Member Contacts. `site person show` reads a Person's phones.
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
            attest,
            host,
        } => set_email(host.host.as_deref(), person_id, &email, attest).await,
        PersonCmd::SetAttorneyEmail {
            person_id,
            email,
            host,
        } => print_result(set_attorney_email(host.host.as_deref(), person_id, &email).await),
        PersonCmd::SetRole {
            person_id,
            role,
            host,
        } => print_result(set_role(host.host.as_deref(), person_id, &role).await),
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

async fn set_email(
    host: Option<&str>,
    person_id: uuid::Uuid,
    email: &str,
    attest: bool,
) -> ExitCode {
    let result: Result<()> = async {
        let session = crate::remote::resolve(host)?;
        let path = if attest {
            format!("{person_id}/primary-email")
        } else {
            person_id.to_string()
        };
        let person = patch_person_path(&session, &path, serde_json::json!({"email": email}))
            .await
            .context("update primary email")?;
        anyhow::ensure!(
            person["id"] == person_id.to_string()
                && person["email"]
                    .as_str()
                    .is_some_and(|saved| saved.eq_ignore_ascii_case(email.trim())),
            "the server did not confirm that Person's primary email"
        );
        let saved = person["email"].as_str().unwrap_or_default();
        println!("{person_id} {saved}");
        if person["role"] != "client" {
            for warning in
                crate::firm_admin::approved_domain_warnings(&session.0, &session.1, saved).await
            {
                eprintln!("{warning}");
            }
        }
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

async fn set_attorney_email(
    host: Option<&str>,
    person_id: uuid::Uuid,
    email: &str,
) -> Result<serde_json::Value> {
    let session = crate::remote::resolve(host)?;
    let email = email.trim();
    let person = patch_person(
        &session,
        person_id,
        serde_json::json!({"attorney_email": email}),
    )
    .await
    .context("update attorney email")?;
    anyhow::ensure!(
        person["id"] == person_id.to_string()
            && person["attorney_email"]
                .as_str()
                .unwrap_or_default()
                .eq_ignore_ascii_case(email),
        "the server did not confirm that Person's attorney email"
    );
    Ok(serde_json::json!({
        "id": person["id"],
        "email": person["email"],
        "attorney_email": person["attorney_email"],
    }))
}

async fn set_role(
    host: Option<&str>,
    person_id: uuid::Uuid,
    role: &str,
) -> Result<serde_json::Value> {
    let session = crate::remote::resolve(host)?;
    let person = patch_person(&session, person_id, serde_json::json!({"role": role}))
        .await
        .context("update Person role")?;
    anyhow::ensure!(
        person["id"] == person_id.to_string() && person["role"] == role,
        "the server did not confirm the requested Person role"
    );
    Ok(serde_json::json!({
        "host": session.0,
        "id": person["id"],
        "role": person["role"],
    }))
}

async fn patch_person(
    session: &(String, String),
    person_id: uuid::Uuid,
    patch: serde_json::Value,
) -> Result<serde_json::Value> {
    patch_person_path(session, &person_id.to_string(), patch).await
}

async fn patch_person_path(
    (base, token): &(String, String),
    path: &str,
    payload: serde_json::Value,
) -> Result<serde_json::Value> {
    let response = reqwest::Client::new()
        .patch(format!("{base}/app/api/people/{path}"))
        .timeout(std::time::Duration::from_secs(30))
        .bearer_auth(token)
        .json(&payload)
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        let body = response.text().await.unwrap_or_default();
        anyhow::bail!("{}", crate::remote::server_error(status, &body));
    }
    response.json().await.context("read saved Person")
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
        .bearer_auth(&token)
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
    let (Some(project), Some(code)) = (project, code) else {
        println!("{id}");
        return Ok(());
    };
    let person_id = uuid::Uuid::parse_str(id).context("Person response carried an invalid id")?;
    let participation =
        crate::projects::participant::post_participant(&base, &token, project, person_id)
            .await
            .with_context(|| {
                format!(
                    "created Person {id}, but the Project participation was not added; retry with \
                 `navigator project participant add {id} --project {code}`"
                )
            })?;
    println!("{participation}");
    Ok(())
}

/// The one command that carries a saved number to every firm member's Member Contacts now, ahead of the scheduled run.
const MEMBER_CONTACTS_SYNC: &str = "navigator project setup --all";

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
    Ok(serde_json::json!({
        "outcome": outcome,
        "phone": phone,
        "contacts_sync": MEMBER_CONTACTS_SYNC,
    }))
}

pub(crate) async fn request_person(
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
    use super::{add_phone, run, PersonCmd, PhoneCmd};
    use crate::projects::test_login::{answer, signed_in, site};
    use crate::HostOpt;
    use serde_json::json;
    use std::process::ExitCode;
    use wiremock::matchers::{body_json, body_partial_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn a_phone_the_person_already_has_is_reported_unchanged() {
        let server = MockServer::start().await;
        let session = (server.uri(), "test-token".to_string());
        let phone = format!("+1{}{}", 202, 5_550_101);
        let held = json!({
            "id": "synthetic", "email": "contact@example.test",
            "phones": [{ "e164": phone, "label": "mobile", "is_primary": true }],
        });
        for (door, answer) in [
            ("/app/api/people/resolve", held),
            ("/app/api/seed", json!({ "unchanged": 1 })),
        ] {
            Mock::given(method("POST"))
                .and(path(door))
                .respond_with(ResponseTemplate::new(200).set_body_json(answer))
                .mount(&server)
                .await;
        }
        for (dry_run, outcome) in [(true, "unchanged"), (false, "already_present")] {
            let answer = add_phone(&session, "contact@example.test", &phone, "mobile", dry_run);
            assert_eq!(answer.await.unwrap()["outcome"], outcome);
        }
    }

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
        assert_eq!(saved["contacts_sync"], "navigator project setup --all");
        assert!(preview.get("contacts_sync").is_none());
    }

    fn host(server: &MockServer) -> HostOpt {
        HostOpt {
            host: Some(server.uri()),
        }
    }

    #[tokio::test]
    async fn create_contact_with_a_project_adds_the_participation_or_fails() {
        let project = uuid::Uuid::new_v4();
        let person = uuid::Uuid::new_v4();
        let refused = uuid::Uuid::new_v4();
        let (server, _login) = site(json!([{ "id": project, "code": "matter" }])).await;
        for (email, id) in [("c@example.test", person), ("r@example.test", refused)] {
            Mock::given(method("POST"))
                .and(path("/app/api/people"))
                .and(body_partial_json(
                    json!({ "email": email, "role": "clerk", "project_id": project }),
                ))
                .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": id })))
                .expect(1)
                .mount(&server)
                .await;
        }
        let participants = format!("/app/api/projects/{project}/participants");
        Mock::given(method("POST"))
            .and(path(participants.as_str()))
            .and(body_json(json!({ "person_id": person })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "person_id": person, "participation": "clerk",
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(participants.as_str()))
            .and(body_json(json!({ "person_id": refused })))
            .respond_with(
                ResponseTemplate::new(403).set_body_json(json!({ "message": "not permitted" })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let create = |email: &str, project: Option<&str>, firm: Option<&str>| PersonCmd::Create {
            name: "Contact".into(),
            email: email.into(),
            firm: firm.map(str::to_owned),
            project: project.map(str::to_owned),
            role: "clerk".into(),
            host: host(&server),
        };
        assert_eq!(
            run(create("c@example.test", Some("matter"), None)).await,
            ExitCode::SUCCESS
        );
        let error = super::create_contact(
            Some(&server.uri()),
            Some("matter"),
            "Contact",
            "r@example.test",
            "clerk",
        )
        .await
        .unwrap_err();
        let message = format!("{error:#}");
        assert!(message.contains(&refused.to_string()), "{message}");
        assert!(
            message.contains("not permitted (HTTP 403 Forbidden)"),
            "{message}"
        );
        assert!(
            message.contains(&format!(
                "navigator project participant add {refused} --project matter"
            )),
            "{message}"
        );
        assert_eq!(
            run(create("c@example.test", Some("other"), None)).await,
            ExitCode::FAILURE
        );
        assert_eq!(
            run(create("c@example.test", Some("matter"), Some("Firm"))).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn create_contact_without_a_project_refuses_a_response_without_an_id() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        Mock::given(method("POST"))
            .and(path("/app/api/people"))
            .and(body_partial_json(json!({ "project_id": null })))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        let create = PersonCmd::Create {
            name: "Contact".into(),
            email: "c@example.test".into(),
            firm: None,
            project: None,
            role: "client".into(),
            host: host(&server),
        };
        assert_eq!(run(create).await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn show_and_add_email_report_the_server_refusal_message() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let person = uuid::Uuid::new_v4();
        answer(
            &server,
            "POST",
            "/app/api/people/resolve",
            200,
            json!({ "id": person, "email": "c@example.test" }),
        )
        .await;
        answer(
            &server,
            "POST",
            &format!("/app/api/people/{person}/emails"),
            409,
            json!({ "message": "address belongs to another Person" }),
        )
        .await;
        let show = PersonCmd::Show {
            email: "c@example.test".into(),
            host: host(&server),
        };
        assert_eq!(run(show).await, ExitCode::SUCCESS);
        let add = PersonCmd::AddEmail {
            person_id: person,
            email: "c2@example.test".into(),
            host: host(&server),
        };
        assert_eq!(run(add).await, ExitCode::FAILURE);
        let error = super::request_person(
            &(server.uri(), "test-token".into()),
            &format!("/app/api/people/{person}/emails"),
            "c2@example.test",
        )
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "address belongs to another Person (HTTP 409 Conflict)"
        );
    }

    #[tokio::test]
    async fn set_email_requires_the_server_to_echo_the_saved_address() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let person = uuid::Uuid::new_v4();
        let other = uuid::Uuid::new_v4();
        let missing = uuid::Uuid::new_v4();
        answer(
            &server,
            "PATCH",
            &format!("/app/api/people/{person}"),
            200,
            json!({ "id": person, "email": "New@Example.test" }),
        )
        .await;
        answer(
            &server,
            "GET",
            "/app/api/firms",
            200,
            json!([{ "id": other, "name": "Sample Firm", "slug": "firm-a", "brands": [],
                     "approved_email_domain": "firm-a.test" }]),
        )
        .await;
        answer(
            &server,
            "PATCH",
            &format!("/app/api/people/{other}"),
            200,
            json!({ "id": other, "email": "stale@example.test" }),
        )
        .await;
        answer(
            &server,
            "PATCH",
            &format!("/app/api/people/{missing}"),
            404,
            json!({ "message": "no such Person" }),
        )
        .await;
        let set = |person_id| PersonCmd::SetEmail {
            person_id,
            email: " new@example.test ".into(),
            attest: false,
            host: host(&server),
        };
        assert_eq!(run(set(person)).await, ExitCode::SUCCESS);
        assert_eq!(run(set(other)).await, ExitCode::FAILURE);
        assert_eq!(run(set(missing)).await, ExitCode::FAILURE);

        // A client's address is held to no Firm's approved domain.
        let client = uuid::Uuid::new_v4();
        let saved = json!({ "id": client, "email": "new@example.test", "role": "client" });
        let route = format!("/app/api/people/{client}");
        answer(&server, "PATCH", &route, 200, saved).await;
        let firms = async || {
            let requests = server.received_requests().await.unwrap();
            let read = |sent: &&wiremock::Request| sent.url.path() == "/app/api/firms";
            requests.iter().filter(read).count()
        };
        let before = firms().await;
        assert_eq!(run(set(client)).await, ExitCode::SUCCESS);
        assert_eq!(firms().await, before);

        let verified = uuid::Uuid::new_v4();
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/people/{verified}/primary-email")))
            .and(body_json(json!({"email":"verified@example.test"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id":verified, "email":"verified@example.test", "role":"client"
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            run(PersonCmd::SetEmail {
                person_id: verified,
                email: "verified@example.test".into(),
                attest: true,
                host: host(&server),
            })
            .await,
            ExitCode::SUCCESS
        );
    }

    #[tokio::test]
    async fn set_attorney_email_sends_the_address_and_requires_it_on_readback() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let person = uuid::Uuid::new_v4();
        let stale = uuid::Uuid::new_v4();
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/people/{person}")))
            .and(body_json(
                json!({ "attorney_email": "counsel@firm.example.test" }),
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": person, "email": "sign-in@example.test",
                "attorney_email": "counsel@firm.example.test",
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/people/{person}")))
            .and(body_json(json!({ "attorney_email": "" })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": person, "email": "sign-in@example.test", "attorney_email": null,
            })))
            .expect(1)
            .mount(&server)
            .await;
        answer(
            &server,
            "PATCH",
            &format!("/app/api/people/{stale}"),
            200,
            json!({ "id": stale, "email": "sign-in@example.test", "attorney_email": null }),
        )
        .await;
        let set = |person_id, email: &str| PersonCmd::SetAttorneyEmail {
            person_id,
            email: email.into(),
            host: host(&server),
        };
        assert_eq!(
            run(set(person, " counsel@firm.example.test ")).await,
            ExitCode::SUCCESS
        );
        assert_eq!(run(set(person, "")).await, ExitCode::SUCCESS);
        assert_eq!(
            run(set(stale, "counsel@firm.example.test")).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn phone_add_refuses_a_malformed_number_and_an_unconfirmed_save() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let email = "contact@example.test";
        let phone = format!("+1{}{}", 202, 5_550_101);
        answer(
            &server,
            "POST",
            "/app/api/people/resolve",
            200,
            json!({ "id": "synthetic", "email": email, "phones": [] }),
        )
        .await;
        answer(
            &server,
            "POST",
            "/app/api/seed",
            200,
            json!({ "unchanged": 1 }),
        )
        .await;
        let add = |phone: &str, dry_run| PersonCmd::Phone {
            action: PhoneCmd::Add {
                email: email.into(),
                phone: phone.into(),
                label: "mobile".into(),
                dry_run,
                host: host(&server),
            },
        };
        assert_eq!(run(add("not a number", true)).await, ExitCode::FAILURE);
        assert_eq!(run(add(&phone, true)).await, ExitCode::SUCCESS);
        let session = (server.uri(), "test-token".to_string());
        let preview = add_phone(&session, email, &phone, "mobile", true)
            .await
            .unwrap();
        assert_eq!(preview["outcome"], "unchanged");
        let error = add_phone(&session, email, &phone, "mobile", false)
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("did not confirm the saved Person Phone"),
            "{error:#}"
        );
    }

    #[tokio::test]
    async fn firm_create_and_merge_dispatch_to_the_firm_and_merge_endpoints() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let firm = uuid::Uuid::new_v4();
        answer(
            &server,
            "GET",
            "/app/api/firms",
            200,
            json!([{ "id": firm, "name": "Firm" }]),
        )
        .await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/firms/{firm}/people")))
            .respond_with(
                ResponseTemplate::new(201).set_body_json(json!({ "id": uuid::Uuid::new_v4() })),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/app/api/people/merge"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "emails": ["a"] })))
            .expect(1)
            .mount(&server)
            .await;
        let create = PersonCmd::Create {
            name: "Clerk".into(),
            email: "clerk@example.test".into(),
            firm: Some("Firm".into()),
            project: None,
            role: "clerk".into(),
            host: host(&server),
        };
        assert_eq!(run(create).await, ExitCode::SUCCESS);
        let merge = PersonCmd::Merge {
            keep: "a@example.test".into(),
            drop: "b@example.test".into(),
            host: host(&server),
        };
        assert_eq!(run(merge).await, ExitCode::SUCCESS);
    }

    #[tokio::test]
    async fn a_role_change_and_a_contact_without_a_project_succeed() {
        let server = MockServer::start().await;
        let _login = signed_in(&server.uri()).await;
        let person = uuid::Uuid::from_u128(7);
        Mock::given(method("POST"))
            .and(path("/app/api/people"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({ "id": person })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": person, "role": "clerk", "email": "c@example.test",
            })))
            .expect(1)
            .mount(&server)
            .await;
        let base = server.uri();
        super::create_contact(Some(&base), None, "Contact", "c@example.test", "client")
            .await
            .unwrap();
        let change = PersonCmd::SetRole {
            person_id: person,
            role: "clerk".into(),
            host: host(&server),
        };
        assert_eq!(run(change).await, ExitCode::SUCCESS);
    }
}
