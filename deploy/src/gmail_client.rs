//! Operator-only Secret Manager provisioning for Navigator's local OAuth client.
use anyhow::{anyhow, Result};
use std::time::Duration;
const CLIENT_SECRET_SERVICE: &str = cli::mail::CLIENT_SECRET_SERVICE;
const PROVISIONING_DOC: &str = "docs/mail-cli.md#provision-gmail-for-navigator-mail";
struct GcpSecret {
    project: String,
    secret: String,
}

pub async fn provision(project: String, secret: String, client_id: &str) -> Result<()> {
    provision_with(
        GcpSecret { project, secret },
        client_id,
        std::ffi::OsStr::new("gcloud"),
        cli::mail::provision_oauth_client_secret,
    )
    .await
}

async fn provision_with(
    source: GcpSecret,
    client_id: &str,
    gcloud: &std::ffi::OsStr,
    keychain: fn(&str, &str) -> Result<()>,
) -> Result<()> {
    for value in [&source.project, &source.secret] {
        if value.is_empty()
            || value.starts_with('-')
            || !value
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err(anyhow!(
                "GCP project and secret must be nonempty resource identifiers"
            ));
        }
    }
    let fetch = fetch_gcp_secret_with(&source, gcloud);
    store_gcp_client_secret(client_id, fetch, |_, account, value| {
        keychain(account, value)
    })
    .await?;
    println!("OAuth client secret provisioned in Navigator's Keychain storage.");
    Ok(())
}

async fn fetch_gcp_secret_with(source: &GcpSecret, program: &std::ffi::OsStr) -> Result<String> {
    fetch_gcp_secret_with_timeout(source, program, Duration::from_secs(60)).await
}

async fn fetch_gcp_secret_with_timeout(
    source: &GcpSecret,
    program: &std::ffi::OsStr,
    timeout: Duration,
) -> Result<String> {
    let output = tokio::time::timeout(
        timeout,
        tokio::process::Command::new(program)
            .args([
                "secrets",
                "versions",
                "access",
                "latest",
                "--quiet",
                "--verbosity=error",
                "--project",
                &source.project,
                "--secret",
                &source.secret,
            ])
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .map_err(|_| anyhow!("GCP client secret lookup timed out"))?
    .map_err(|_| anyhow!("cannot run gcloud; install it and run gcloud auth login"))?;
    gcp_secret_result(output.status.success(), &output.stdout, &output.stderr)
}

fn gcp_secret_result(success: bool, stdout: &[u8], stderr: &[u8]) -> Result<String> {
    if !success {
        let diagnostic = String::from_utf8_lossy(stderr);
        let message = if diagnostic.contains("PERMISSION_DENIED") || diagnostic.contains("403") {
            "GCP client secret access denied; check membership in the lawyers group and its Secret Manager permissions"
        } else if diagnostic.contains("NOT_FOUND") || diagnostic.contains("404") {
            "GCP client secret not found; check the configured project, secret and latest version"
        } else {
            "GCP client secret lookup failed; check gcloud authentication and Secret Manager access"
        };
        return Err(anyhow!("{message} (see {PROVISIONING_DOC})"));
    }
    let secret = std::str::from_utf8(stdout)
        .map_err(|_| anyhow!("GCP client secret is not UTF-8"))?
        .trim();
    if secret.is_empty() {
        return Err(anyhow!("GCP client secret is empty; nothing was stored"));
    }
    Ok(secret.to_owned())
}

async fn store_gcp_client_secret(
    client_id: &str,
    fetch: impl std::future::Future<Output = Result<String>>,
    store: impl FnOnce(&str, &str, &str) -> Result<()>,
) -> Result<String> {
    let secret = fetch.await?;
    store(CLIENT_SECRET_SERVICE, client_id, &secret)?;
    Ok(secret)
}

#[cfg(test)]
mod gcp_tests {
    use super::*;

    type Written = std::cell::RefCell<Vec<[String; 3]>>;

    /// A Keychain that records each service, account and secret it is asked to hold.
    fn keychain(written: &Written) -> impl Fn(&str, &str, &str) -> Result<()> + '_ {
        |service, account, secret| {
            let entry = [service, account, secret].map(str::to_owned);
            written.borrow_mut().push(entry);
            Ok(())
        }
    }

    #[tokio::test]
    async fn provisioning_refuses_a_malformed_project_or_secret_before_any_fetch() {
        for (project, secret) in [
            ("", "oauth-client"),
            ("-flag", "oauth-client"),
            ("example-project", "secret/with/slashes"),
            ("example project", "oauth-client"),
        ] {
            let error = provision(project.into(), secret.into(), "client-id.example.test")
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "GCP project and secret must be nonempty resource identifiers",
            );
        }
    }

    #[test]
    fn gcp_secret_errors_distinguish_denied_and_missing_without_provider_output() {
        for (message, expected) in [
            ("PERMISSION_DENIED private-marker", "lawyers group"),
            ("NOT_FOUND private-marker", "not found"),
            ("unknown private-marker", "failed"),
        ] {
            let error = gcp_secret_result(false, b"private-secret", message.as_bytes())
                .unwrap_err()
                .to_string();
            assert!(error.contains(expected), "{error}");
            assert!(
                error.contains("docs/mail-cli.md#provision-gmail-for-navigator-mail"),
                "{error}"
            );
            assert!(!error.contains("private-marker"));
            assert!(!error.contains("private-secret"));
        }
        assert_eq!(
            gcp_secret_result(true, b" synthetic-secret\n", b"").unwrap(),
            "synthetic-secret"
        );
        assert!(gcp_secret_result(true, b"  ", b"").is_err());
        assert!(gcp_secret_result(true, &[255], b"").is_err());
    }
    #[tokio::test]
    async fn gcp_lookup_captures_bytes_and_stores_them_before_login() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("fake-gcloud");
        std::fs::write(&program, r#"#!/bin/sh
[ "$*" = "secrets versions access latest --quiet --verbosity=error --project example-mail --secret shared-client" ] || exit 2
printf 'synthetic-secret\n'
"#).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = GcpSecret {
            project: "example-mail".into(),
            secret: "shared-client".into(),
        };
        let written = Written::default();
        let secret = store_gcp_client_secret(
            "test-client",
            fetch_gcp_secret_with(&source, program.as_os_str()),
            keychain(&written),
        )
        .await
        .unwrap();
        assert_eq!(secret, "synthetic-secret");
        let stored = [CLIENT_SECRET_SERVICE, "test-client", "synthetic-secret"].map(str::to_owned);
        assert_eq!(*written.borrow(), [stored]);
        assert!(store_gcp_client_secret(
            "test-client",
            async { Err(anyhow!("denied")) },
            keychain(&written)
        )
        .await
        .is_err());
        assert_eq!(written.borrow().len(), 1, "a failed fetch writes nothing");
        assert!(store_gcp_client_secret(
            "test-client",
            async { Ok("synthetic".into()) },
            |_, _, _| Err(anyhow!("Keychain unavailable"))
        )
        .await
        .is_err());
        assert!(
            fetch_gcp_secret_with(&source, dir.path().join("absent").as_os_str())
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn gcp_process_failures_do_not_escape_into_errors() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("fake-gcloud");
        std::fs::write(&program, "#!/bin/sh\nprintf 'private-stdout'\nprintf 'PERMISSION_DENIED private-stderr' >&2\nexit 1\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = GcpSecret {
            project: "example-mail".into(),
            secret: "shared-client".into(),
        };
        let error = fetch_gcp_secret_with(&source, program.as_os_str())
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("lawyers group"));
        assert!(!error.contains("private-stdout"));
        assert!(!error.contains("private-stderr"));
    }
    #[tokio::test]
    async fn gcp_timeout_kills_the_child_and_never_writes_keychain() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("waiting-gcloud");
        std::fs::write(&program, "#!/bin/sh\necho $$ > \"$0.pid\"\nexec sleep 60\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = GcpSecret {
            project: "example-mail".into(),
            secret: "shared-client".into(),
        };
        let written = Written::default();
        let error = tokio::time::timeout(
            Duration::from_secs(5),
            store_gcp_client_secret(
                "test-client",
                fetch_gcp_secret_with_timeout(&source, program.as_os_str(), Duration::from_secs(1)),
                keychain(&written),
            ),
        )
        .await
        .expect("lookup must respect its timeout")
        .unwrap_err();
        assert_eq!(error.to_string(), "GCP client secret lookup timed out");
        assert!(written.borrow().is_empty());
        let pid = std::fs::read_to_string(program.with_extension("pid")).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut alive = true;
            while alive {
                tokio::time::sleep(Duration::from_millis(20)).await;
                let status = tokio::process::Command::new("/bin/kill")
                    .args(["-0", pid.trim()])
                    .stderr(std::process::Stdio::null())
                    .status()
                    .await
                    .unwrap();
                alive = status.success();
            }
        })
        .await
        .expect("the timed-out child must exit and be reaped");
    }

    /// The provisioning command stores what Secret Manager holds under the
    /// client's own account, and a Keychain refusal is not a success.
    #[tokio::test]
    async fn provisioning_stores_the_fetched_value_for_the_named_client() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("fake-gcloud");
        std::fs::write(&program, "#!/bin/sh\nprintf 'synthetic-value\\n'\n").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
        let source = |project: &str| GcpSecret {
            project: project.into(),
            secret: "shared-client".into(),
        };
        let only_expected: fn(&str, &str) -> Result<()> = |account, value| {
            anyhow::ensure!(account == "test-client" && value == "synthetic-value");
            Ok(())
        };
        let run = |project, client| {
            provision_with(source(project), client, program.as_os_str(), only_expected)
        };
        run("example-mail", "test-client").await.unwrap();
        assert!(run("example-mail", "another-client").await.is_err());
        let refused = run("-example", "test-client").await.unwrap_err();
        assert!(refused.to_string().contains("resource identifiers"));
    }
}
