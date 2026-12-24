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
            Account::California => "stripe/california",
            Account::Washington => "stripe/washington",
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
            site.http.request(Method::DELETE, path)
        };
        let status = crate::remote::send(request.bearer_auth(&site.token))
            .await?
            .status();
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
            Self::Delete(_) => site.http.delete(path),
        };
        let status = crate::remote::send(request.bearer_auth(&site.token))
            .await?
            .status();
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

    use clap::Parser;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: Command,
    }

    const FIRM: &str = "0192f0a0-0000-7000-8000-0000000000aa";

    async fn firm_directory() -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/app/api/firms"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                { "id": FIRM, "name": "Example Practice", "slug": "example", "brands": [] }
            ])))
            .mount(&server)
            .await;
        server
    }

    fn command(base: &str, args: &[&str]) -> Command {
        let command_line = ["secret"]
            .into_iter()
            .chain(args.iter().copied())
            .chain(["--firm", "example", "--host", base]);
        Cli::try_parse_from(command_line).unwrap().command
    }

    #[tokio::test]
    async fn stripe_list_reads_the_firm_directory_and_delete_revokes_one_key() {
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let secrets = format!("/app/api/firms/{FIRM}/secrets");
        Mock::given(method("GET"))
            .and(path(secrets.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "mode": "sandbox",
                "keys": [
                    { "account": "operating", "kind": "secret", "mode": "sandbox",
                      "updated_at": "2026-12-01T00:00:00Z" },
                    { "account": "nevada", "kind": "publishable", "mode": null,
                      "updated_at": "2026-12-02T00:00:00Z" }
                ]
            })))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!("{secrets}/stripe/nevada/secret/sandbox")))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        assert_eq!(command(&base, &["list"]).run().await, ExitCode::SUCCESS);
        let delete = [
            "delete",
            "--provider",
            "stripe",
            "--account",
            "nevada",
            "--kind",
            "secret",
            "--mode",
            "sandbox",
        ];
        assert_eq!(command(&base, &delete).run().await, ExitCode::SUCCESS);

        let live = [
            "delete",
            "--provider",
            "stripe",
            "--account",
            "operating",
            "--kind",
            "secret",
            "--mode",
            "live",
        ];
        let error = command(&base, &live).execute().await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "this deployment accepts only sandbox Stripe keys"
        );
    }

    #[tokio::test]
    async fn stripe_refusals_name_the_failed_operation() {
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let secrets = format!("/app/api/firms/{FIRM}/secrets");
        Mock::given(method("GET"))
            .and(path(secrets.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "mode": "live", "keys": []
            })))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        let delete = [
            "delete",
            "--provider",
            "stripe",
            "--account",
            "operating",
            "--kind",
            "webhook",
            "--mode",
            "live",
        ];
        let error = command(&base, &delete).execute().await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "Firm secret operation refused (403 Forbidden)"
        );
        assert_eq!(command(&base, &delete).run().await, ExitCode::FAILURE);
    }

    #[tokio::test]
    async fn stripe_metadata_refusal_stops_before_any_write() {
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        Mock::given(method("GET"))
            .and(path(format!("/app/api/firms/{FIRM}/secrets")))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        let error = command(&base, &["list"]).execute().await.unwrap_err();
        assert_eq!(
            error.to_string(),
            "read Firm secret metadata refused (500 Internal Server Error)"
        );
    }

    #[tokio::test]
    async fn token_providers_list_status_and_delete_through_their_own_route() {
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let notion = format!("/app/api/firms/{FIRM}/secrets/notion");
        Mock::given(method("GET"))
            .and(path(notion.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "runtime_kms_configured": false,
                "active": { "version": 2, "updated_at": "2026-12-01T00:00:00Z" }
            })))
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(notion.as_str()))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;

        let list = ["list", "--provider", "notion"];
        assert_eq!(command(&base, &list).run().await, ExitCode::SUCCESS);
        let delete = ["delete", "--provider", "notion"];
        assert_eq!(command(&base, &delete).run().await, ExitCode::SUCCESS);
        let set = ["set", "--provider", "notion"];
        assert_eq!(
            command(&base, &set)
                .execute()
                .await
                .unwrap_err()
                .to_string(),
            "configure the deployment runtime encryption key before setting a Notion token"
        );
    }

    #[tokio::test]
    async fn token_provider_refusals_name_the_provider() {
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let slack = format!("/app/api/firms/{FIRM}/secrets/slack");
        Mock::given(method("GET"))
            .and(path(slack.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "runtime_kms_configured": true, "active": null
            })))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(slack.as_str()))
            .respond_with(ResponseTemplate::new(409))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(slack.as_str()))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let delete = ["delete", "--provider", "slack"];
        assert_eq!(
            command(&base, &delete)
                .execute()
                .await
                .unwrap_err()
                .to_string(),
            "Firm Slack credential operation refused (409 Conflict)"
        );
        assert_eq!(
            command(&base, &delete)
                .execute()
                .await
                .unwrap_err()
                .to_string(),
            "read Firm Slack credential metadata refused (404 Not Found)"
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

    /// The value arrives on standard input, so the verbs run in a process
    /// whose standard input is a file.
    #[tokio::test]
    async fn a_piped_key_is_stored_and_an_empty_pipe_is_refused() {
        const SELECTED: &str = "NAVIGATOR_ISOLATED_TEST";
        let name = concat!(
            module_path!(),
            "::a_piped_key_is_stored_and_an_empty_pipe_is_refused"
        );
        let (_, name) = name.split_once("::").unwrap();
        if std::env::var(SELECTED).is_err() {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("input");
            std::fs::write(&input, "sk_test_example\n").unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(SELECTED, name)
                .stdin(std::fs::File::open(&input).unwrap())
                .output()
                .unwrap();
            assert!(child.status.success());
            return;
        }
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let secrets = format!("/app/api/firms/{FIRM}/secrets");
        Mock::given(method("GET"))
            .and(path(secrets.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "mode": "sandbox", "keys": []
            })))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{secrets}/slack")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "runtime_kms_configured": true, "active": null
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(format!("{secrets}/stripe/operating/secret/sandbox")))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let stripe = ["set", "--provider", "stripe", "--account", "operating"];
        let stripe = [&stripe[..], &["--kind", "secret", "--mode", "sandbox"]].concat();
        assert_eq!(command(&base, &stripe).run().await, ExitCode::SUCCESS);
        let slack = command(&base, &["set", "--provider", "slack"]);
        let error = slack.execute().await.unwrap_err();
        assert_eq!(error.to_string(), "Slack token is empty");
    }

    #[tokio::test]
    async fn a_secret_typed_at_a_terminal_is_refused_unread() {
        if crate::test_paths::run_on_terminal(
            concat!(
                module_path!(),
                "::a_secret_typed_at_a_terminal_is_refused_unread"
            ),
            "",
        ) {
            return;
        }
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let metadata = json!({
            "mode": "sandbox", "keys": [], "runtime_kms_configured": true, "active": null
        });
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(metadata))
            .with_priority(6)
            .mount(&server)
            .await;
        let key = ["--account", "operating", "--kind", "secret"];
        let stripe = ["set", "--provider", "stripe", "--mode", "sandbox"];
        let stripe = [&stripe[..], &key[..]].concat();
        for (args, refusal) in [
            (&stripe[..], "pipe the Stripe key into standard input"),
            (
                &["set", "--provider", "slack"],
                "pipe the Slack token into standard input",
            ),
        ] {
            let error = command(&base, args).execute().await.unwrap_err();
            assert_eq!(error.to_string(), refusal);
        }
    }

    #[tokio::test]
    async fn the_firm_verbs_reach_the_credential_commands() {
        let command = command("http://127.0.0.1:1", &["list"]);
        let _login = crate::test_paths::stored_login("http://127.0.0.1:1");
        let code = super::super::run_firm(super::super::SiteFirmCmd::Secret(command)).await;
        assert_eq!(code, ExitCode::FAILURE);
    }

    /// A token arrives only on standard input and travels in the request body.
    #[tokio::test]
    async fn a_piped_token_is_stored_through_its_own_route() {
        const SELECTED: &str = "NAVIGATOR_ISOLATED_TEST";
        let name = concat!(
            module_path!(),
            "::a_piped_token_is_stored_through_its_own_route"
        );
        let (_, name) = name.split_once("::").unwrap();
        if std::env::var(SELECTED).is_err() {
            let dir = tempfile::tempdir().unwrap();
            let input = dir.path().join("input");
            std::fs::write(&input, "synthetic\n").unwrap();
            let child = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(SELECTED, name)
                .stdin(std::fs::File::open(&input).unwrap())
                .output()
                .unwrap();
            assert!(child.status.success());
            return;
        }
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let notion = format!("/app/api/firms/{FIRM}/secrets/notion");
        Mock::given(method("GET"))
            .and(path(notion.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "runtime_kms_configured": true, "active": null
            })))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path(notion.as_str()))
            .and(wiremock::matchers::body_string("synthetic"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        let set = command(&base, &["set", "--provider", "notion"]);
        set.execute().await.unwrap();
    }

    #[test]
    fn a_credential_that_is_not_text_is_refused() {
        let error = read_secret(&[0xff_u8, 0xfe][..], "Slack token").unwrap_err();
        assert_eq!(error.to_string(), "read Slack token from standard input");
    }

    #[tokio::test]
    async fn each_stripe_account_has_its_own_route_and_unreadable_metadata_is_named() {
        let server = firm_directory().await;
        let base = server.uri();
        let _login = crate::test_paths::stored_login(&base);
        let secrets = format!("/app/api/firms/{FIRM}/secrets");
        Mock::given(method("GET"))
            .and(path(secrets.as_str()))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "mode": "sandbox", "keys": []
            })))
            .mount(&server)
            .await;
        for account in ["california", "washington"] {
            Mock::given(method("DELETE"))
                .and(path(format!("{secrets}/stripe/{account}/secret/sandbox")))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
            let delete = ["delete", "--provider", "stripe", "--account", account];
            let delete = [&delete[..], &["--kind", "secret", "--mode", "sandbox"]].concat();
            command(&base, &delete).execute().await.unwrap();
        }
        Mock::given(method("GET"))
            .and(path(format!("{secrets}/slack")))
            .respond_with(ResponseTemplate::new(200).set_body_string("not metadata"))
            .mount(&server)
            .await;
        let list = command(&base, &["list", "--provider", "slack"]);
        let error = list.execute().await.unwrap_err();
        assert_eq!(error.to_string(), "read Slack status");
    }
}
