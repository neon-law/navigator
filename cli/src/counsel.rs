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
