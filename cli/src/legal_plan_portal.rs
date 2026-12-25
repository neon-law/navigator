//! `navigator legal-plans --firm <firm> portal --plan <plan>`: one sign-in
//! entry point for the ARAG and `LegalEASE` provider portals (LAW-663).
//!
//! Navigator keeps a binding per Firm plan: the provider, the account, the
//! exact approved origins, and an opaque credential reference. The password
//! lives only in the macOS Keychain, as an Internet password scoped to each
//! approved origin's host, which is where the browser's password manager
//! offers it for autofill. The lawyer types the password at a hidden terminal
//! prompt; it never appears in arguments, standard output, logs, or Git.
//! Navigator never reads the password back.
use std::path::PathBuf;

use anyhow::{anyhow, bail, Context, Result};
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Subcommand)]
pub enum Action {
    /// Open the provider's sign-in page, sign in, then save that account's
    /// password to the macOS Keychain at a hidden prompt.
    Enroll {
        /// The portal username you signed in with.
        #[arg(long)]
        account: String,
        /// An exact approved https origin. Repeat for each. Defaults to the
        /// origin of the plan's portal URL.
        #[arg(long)]
        origin: Vec<String>,
        /// Replace a saved credential, for example after a password rotation.
        #[arg(long)]
        replace: bool,
    },
    /// Open the provider portal in your browser. A valid browser session is
    /// reused; when the portal asks you to sign in, your password manager
    /// offers the saved account on approved origins only.
    Open {
        /// The account you expect to sign in with; refused when it is not the
        /// saved one.
        #[arg(long)]
        account: Option<String>,
    },
    /// Show the saved binding and whether the Keychain holds its credential.
    Status,
}

/// One Firm plan's sign-in binding. Holds no secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    pub firm: Uuid,
    pub plan_id: Uuid,
    pub plan: String,
    pub provider: String,
    pub account: String,
    pub origins: Vec<String>,
    pub credential_ref: String,
}

/// Where a credential's secret lives. The Keychain in use; memory in tests.
pub trait Vault {
    fn exists(&self, host: &str, account: &str) -> Result<bool>;
    fn save(&self, host: &str, account: &str, secret: &str) -> Result<()>;
}

/// The lawyer's terminal, or a script in tests.
pub trait Prompt {
    fn secret(&mut self, prompt: &str) -> Result<String>;
    fn confirm(&mut self, prompt: &str) -> Result<bool>;
}

/// The plan row `list` returns, as the portal needs it.
pub struct Plan {
    pub id: Uuid,
    pub name: String,
    pub portal: Option<String>,
}

fn provider(plan: &str) -> &'static str {
    let words = plan.to_ascii_lowercase();
    if words
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == "arag")
    {
        "arag"
    } else if words.contains("legalease") || words.contains("legal ease") {
        "legal_ease"
    } else {
        "other"
    }
}

/// The exact origin of an https URL with no credentials in it.
fn origin(value: &str) -> Result<(String, String)> {
    let url = reqwest::Url::parse(value.trim()).with_context(|| format!("parse {value}"))?;
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    if url.scheme() != "https"
        || host.is_empty()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        bail!("{value} is not an https origin");
    }
    Ok((url.origin().ascii_serialization(), host))
}

fn credential_ref(origins: &[String], account: &str) -> String {
    format!("keychain:internet-password:{}#{account}", origins.join(","))
}

/// The binding store: `NAVIGATOR_PLAN_PORTALS_FILE`, else
/// `~/.navigator-plan-portals.json`, mode 0600.
pub struct Bindings {
    path: PathBuf,
}

impl Bindings {
    #[must_use]
    pub fn default_location() -> Self {
        let path = std::env::var_os("NAVIGATOR_PLAN_PORTALS_FILE")
            .filter(|path| !path.is_empty())
            .map_or_else(
                || {
                    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()))
                        .join(".navigator-plan-portals.json")
                },
                PathBuf::from,
            );
        Self { path }
    }

    fn read(&self) -> Result<Vec<Binding>> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("read {}", self.path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(error).with_context(|| format!("read {}", self.path.display())),
        }
    }

    fn find(&self, firm: Uuid, plan: Uuid) -> Result<Option<Binding>> {
        Ok(self
            .read()?
            .into_iter()
            .find(|binding| binding.firm == firm && binding.plan_id == plan))
    }

    fn store(&self, binding: Binding) -> Result<()> {
        let mut all = self.read()?;
        all.retain(|other| !(other.firm == binding.firm && other.plan_id == binding.plan_id));
        all.push(binding);
        let bytes = serde_json::to_vec_pretty(&all)?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options
            .open(&self.path)
            .with_context(|| format!("write {}", self.path.display()))?;
        std::io::Write::write_all(&mut file, &bytes)?;
        Ok(())
    }
}

fn hosts(origins: &[String]) -> Result<Vec<String>> {
    origins
        .iter()
        .map(|value| origin(value).map(|(_, host)| host))
        .collect()
}

/// Whether the saved account may be offered on `url`: only on an approved
/// origin, only for the bound account, and only when the Keychain holds it.
///
/// # Errors
/// Names the reason the fields stay empty.
pub fn autofill_account<'a>(
    binding: &'a Binding,
    vault: &dyn Vault,
    url: &str,
    expected: Option<&str>,
) -> Result<&'a str> {
    let (requested, host) = origin(url)?;
    if !binding.origins.contains(&requested) {
        bail!(
            "{requested} is not an approved origin for {}; the saved account is not offered",
            binding.plan
        );
    }
    if expected.is_some_and(|expected| !expected.eq_ignore_ascii_case(&binding.account)) {
        bail!(
            "the saved {} account is a different account; re-enroll with --replace to change it",
            binding.plan
        );
    }
    if !vault.exists(&host, &binding.account)? {
        bail!(
            "the Keychain holds no {} credential for the enrolled account at {host}; run `portal enroll`",
            binding.plan
        );
    }
    Ok(&binding.account)
}

#[allow(clippy::too_many_lines)] // One match keeps each action's origin and account checks visible.
/// Run one portal action. `open` opens a URL in the lawyer's browser.
///
/// # Errors
/// A refused origin, a mismatched account, a missing credential, or a
/// cancelled replacement.
pub fn run(
    firm: Uuid,
    plan: &Plan,
    action: Action,
    bindings: &Bindings,
    vault: &dyn Vault,
    prompt: &mut dyn Prompt,
    open: &dyn Fn(&str),
) -> Result<Value> {
    let saved = bindings.find(firm, plan.id)?;
    match action {
        Action::Status => {
            let Some(binding) = saved else {
                return Ok(json!({"plan": plan.name, "enrolled": false}));
            };
            let stored = hosts(&binding.origins)?
                .iter()
                .map(|host| vault.exists(host, &binding.account))
                .collect::<Result<Vec<_>>>()?;
            Ok(json!({
                "plan": binding.plan, "provider": binding.provider, "account": binding.account,
                "origins": binding.origins, "credential_ref": binding.credential_ref,
                "enrolled": true, "keychain": stored.iter().all(|stored| *stored),
            }))
        }
        Action::Open { account } => {
            let binding = saved.ok_or_else(|| {
                anyhow!(
                    "no saved sign-in for {}; run `portal enroll` first",
                    plan.name
                )
            })?;
            let url = plan
                .portal
                .clone()
                .unwrap_or_else(|| binding.origins[0].clone());
            let offered = autofill_account(&binding, vault, &url, account.as_deref())?;
            open(&url);
            eprintln!(
                "navigator: opened {url}. If it asks you to sign in, choose the enrolled account \
                 from your password manager; it is offered only on {}. Complete any MFA or CAPTCHA \
                 yourself.",
                binding.origins.join(", ")
            );
            Ok(json!({"plan": binding.plan, "opened": url, "account": offered}))
        }
        Action::Enroll {
            account,
            origin: given,
            replace,
        } => {
            let account = account.trim().to_owned();
            if account.is_empty() || account.chars().any(char::is_control) {
                bail!("enter the portal username you signed in with");
            }
            let given = if given.is_empty() {
                vec![plan
                    .portal
                    .clone()
                    .ok_or_else(|| anyhow!("{} has no portal URL; pass --origin", plan.name))?]
            } else {
                given
            };
            let mut origins = given
                .iter()
                .map(|value| origin(value).map(|(origin, _)| origin))
                .collect::<Result<Vec<_>>>()?;
            origins.sort();
            origins.dedup();
            let approved = hosts(&origins)?;
            let existing = match &saved {
                Some(binding) => hosts(&binding.origins)?
                    .iter()
                    .any(|host| vault.exists(host, &binding.account).unwrap_or(false)),
                None => false,
            } || approved
                .iter()
                .any(|host| vault.exists(host, &account).unwrap_or(false));
            if existing {
                if !replace {
                    bail!(
                        "a {} credential is already saved; pass --replace to rotate it",
                        plan.name
                    );
                }
                if !prompt.confirm(&format!(
                    "Replace the saved {} credential? Type yes: ",
                    plan.name
                ))? {
                    bail!("replacement cancelled; the saved credential is unchanged");
                }
            }
            open(&plan.portal.clone().unwrap_or_else(|| origins[0].clone()));
            eprintln!(
                "navigator: sign in to {} in your browser, including any MFA or CAPTCHA. Then \
                 enter the same password here.",
                plan.name
            );
            let secret =
                prompt.secret(&format!("{} password for {account} (hidden): ", plan.name))?;
            if secret.is_empty() {
                bail!("no password entered; nothing was saved");
            }
            if prompt.secret("Enter it again (hidden): ")? != secret {
                bail!("the passwords differ; nothing was saved");
            }
            for host in &approved {
                vault.save(host, &account, &secret)?;
            }
            drop(secret);
            let binding = Binding {
                firm,
                plan_id: plan.id,
                plan: plan.name.clone(),
                provider: provider(&plan.name).to_owned(),
                credential_ref: credential_ref(&origins, &account),
                account,
                origins,
            };
            bindings.store(binding.clone())?;
            Ok(json!({
                "plan": binding.plan, "provider": binding.provider, "account": binding.account,
                "origins": binding.origins, "credential_ref": binding.credential_ref,
                "replaced": existing,
            }))
        }
    }
}

/// The macOS Keychain: one Internet password per approved host and account.
pub struct Keychain;

#[cfg(target_os = "macos")]
impl Vault for Keychain {
    fn exists(&self, host: &str, account: &str) -> Result<bool> {
        use security_framework::passwords::get_internet_password;
        use security_framework_sys::keychain::{SecAuthenticationType, SecProtocolType};
        /// `errSecItemNotFound`.
        const ITEM_NOT_FOUND: i32 = -25300;
        match get_internet_password(
            host,
            None,
            account,
            "",
            None,
            SecProtocolType::HTTPS,
            SecAuthenticationType::HTMLForm,
        ) {
            Ok(_) => Ok(true),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(false),
            Err(error) => Err(anyhow!("read the Keychain item for {host}: {error}")),
        }
    }

    fn save(&self, host: &str, account: &str, secret: &str) -> Result<()> {
        use security_framework::passwords::set_internet_password;
        use security_framework_sys::keychain::{SecAuthenticationType, SecProtocolType};
        set_internet_password(
            host,
            None,
            account,
            "",
            None,
            SecProtocolType::HTTPS,
            SecAuthenticationType::HTMLForm,
            secret.as_bytes(),
        )
        .map_err(|error| anyhow!("write the Keychain item for {host}: {error}"))
    }
}

#[cfg(not(target_os = "macos"))]
impl Vault for Keychain {
    fn exists(&self, _host: &str, _account: &str) -> Result<bool> {
        Err(anyhow!(
            "provider portal sign-in is supported only on macOS"
        ))
    }

    fn save(&self, _host: &str, _account: &str, _secret: &str) -> Result<()> {
        Err(anyhow!(
            "provider portal sign-in is supported only on macOS"
        ))
    }
}

/// The controlling terminal; never a pipe.
pub struct Terminal;

impl Prompt for Terminal {
    fn secret(&mut self, prompt: &str) -> Result<String> {
        crate::mail::prompt_hidden(prompt)
    }

    fn confirm(&mut self, prompt: &str) -> Result<bool> {
        confirm_on(
            &crate::mail::open_terminal(crate::mail::CONTROLLING_TERMINAL)?,
            prompt,
        )
    }
}

fn confirm_on(tty: &std::fs::File, prompt: &str) -> Result<bool> {
    use std::io::{BufRead as _, Write as _};
    let mut writer = tty;
    writer.write_all(prompt.as_bytes())?;
    writer.flush()?;
    let mut line = String::new();
    std::io::BufReader::new(tty).read_line(&mut line)?;
    Ok(line.trim().eq_ignore_ascii_case("yes"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct Memory(RefCell<BTreeMap<(String, String), String>>);

    impl Vault for Memory {
        fn exists(&self, host: &str, account: &str) -> Result<bool> {
            Ok(self.0.borrow().contains_key(&(host.into(), account.into())))
        }
        fn save(&self, host: &str, account: &str, secret: &str) -> Result<()> {
            self.0
                .borrow_mut()
                .insert((host.into(), account.into()), secret.into());
            Ok(())
        }
    }

    struct Script(Vec<String>, bool);

    impl Prompt for Script {
        fn secret(&mut self, _prompt: &str) -> Result<String> {
            Ok(self.0.remove(0))
        }
        fn confirm(&mut self, _prompt: &str) -> Result<bool> {
            Ok(self.1)
        }
    }

    fn plan() -> Plan {
        Plan {
            id: Uuid::max(),
            name: "ARAG".into(),
            portal: Some("https://portal.example.test/account".into()),
        }
    }

    fn enroll(account: &str, replace: bool) -> Action {
        Action::Enroll {
            account: account.into(),
            origin: Vec::new(),
            replace,
        }
    }

    #[test]
    fn enrollment_saves_only_a_reference_and_reuse_offers_the_bound_account_on_its_origin() {
        let dir = tempfile::tempdir().unwrap();
        let bindings = Bindings {
            path: dir.path().join("portals.json"),
        };
        let vault = Memory::default();
        let opened = RefCell::new(Vec::new());
        let open = |url: &str| opened.borrow_mut().push(url.to_owned());
        let secret = "synthetic-password-1";
        let mut prompt = Script(vec![secret.into(), secret.into()], false);
        let enrolled = run(
            Uuid::nil(),
            &plan(),
            enroll("synthetic-user", false),
            &bindings,
            &vault,
            &mut prompt,
            &open,
        )
        .unwrap();
        assert_eq!(enrolled["provider"], "arag");
        assert_eq!(enrolled["origins"], json!(["https://portal.example.test"]));
        assert!(!enrolled.to_string().contains(secret));
        let file = std::fs::read_to_string(&bindings.path).unwrap();
        assert!(!file.contains(secret), "the binding holds no secret");
        #[cfg(unix)]
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(
                &std::fs::metadata(&bindings.path).unwrap().permissions()
            ) & 0o777,
            0o600
        );

        let reopened = run(
            Uuid::nil(),
            &plan(),
            Action::Open { account: None },
            &bindings,
            &vault,
            &mut prompt,
            &open,
        )
        .unwrap();
        assert_eq!(reopened["account"], "synthetic-user");
        assert_eq!(opened.borrow().len(), 2);
        let status = run(
            Uuid::nil(),
            &plan(),
            Action::Status,
            &bindings,
            &vault,
            &mut prompt,
            &open,
        )
        .unwrap();
        assert_eq!(status["keychain"], true);
    }

    #[test]
    fn a_wrong_origin_or_a_mismatched_account_leaves_the_fields_empty() {
        let vault = Memory::default();
        vault
            .save("portal.example.test", "synthetic-user", "synthetic")
            .unwrap();
        let binding = Binding {
            firm: Uuid::nil(),
            plan_id: Uuid::max(),
            plan: "ARAG".into(),
            provider: "arag".into(),
            account: "synthetic-user".into(),
            origins: vec!["https://portal.example.test".into()],
            credential_ref: String::new(),
        };
        assert!(
            autofill_account(&binding, &vault, "https://portal.example.test/login", None).is_ok()
        );
        for url in [
            "https://portal.example.test.attacker.test/login",
            "http://portal.example.test/login",
            "https://user@portal.example.test/login",
        ] {
            assert!(
                autofill_account(&binding, &vault, url, None).is_err(),
                "{url}"
            );
        }
        let mismatch = autofill_account(
            &binding,
            &vault,
            "https://portal.example.test/",
            Some("other-user"),
        );
        assert!(mismatch.unwrap_err().to_string().contains("re-enroll"));
        let empty = Memory::default();
        assert!(autofill_account(&binding, &empty, "https://portal.example.test/", None).is_err());
    }

    fn no_browser(_: &str) {}

    #[test]
    fn a_rotated_password_needs_replace_and_the_lawyers_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let bindings = Bindings {
            path: dir.path().join("portals.json"),
        };
        let vault = Memory::default();
        let mut first = Script(vec!["synthetic-1".into(), "synthetic-1".into()], false);
        run(
            Uuid::nil(),
            &plan(),
            enroll("synthetic-user", false),
            &bindings,
            &vault,
            &mut first,
            &no_browser,
        )
        .unwrap();
        let refused = run(
            Uuid::nil(),
            &plan(),
            enroll("synthetic-user", false),
            &bindings,
            &vault,
            &mut first,
            &no_browser,
        );
        assert!(refused.unwrap_err().to_string().contains("--replace"));
        let mut declined = Script(Vec::new(), false);
        assert!(run(
            Uuid::nil(),
            &plan(),
            enroll("synthetic-user", true),
            &bindings,
            &vault,
            &mut declined,
            &no_browser
        )
        .is_err());
        let mut typo = Script(vec!["synthetic-2".into(), "synthetic-3".into()], true);
        assert!(run(
            Uuid::nil(),
            &plan(),
            enroll("synthetic-user", true),
            &bindings,
            &vault,
            &mut typo,
            &no_browser
        )
        .is_err());
        assert_eq!(vault.0.borrow().values().next().unwrap(), "synthetic-1");
        let mut rotated = Script(vec!["synthetic-2".into(), "synthetic-2".into()], true);
        let replaced = run(
            Uuid::nil(),
            &plan(),
            enroll("synthetic-user", true),
            &bindings,
            &vault,
            &mut rotated,
            &no_browser,
        )
        .unwrap();
        assert_eq!(replaced["replaced"], true);
        assert_eq!(vault.0.borrow().values().next().unwrap(), "synthetic-2");
    }

    /// A pseudo-terminal, so the confirmation is read as the lawyer types it.
    #[test]
    fn only_a_typed_yes_confirms_a_replacement() {
        use std::io::Write as _;
        let pty = nix::pty::openpty(None, None).unwrap();
        let tty = std::fs::File::from(pty.slave);
        let mut lawyer = std::fs::File::from(pty.master);
        for (typed, confirmed) in [
            ("yes\n", true),
            ("YES\n", true),
            ("y\n", false),
            ("\n", false),
        ] {
            lawyer.write_all(typed.as_bytes()).unwrap();
            assert_eq!(confirm_on(&tty, "Replace? ").unwrap(), confirmed);
        }
    }

    /// Neither question reads a pipe when no terminal controls the command,
    /// and the binding file falls back to the working directory.
    #[test]
    fn a_command_without_a_terminal_or_a_home_asks_nothing() {
        if crate::test_paths::run_in_subprocess(concat!(
            module_path!(),
            "::a_command_without_a_terminal_or_a_home_asks_nothing"
        )) {
            return;
        }
        rustix::process::setsid().unwrap();
        for error in [
            Terminal.secret("Password: ").unwrap_err(),
            Terminal.confirm("Replace? ").unwrap_err(),
        ] {
            assert!(error.to_string().contains("no terminal"), "{error}");
        }
        // Once a terminal controls the command, the replacement is confirmed on it.
        let pty = nix::pty::openpty(None, None).unwrap();
        rustix::process::ioctl_tiocsctty(&pty.slave).unwrap();
        // Closing this end hangs up the terminal and ends the process it controls, so it stays open until the exit.
        let mut lawyer = std::mem::ManuallyDrop::new(std::fs::File::from(pty.master));
        std::io::Write::write_all(&mut *lawyer, b"yes\n").unwrap();
        assert!(Terminal.confirm("Replace? ").unwrap());
        std::env::remove_var("NAVIGATOR_PLAN_PORTALS_FILE");
        std::env::remove_var("HOME");
        assert_eq!(
            Bindings::default_location().path,
            PathBuf::from("./.navigator-plan-portals.json")
        );
    }

    #[test]
    fn the_provider_follows_the_plan_name() {
        assert_eq!(provider("ARAG Advantage"), "arag");
        assert_eq!(provider("LegalEASE"), "legal_ease");
        assert_eq!(provider("Legal Ease Family"), "legal_ease");
        assert_eq!(provider("Statewide Legal"), "other");
    }

    #[test]
    fn an_https_origin_rejects_credentials_and_http() {
        assert_eq!(
            origin("https://portal.example.test/account").unwrap(),
            (
                "https://portal.example.test".into(),
                "portal.example.test".into()
            )
        );
        for value in [
            "http://portal.example.test",
            "https://user@portal.example.test",
            "https://user:secret@portal.example.test",
            "not-a-url",
        ] {
            assert!(origin(value).is_err(), "{value}");
        }
    }

    #[test]
    fn status_without_enrollment_and_open_without_a_binding_name_the_gap() {
        let dir = tempfile::tempdir().unwrap();
        let bindings = Bindings {
            path: dir.path().join("portals.json"),
        };
        let vault = Memory::default();
        let mut prompt = Script(Vec::new(), false);
        let status = run(
            Uuid::nil(),
            &plan(),
            Action::Status,
            &bindings,
            &vault,
            &mut prompt,
            &no_browser,
        )
        .unwrap();
        assert_eq!(status["enrolled"], false);
        let opened = run(
            Uuid::nil(),
            &plan(),
            Action::Open { account: None },
            &bindings,
            &vault,
            &mut prompt,
            &no_browser,
        );
        assert!(opened.unwrap_err().to_string().contains("portal enroll"));
        let empty = run(
            Uuid::nil(),
            &plan(),
            enroll("  ", false),
            &bindings,
            &vault,
            &mut prompt,
            &no_browser,
        );
        assert!(empty.unwrap_err().to_string().contains("username"));
        let no_portal = Plan {
            portal: None,
            ..plan()
        };
        let missing_origin = run(
            Uuid::nil(),
            &no_portal,
            enroll("synthetic-user", false),
            &bindings,
            &vault,
            &mut prompt,
            &no_browser,
        );
        assert!(missing_origin
            .unwrap_err()
            .to_string()
            .contains("pass --origin"));
    }

    #[test]
    fn an_unreadable_or_unwritable_binding_file_fails_and_an_empty_password_saves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Memory::default();
        let opened = RefCell::new(Vec::new());
        let open = |url: &str| opened.borrow_mut().push(url.to_owned());
        let no_portal = Plan {
            portal: None,
            ..plan()
        };
        let given = |account: &str| Action::Enroll {
            account: account.into(),
            origin: vec!["https://portal.example.test/sign-in".into()],
            replace: false,
        };

        let garbled = Bindings {
            path: dir.path().join("garbled.json"),
        };
        std::fs::write(&garbled.path, "not json").unwrap();
        let mut prompt = Script(Vec::new(), false);
        let status = run(
            Uuid::nil(),
            &plan(),
            Action::Status,
            &garbled,
            &vault,
            &mut prompt,
            &open,
        );
        assert!(format!("{:#}", status.unwrap_err()).contains("garbled.json"));
        let folder = Bindings {
            path: dir.path().to_path_buf(),
        };
        assert!(folder.find(Uuid::nil(), Uuid::max()).is_err());

        let bindings = Bindings {
            path: dir.path().join("portals.json"),
        };
        let mut blank = Script(vec![String::new()], false);
        let empty = run(
            Uuid::nil(),
            &no_portal,
            given("synthetic-user"),
            &bindings,
            &vault,
            &mut blank,
            &open,
        );
        assert!(empty.unwrap_err().to_string().contains("nothing was saved"));
        assert!(vault.0.borrow().is_empty());
        assert!(!bindings.path.exists());

        let unwritable = Bindings {
            path: dir.path().join("missing").join("portals.json"),
        };
        let mut typed = Script(vec!["synthetic-1".into(), "synthetic-1".into()], false);
        let unsaved = run(
            Uuid::nil(),
            &no_portal,
            given("synthetic-user"),
            &unwritable,
            &vault,
            &mut typed,
            &open,
        );
        assert!(format!("{:#}", unsaved.unwrap_err()).starts_with("write "));

        let mut typed = Script(vec!["synthetic-1".into(), "synthetic-1".into()], true);
        run(
            Uuid::nil(),
            &no_portal,
            Action::Enroll {
                account: "synthetic-user".into(),
                origin: vec!["https://portal.example.test/sign-in".into()],
                replace: true,
            },
            &bindings,
            &vault,
            &mut typed,
            &open,
        )
        .unwrap();
        let reopened = run(
            Uuid::nil(),
            &no_portal,
            Action::Open { account: None },
            &bindings,
            &vault,
            &mut typed,
            &open,
        )
        .unwrap();
        assert_eq!(reopened["opened"], "https://portal.example.test");
        assert_eq!(opened.borrow().len(), 4);
    }

    #[test]
    fn the_binding_file_follows_the_environment_override() {
        std::env::set_var("NAVIGATOR_PLAN_PORTALS_FILE", "/synthetic/portals.json");
        let path = Bindings::default_location().path;
        std::env::remove_var("NAVIGATOR_PLAN_PORTALS_FILE");
        assert_eq!(path, PathBuf::from("/synthetic/portals.json"));
    }

    #[test]
    fn default_location_is_the_home_plan_portals_file() {
        let path = Bindings::default_location().path;
        assert!(path.ends_with(".navigator-plan-portals.json"), "{path:?}");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn provider_portal_sign_in_is_macos_only() {
        let error = Keychain
            .exists("portal.example.test", "synthetic-user")
            .unwrap_err()
            .to_string();
        assert!(error.contains("macOS"));
        assert!(Keychain
            .save("portal.example.test", "synthetic-user", "synthetic")
            .is_err());
    }
}
