//! Manage encrypted Firm credentials using the caller's saved site session.
use std::{
    io::{self, IsTerminal, Read},
    process::ExitCode,
};

use super::{HostOpt, Site};
use anyhow::{bail, Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use model::stripe_keys::{Account, Directory, KeyKind, Mode};
use reqwest::Method;
use serde::{Deserialize, Serialize};

#[derive(Subcommand)]
pub enum Command {
    /// Store a Firm credential from standard input.
    Set(Target),
    /// Show active credential metadata for the Firm.
    List(List),
    /// Revoke the selected credential in Navigator.
    Delete(Target),
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Provider {
    Stripe,
    Notion,
    Slack,
}

#[derive(Args)]
pub struct Firm {
    #[arg(long)]
    firm: String,
    #[command(flatten)]
    host: HostOpt,
}

#[derive(Args)]
pub struct List {
    #[command(flatten)]
    firm: Firm,
    #[arg(long, value_enum, default_value = "stripe")]
    provider: Provider,
}

#[derive(Args)]
pub struct Target {
    #[command(flatten)]
    firm: Firm,
    #[arg(long, value_enum)]
    provider: Provider,
    #[arg(long, required_if_eq("provider", "stripe"))]
    account: Option<Account>,
    #[arg(long, required_if_eq("provider", "stripe"))]
    kind: Option<KeyKind>,
    #[arg(long, required_if_eq("provider", "stripe"))]
    mode: Option<Mode>,
}

fn read_secret(input: impl Read, name: &str) -> Result<String> {
    let mut value = String::new();
    input
        .take(4097)
        .read_to_string(&mut value)
        .with_context(|| format!("read {name} from standard input"))?;
    if value.len() > 4096 {
        bail!("{name} is too long");
    }
    value.truncate(value.trim_end_matches(['\r', '\n']).len());
    if value.trim().is_empty() {
        bail!("{name} is empty");
    }
    Ok(value)
}

fn read_key(input: impl Read, kind: KeyKind, mode: Mode) -> Result<String> {
    let value = read_secret(input, "Stripe key")?;
    if !mode.accepts(kind, &value) {
        bail!("Stripe key prefix or format does not match the selected kind and mode");
    }
    Ok(value)
}

#[derive(Deserialize, Serialize)]
struct TokenStatus {
    runtime_kms_configured: bool,
    active: Option<TokenVersion>,
}

#[derive(Deserialize, Serialize)]
struct TokenVersion {
    version: i64,
    updated_at: String,
}

impl Command {
    async fn execute(&self) -> Result<()> {
        let (firm, provider) = match self {
            Self::Set(t) | Self::Delete(t) => (&t.firm, t.provider),
            Self::List(list) => (&list.firm, list.provider),
        };
        let token_provider = match provider {
            Provider::Stripe => None,
            Provider::Notion => Some(("notion", "Notion")),
            Provider::Slack => Some(("slack", "Slack")),
        };
        if let Some((_, name)) = token_provider {
            if firm.host.host.is_none() {
                bail!("pass --host to select the deployment for this {name} credential");
            }
            if let Self::Set(target) | Self::Delete(target) = self {
                if target.account.is_some() || target.kind.is_some() || target.mode.is_some() {
                    bail!("--account, --kind and --mode are Stripe selectors");
                }
            }
        }
        let (base, token) = crate::remote::resolve(firm.host.host.as_deref())?;
        let site = Site {
            http: crate::remote::authenticated_client_builder(&base)?.build()?,
            base,
            token,
        };
        let id = site.firm(&firm.firm).await?.id;
        let path = format!("{}/app/api/firms/{id}/secrets", site.base);
        if let Some((slug, name)) = token_provider {
            return self.token(&site, format!("{path}/{slug}"), name).await;
        }
        let response = site.http.get(&path).bearer_auth(&site.token).send().await?;
        if !response.status().is_success() {
            bail!("read Firm secret metadata refused ({})", response.status());
        }
        let directory: Directory = response.json().await.context("read Firm secret metadata")?;
        let target = match self {
            Self::List(_) => {
                for key in directory.keys {
                    let timestamp = chrono::DateTime::parse_from_rfc3339(&key.updated_at)?;
                    let mode = key
                        .mode
                        .map_or_else(|| "unrecorded".to_string(), |m| m.to_string());
                    println!(
                        "stripe\t{}\t{}\t{mode}\t{}",
                        key.account,
                        key.kind,
                        timestamp.to_rfc3339()
                    );
                }
                return Ok(());
            }
            Self::Set(t) | Self::Delete(t) => t,
        };
        // Stripe's public route aliases are fixed. The credential travels in the request body.
        let stripe_route = match target.account.context("pass --account for Stripe")? {
            Account::Nevada => "stripe/nevada",
            Account::Operating => "stripe/operating",
        };
        let kind = target.kind.context("pass --kind for Stripe")?;
        let mode = target.mode.context("pass --mode for Stripe")?;
        if mode != directory.mode {
            bail!(
                "this deployment accepts only {} Stripe keys",
                directory.mode
            );
        }
        let path = format!("{path}/{stripe_route}/{kind}/{mode}");
        let request = if matches!(self, Self::Set(_)) {
            let stdin = io::stdin();
            if stdin.is_terminal() {
                bail!("pipe the Stripe key into standard input");
            }
            let value = read_key(stdin.lock(), kind, mode)?;
            site.http
                .put(path)
                .header("Content-Type", "application/octet-stream")
                .body(value)
        } else {
            site.http
                .request(Method::DELETE, path)
                .header("Content-Length", "0")
        };
        let status = request.bearer_auth(&site.token).send().await?.status();
        if status != reqwest::StatusCode::NO_CONTENT {
            bail!("Firm secret operation refused ({status})");
        }
        Ok(())
    }

    async fn token(&self, site: &Site, path: String, name: &str) -> Result<()> {
        let response = site.http.get(&path).bearer_auth(&site.token).send().await?;
        let status = response.status();
        if !status.is_success() {
            bail!("read Firm {name} credential metadata refused ({status})");
        }
        let metadata: TokenStatus = response
            .json()
            .await
            .with_context(|| format!("read {name} status"))?;
        let request = match self {
            Self::List(_) => {
                println!("{}", serde_json::to_string_pretty(&metadata)?);
                return Ok(());
            }
            Self::Set(_) => {
                if !metadata.runtime_kms_configured {
                    bail!("configure the deployment runtime encryption key before setting a {name} token");
                }
                let stdin = io::stdin();
                if stdin.is_terminal() {
                    bail!("pipe the {name} token into standard input");
                }
                let value = read_secret(stdin.lock(), &format!("{name} token"))?;
                site.http
                    .put(path)
                    .header("Content-Type", "application/octet-stream")
                    .body(value)
            }
            Self::Delete(_) => site.http.delete(path).header("Content-Length", "0"),
        };
        let status = request.bearer_auth(&site.token).send().await?.status();
        if status != reqwest::StatusCode::NO_CONTENT {
            bail!("Firm {name} credential operation refused ({status})");
        }
        Ok(())
    }

    pub async fn run(&self) -> ExitCode {
        match self.execute().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("navigator: {error:#}");
                ExitCode::FAILURE
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn notion_token_can_be_piped_without_stripe_selectors() {
        assert_eq!(
            read_secret(&b"sample-token\r\n"[..], "Notion token").unwrap(),
            "sample-token"
        );
        assert!(read_secret(&b"\n"[..], "Notion token").is_err());
        assert!(read_secret(&[b'x'; 4097][..], "Notion token").is_err());
    }

    #[tokio::test]
    async fn slack_requires_an_explicit_host_and_rejects_stripe_selectors() {
        use clap::Parser;

        #[derive(Parser)]
        struct SecretCli {
            #[command(subcommand)]
            command: Command,
        }

        let args = ["secret", "set", "--firm", "example", "--provider", "slack"];
        let command = SecretCli::try_parse_from(args).unwrap().command;
        assert_eq!(
            command.execute().await.unwrap_err().to_string(),
            "pass --host to select the deployment for this Slack credential"
        );

        let command = SecretCli::try_parse_from(args.into_iter().chain([
            "--host",
            "staging.example.test",
            "--account",
            "operating",
        ]))
        .unwrap()
        .command;
        assert_eq!(
            command.execute().await.unwrap_err().to_string(),
            "--account, --kind and --mode are Stripe selectors"
        );
    }

    #[test]
    fn stdin_accepts_a_clipboard_newline_and_refusals_omit_the_input() {
        assert_eq!(
            read_key(&b"sk_test_example\r\n"[..], KeyKind::Secret, Mode::Sandbox).unwrap(),
            "sk_test_example"
        );
        let value = "sk_live_example";
        let error = read_key(value.as_bytes(), KeyKind::Secret, Mode::Sandbox).unwrap_err();
        assert!(!error.to_string().contains(value));
    }
}
