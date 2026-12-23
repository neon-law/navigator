//! Read the signed-in Counsel and maintain state bar admissions through Navigator.

use std::future::Future;
use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use clap::Subcommand;
use model::counsel::{CounselBlock, CounselIdentity, CredentialEdit, CredentialStatus};
use reqwest::Method;
use uuid::Uuid;

use crate::remote;

#[derive(Subcommand)]
pub(crate) enum CounselCmd {
    /// Print the signed-in lawyer's counsel block for a US state or DC.
    Block {
        #[arg(long)]
        state: String,
        #[arg(long)]
        host: Option<String>,
    },
    /// Set your Booking Link. Pass an empty URL to clear it.
    SetBooking {
        url: String,
        #[arg(long)]
        host: Option<String>,
    },
    /// Save your bar admission, or select a Person you administer.
    Credential {
        #[arg(long)]
        state: String,
        #[arg(long)]
        number: String,
        #[arg(long, value_parser = ["active", "inactive", "unknown"])]
        status: String,
        #[arg(long)]
        license_url: Option<String>,
        #[arg(long)]
        person: Option<Uuid>,
        #[arg(long)]
        host: Option<String>,
    },
}

pub(crate) async fn run(action: CounselCmd) -> ExitCode {
    crate::billing::finish("counsel", execute(action).await)
}

async fn execute(action: CounselCmd) -> Result<String> {
    match action {
        CounselCmd::Block { state, host } => {
            let state = state_code(&state)?;
            let (base, token) = remote::resolve(host.as_deref())?;
            let block = fetch_block(&base, &token, &state).await?;
            let admission = block
                .admission
                .filter(|row| {
                    row.status != CredentialStatus::Inactive && !row.number.trim().is_empty()
                })
                .with_context(|| format!("no usable bar admission in {}", block.jurisdiction))?;
            let office = block
                .office
                .context("the Firm publishes no office for this Brand")?;
            if office.fallback {
                eprintln!("Using the Firm's default office in {}.", office.state);
            } else {
                eprintln!("Using the Firm's office in {}.", office.state);
            }
            if admission.status == CredentialStatus::Unknown {
                eprintln!("The recorded admission has no verified status.");
            }
            let lawyer = block.identity;
            Ok(format!(
                "{}\n{} Bar No. {}\n{}\n{}\n{}\n{}",
                lawyer.name,
                block.jurisdiction,
                admission.number,
                lawyer.firm,
                office.address.join("\n"),
                office.phone,
                lawyer.counsel_email(),
            ))
        }
        CounselCmd::SetBooking { url, host } => {
            let url = url.trim();
            let (base, token) = remote::resolve(host.as_deref())?;
            request(
                &base,
                &token,
                Method::PUT,
                "counsel/booking-link",
                Some(serde_json::json!({ "url": url })),
            )
            .await?;
            let identity = identity(&base, &token).await?;
            anyhow::ensure!(
                identity.booking_url.as_deref() == (!url.is_empty()).then_some(url),
                "the site did not confirm the saved Booking Link"
            );
            Ok(identity
                .booking_url
                .unwrap_or_else(|| "No Booking Link".into()))
        }
        CounselCmd::Credential {
            state,
            number,
            status,
            license_url,
            person,
            host,
        } => {
            let state = state_code(&state)?;
            let (base, token) = remote::resolve(host.as_deref())?;
            let person = match person {
                Some(person) => person,
                None => identity(&base, &token).await?.person_id,
            };
            let input = CredentialEdit {
                number,
                status: CredentialStatus::parse(&status).context("invalid credential status")?,
                license_url,
            };
            request(
                &base,
                &token,
                Method::PATCH,
                &format!("people/{person}/credentials/{state}"),
                Some(serde_json::to_value(&input)?),
            )
            .await?;
            Ok("Saved the bar admission.".into())
        }
    }
}

pub(crate) async fn identity(base: &str, token: &str) -> Result<CounselIdentity> {
    let response = request(base, token, Method::GET, "counsel", None).await?;
    serde_json::from_str(&response).context("read the signed-in Counsel")
}

pub(crate) async fn fetch_block(base: &str, token: &str, state: &str) -> Result<CounselBlock> {
    let response = request(base, token, Method::GET, &format!("counsel/{state}"), None).await?;
    serde_json::from_str(&response).context("read the counsel block")
}

/// Local renders and the Project gate can run inside or outside Tokio.
pub(crate) fn for_project(host: &str, jurisdiction: &str) -> Result<CounselBlock> {
    let state = state_code(jurisdiction)?;
    let remote::MatchingSession::Valid(base, token) = remote::matching_stored_session(host)? else {
        bail!("sign in to the Project's Navigator host to resolve its bar admission");
    };
    run_lookup(fetch_block(&base, &token, &state))
}

/// Synchronous command and rendering callers can already be inside a Tokio runtime.
pub(crate) fn run_lookup<T: Send>(lookup: impl Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?
                    .block_on(lookup)
            })
            .join()
            .map_err(|_| anyhow!("the counsel lookup stopped unexpectedly"))?
    })
}

fn state_code(value: &str) -> Result<String> {
    let code = value.trim().to_ascii_uppercase();
    if code.len() != 2 || !code.bytes().all(|byte| byte.is_ascii_uppercase()) || code == "US" {
        bail!("supply a two-letter US state or DC code");
    }
    Ok(code)
}

async fn request(
    base: &str,
    token: &str,
    method: Method,
    path: &str,
    input: Option<serde_json::Value>,
) -> Result<String> {
    let client = remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(5))
        .build()?;
    let mut request = client
        .request(method, format!("{base}/app/api/{path}"))
        .bearer_auth(token);
    if let Some(input) = input {
        request = request.json(&input);
    }
    let response = remote::send(request)
        .await
        .context("contact the Navigator site")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("read the Navigator response")?;
    if !status.is_success() {
        bail!("{}", remote::server_error(status, &body));
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::{execute, state_code, CounselCmd};
    use serde_json::json;
    use wiremock::matchers::{body_json, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const PERSON: &str = "0192f0a0-0000-7000-8000-0000000000c1";

    fn identity(booking: Option<&str>) -> serde_json::Value {
        json!({
            "person_id": PERSON, "name": "Example Counsel", "email": "counsel@example.com",
            "attorney_email": null, "firm": "Example Practice", "brand": "example",
            "booking_url": booking,
        })
    }

    #[allow(clippy::needless_pass_by_value)]
    fn block(admission: serde_json::Value, office: serde_json::Value) -> serde_json::Value {
        json!({
            "identity": identity(None), "jurisdiction": "Nevada",
            "admission": admission, "office": office,
        })
    }

    async fn serve_block(body: serde_json::Value) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/counsel/NV"))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(&server)
            .await;
        server
    }

    #[test]
    fn state_codes_are_two_letters_and_not_the_country() {
        assert_eq!(state_code(" nv ").unwrap(), "NV");
        assert_eq!(state_code("dc").unwrap(), "DC");
        for refused in ["US", "N", "NEV", "N1"] {
            assert!(state_code(refused).is_err(), "{refused}");
        }
    }

    #[tokio::test]
    async fn block_prints_the_admission_office_and_counsel_email() {
        let server = serve_block(block(
            json!({ "number": "12345", "status": "unknown", "license_url": null }),
            json!({ "state": "NV", "address": ["1 Example Way", "Example City, NV"],
                    "phone": "555-0100", "fallback": true }),
        ))
        .await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let text = execute(CounselCmd::Block {
            state: "nv".into(),
            host: Some(base),
        })
        .await
        .unwrap();
        assert_eq!(
            text,
            "Example Counsel\nNevada Bar No. 12345\nExample Practice\n1 Example Way\n\
             Example City, NV\n555-0100\ncounsel@example.com"
        );
    }

    #[tokio::test]
    async fn block_refuses_an_inactive_admission_and_a_missing_office() {
        let server = serve_block(block(
            json!({ "number": "12345", "status": "inactive", "license_url": null }),
            json!(null),
        ))
        .await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let error = execute(CounselCmd::Block {
            state: "NV".into(),
            host: Some(base.clone()),
        })
        .await
        .unwrap_err();
        assert_eq!(error.to_string(), "no usable bar admission in Nevada");

        let server = serve_block(block(
            json!({ "number": "12345", "status": "active", "license_url": null }),
            json!(null),
        ))
        .await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let error = execute(CounselCmd::Block {
            state: "NV".into(),
            host: Some(base),
        })
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the Firm publishes no office for this Brand"
        );
    }

    #[tokio::test]
    async fn booking_link_is_saved_then_confirmed_from_the_identity() {
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let link = "https://booking.example.com/counsel";
        Mock::given(method("PUT"))
            .and(path("/app/api/counsel/booking-link"))
            .and(body_json(json!({ "url": link })))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/counsel"))
            .respond_with(ResponseTemplate::new(200).set_body_json(identity(Some(link))))
            .mount(&server)
            .await;
        let saved = execute(CounselCmd::SetBooking {
            url: format!(" {link} "),
            host: Some(base.clone()),
        })
        .await
        .unwrap();
        assert_eq!(saved, link);

        Mock::given(method("PUT"))
            .and(path("/app/api/counsel/booking-link"))
            .and(body_json(json!({ "url": "" })))
            .respond_with(ResponseTemplate::new(204))
            .mount(&server)
            .await;
        let error = execute(CounselCmd::SetBooking {
            url: String::new(),
            host: Some(base),
        })
        .await
        .unwrap_err();
        assert_eq!(
            error.to_string(),
            "the site did not confirm the saved Booking Link"
        );
    }

    #[tokio::test]
    async fn credential_defaults_to_the_signed_in_person_and_surfaces_refusals() {
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        Mock::given(method("GET"))
            .and(path("/app/api/counsel"))
            .respond_with(ResponseTemplate::new(200).set_body_json(identity(None)))
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/people/{PERSON}/credentials/NV")))
            .and(body_json(json!({
                "number": "12345", "status": "active", "license_url": null
            })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let saved = execute(CounselCmd::Credential {
            state: "nv".into(),
            number: "12345".into(),
            status: "active".into(),
            license_url: None,
            person: None,
            host: Some(base.clone()),
        })
        .await
        .unwrap();
        assert_eq!(saved, "Saved the bar admission.");

        let other = uuid::Uuid::now_v7();
        Mock::given(method("PATCH"))
            .and(path(format!("/app/api/people/{other}/credentials/CA")))
            .respond_with(ResponseTemplate::new(403).set_body_string("not your Person"))
            .mount(&server)
            .await;
        let refused = super::run(CounselCmd::Credential {
            state: "CA".into(),
            number: "1".into(),
            status: "unknown".into(),
            license_url: Some("https://bar.example.org/1".into()),
            person: Some(other),
            host: Some(base),
        })
        .await;
        assert_eq!(refused, std::process::ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn a_project_host_without_a_session_asks_for_the_sign_in() {
        let _login = crate::test_paths::stored_login("http://127.0.0.1:1");
        let error = super::for_project("http://127.0.0.1:9", "NV")
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("sign in to the Project's"),
            "{error}"
        );
        let stopped = super::run_lookup(async { Ok("lost".parse::<u8>().unwrap()) });
        assert!(stopped
            .unwrap_err()
            .to_string()
            .contains("stopped unexpectedly"));
    }

    /// An office in the admitting state is used as it stands, and clearing the
    /// Booking Link is confirmed by its absence.
    #[tokio::test]
    async fn an_in_state_office_prints_and_a_cleared_booking_link_is_confirmed() {
        let server = serve_block(block(
            json!({ "number": "12345", "status": "active", "license_url": null }),
            json!({ "state": "NV", "address": ["2 Example Way"],
                    "phone": "555-0101", "fallback": false }),
        ))
        .await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let text = execute(CounselCmd::Block {
            state: "nv".into(),
            host: Some(base.clone()),
        })
        .await
        .unwrap();
        assert!(text.contains("2 Example Way\n555-0101"));

        Mock::given(method("PUT"))
            .and(path("/app/api/counsel/booking-link"))
            .and(body_json(json!({ "url": "" })))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/app/api/counsel"))
            .respond_with(ResponseTemplate::new(200).set_body_json(identity(None)))
            .mount(&server)
            .await;
        let cleared = execute(CounselCmd::SetBooking {
            url: "  ".into(),
            host: Some(base),
        })
        .await
        .unwrap();
        assert_eq!(cleared, "No Booking Link");
    }
}
