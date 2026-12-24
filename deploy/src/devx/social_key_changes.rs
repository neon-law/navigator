//! Import encrypted dashboard changes into production SOPS without plaintext files.
use super::deployments::{Deployment, CONFIG_FILE, SECRETS_FILE, TREE};
use anyhow::{bail, Context, Result};
use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
    sync::Arc,
};
use store::deployment_secret_changes::{EncryptedChange, PRESETS};

pub fn import(root: &Path, deployment: &str, request: &Path) -> Result<()> {
    let target = Deployment::load(root, deployment)?;
    if target
        .coordinates
        .get("NAVIGATOR_ENVIRONMENT")
        .map(String::as_str)
        != Some("production")
        || target
            .coordinates
            .get("NAVIGATOR_CREDENTIAL_ENVIRONMENT")
            .map(String::as_str)
            != Some("production")
        || target
            .coordinates
            .get("NAVIGATOR_SIMULATED_MATTERS")
            .map(String::as_str)
            != Some("false")
    {
        bail!(
            "Social app changes may only target a production deployment without simulated matters"
        );
    }
    let bytes = std::fs::read(request).context("Could not read encrypted request")?;
    if bytes.len() > 1024 * 1024 {
        bail!("Encrypted request is too large");
    }
    let rows: Vec<EncryptedChange> =
        serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Invalid encrypted request"))?;
    validate_requests(&rows, chrono::Utc::now())?;
    let runtime = tokio::runtime::Runtime::new().context("Could not start encryption runtime")?;
    let values = runtime.block_on(async {
        let token = cloud::AdcTokenSource::new().await?;
        let config = cloud::GoogleKmsConfig::from_env()?;
        if !config
            .key_name
            .starts_with(&format!("projects/{}/", target.project_id()))
        {
            bail!("Runtime encryption key must belong to the selected production deployment");
        }
        let kms = cloud::GoogleKms::new(config, Arc::new(token));
        let mut values = Vec::new();
        for row in &rows {
            values.push((
                &row.key,
                store::deployment_secret_changes::open(&kms, row).await?,
            ));
        }
        Ok::<_, anyhow::Error>(values)
    })?;
    stage_values(&root.join(TREE).join(deployment), &values, &mut set_secret)?;
    eprintln!("Encrypted changes imported. Review the diff and run inventory validation and secrets apply --dry-run. Nothing was deployed.");
    Ok(())
}

fn stage_values(
    dir: &Path,
    values: &[(&String, String)],
    writer: &mut dyn FnMut(&Path, &str, &str) -> Result<()>,
) -> Result<()> {
    let config_path = dir.join(CONFIG_FILE);
    let secret_path = dir.join(SECRETS_FILE);
    let scratch_path = dir.join(format!(
        ".social-key-change-{}.enc.yaml",
        uuid::Uuid::now_v7()
    ));
    let scratch = EncryptedScratch(scratch_path);
    let original_ciphertext = std::fs::read(&secret_path)?;
    std::fs::copy(&secret_path, &scratch.0)
        .context("Could not prepare encrypted SOPS working copy")?;
    let mut document = std::fs::read_to_string(&config_path)?.parse::<toml_edit::DocumentMut>()?;
    for (key, value) in values {
        let preset = PRESETS
            .iter()
            .find(|preset| preset.key == key.as_str())
            .context("Unsupported key")?;
        if preset.secret {
            writer(&scratch.0, key, value)?;
        } else {
            document["env"][key.as_str()] = toml_edit::value(value.as_str());
        }
    }
    let config_scratch = EncryptedScratch(dir.join(format!(
        ".social-key-change-{}.config.toml",
        uuid::Uuid::now_v7()
    )));
    std::fs::write(&config_scratch.0, document.to_string())?;
    std::fs::rename(&scratch.0, &secret_path)
        .context("Could not finalize encrypted SOPS changes")?;
    if std::fs::rename(&config_scratch.0, config_path).is_err() {
        std::fs::write(&secret_path, original_ciphertext)
            .context("Could not restore encrypted SOPS working copy")?;
        bail!("Could not finalize public coordinates; encrypted SOPS changes were rolled back");
    }
    Ok(())
}

fn set_secret(path: &Path, key: &str, value: &str) -> Result<()> {
    let mut process = Command::new("sops")
        .args(["set", "--value-stdin"])
        .arg(path)
        .arg(serde_json::to_string(&vec![key])?)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Could not start SOPS")?;
    process
        .stdin
        .take()
        .context("SOPS stdin unavailable")?
        .write_all(&serde_json::to_vec(value)?)?;
    if !process.wait()?.success() {
        bail!("SOPS update failed; deployment was not applied");
    }
    Ok(())
}

struct EncryptedScratch(std::path::PathBuf);
impl Drop for EncryptedScratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn validate_requests(rows: &[EncryptedChange], now: chrono::DateTime<chrono::Utc>) -> Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    for row in rows {
        if !PRESETS.iter().any(|preset| preset.key == row.key) || !seen.insert(row.key.clone()) {
            bail!("Encrypted request contains unsupported or duplicate keys");
        }
        let timestamp = chrono::DateTime::parse_from_rfc3339(&row.inserted_at)
            .map_err(|_| anyhow::anyhow!("Encrypted request has an invalid timestamp"))?;
        let age = now.signed_duration_since(timestamp);
        if age > chrono::Duration::hours(24) || age < -chrono::Duration::minutes(5) {
            bail!("Encrypted request expired or has a future timestamp; save fresh replacements in the owner dashboard");
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    /// A writer that stages an encrypted value without SOPS.
    fn stage_synthetic(path: &Path, _: &str, _: &str) -> Result<()> {
        std::fs::write(path, "CHANGED: ENC[STAGED]\n")?;
        Ok(())
    }

    fn row() -> EncryptedChange {
        EncryptedChange {
            request_id: uuid::Uuid::now_v7().to_string(),
            actor_id: uuid::Uuid::nil().to_string(),
            key: "NAVIGATOR_META_APP_SECRET".into(),
            ciphertext: "ciphertext-only".into(),
            wrapped_key: "wrapped".into(),
            kms_key_version: "synthetic-key".into(),
            inserted_at: chrono::Utc::now().to_rfc3339(),
        }
    }
    #[test]
    fn staged_updates_preserve_unselected_values_and_comments() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(CONFIG_FILE),
            "# operator note\n[env]\nUNSELECTED = \"coordinate\"\n",
        )
        .unwrap();
        let original = "UNSELECTED_SECRET: ENC[ORIGINAL]\n";
        std::fs::write(dir.path().join(SECRETS_FILE), original).unwrap();
        let secret_key = "NAVIGATOR_META_APP_SECRET".to_string();
        let id_key = "NAVIGATOR_META_APP_ID".to_string();
        stage_values(
            dir.path(),
            &[
                (&secret_key, "synthetic-secret".into()),
                (&id_key, "synthetic-id".into()),
            ],
            &mut |path, key, value| {
                assert_eq!(key, secret_key);
                assert_eq!(value, "synthetic-secret");
                let mut content = std::fs::read_to_string(path)?;
                content.push_str("NAVIGATOR_META_APP_SECRET: ENC[SYNTHETIC]\n");
                std::fs::write(path, content)?;
                Ok(())
            },
        )
        .unwrap();
        let config = std::fs::read_to_string(dir.path().join(CONFIG_FILE)).unwrap();
        assert!(config.contains("# operator note"));
        assert!(config.contains("UNSELECTED = \"coordinate\""));
        assert!(config.contains("synthetic-id"));
        assert!(!config.contains("synthetic-secret"));
        let encrypted = std::fs::read_to_string(dir.path().join(SECRETS_FILE)).unwrap();
        assert!(encrypted.contains(original));
        assert!(!encrypted.contains("synthetic-secret"));
    }
    #[test]
    fn sops_failure_leaves_both_source_files_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let original_config = "[env]\nEXISTING = \"coordinate\"\n";
        let original_secret = "EXISTING_SECRET: ENC[ORIGINAL]\n";
        std::fs::write(dir.path().join(CONFIG_FILE), original_config).unwrap();
        std::fs::write(dir.path().join(SECRETS_FILE), original_secret).unwrap();
        let key = "NAVIGATOR_META_APP_SECRET".to_string();
        assert!(stage_values(
            dir.path(),
            &[(&key, "synthetic-secret".into())],
            &mut |path, key, value| {
                stage_synthetic(path, key, value)?;
                bail!("Synthetic provider failure")
            }
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(CONFIG_FILE)).unwrap(),
            original_config
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SECRETS_FILE)).unwrap(),
            original_secret
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }
    /// The two files change together: when the public coordinates cannot be
    /// saved, the encrypted file goes back to what it was.
    #[test]
    fn coordinates_that_cannot_be_saved_restore_the_encrypted_file() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join(CONFIG_FILE);
        let original_secret = "EXISTING_SECRET: ENC[ORIGINAL]\n";
        std::fs::write(&config, "[env]\nEXISTING = \"coordinate\"\n").unwrap();
        std::fs::write(dir.path().join(SECRETS_FILE), original_secret).unwrap();
        let key = "NAVIGATOR_META_APP_SECRET".to_string();
        let refused = stage_values(
            dir.path(),
            &[(&key, "synthetic".into())],
            &mut |path, key, value| {
                stage_synthetic(path, key, value)?;
                // A directory in the way refuses the final rename.
                std::fs::remove_file(&config)?;
                std::fs::create_dir(&config)?;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(refused.to_string().ends_with("were rolled back"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SECRETS_FILE)).unwrap(),
            original_secret
        );
    }
    #[test]
    fn rejects_stale_unknown_and_duplicate_requests() {
        let now = chrono::Utc::now();
        let mut request = row();
        assert!(validate_requests(&[request.clone()], now).is_ok());
        assert!(validate_requests(&[request.clone(), request.clone()], now).is_err());
        request.inserted_at = (now - chrono::Duration::hours(25)).to_rfc3339();
        assert!(validate_requests(&[request.clone()], now).is_err());
        request.key = "SESSION_SECRET".into();
        assert!(validate_requests(&[request], now).is_err());
    }

    fn deployment(root: &Path, name: &str, environment: &str, credential: &str, simulated: &str) {
        let dir = root.join(TREE).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(CONFIG_FILE),
            format!(
                "\
kms_key = \"projects/example-project/locations/global/keyRings/app/cryptoKeys/sops\"

[env]
NAVIGATOR_GCP_PROJECT_ID = \"example-project\"
NAVIGATOR_ENVIRONMENT = \"{environment}\"
NAVIGATOR_CREDENTIAL_ENVIRONMENT = \"{credential}\"
NAVIGATOR_SIMULATED_MATTERS = \"{simulated}\"
"
            ),
        )
        .unwrap();
        std::fs::write(
            dir.join(SECRETS_FILE),
            "EXAMPLE_KEY: ENC[AAAA]\nsops:\n  version: 3.9.0\n",
        )
        .unwrap();
    }

    #[test]
    fn import_names_an_unknown_deployment_and_refuses_a_non_production_target() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join(TREE)).unwrap();
        let request = root.path().join("request.json");
        let error = import(root.path(), "production", &request).unwrap_err();
        assert!(
            error.to_string().contains("no deployment `production`"),
            "{error}"
        );

        std::fs::write(&request, b"[]").unwrap();
        for (name, environment, credential, simulated) in [
            ("staging", "staging", "production", "false"),
            ("simulated", "production", "production", "true"),
            ("development", "production", "development", "false"),
        ] {
            deployment(root.path(), name, environment, credential, simulated);
            let error = import(root.path(), name, &request).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("production deployment without simulated matters"),
                "{name}: {error}"
            );
        }
    }

    #[test]
    fn import_rejects_the_request_file_before_any_encryption_call() {
        let root = tempfile::tempdir().unwrap();
        deployment(
            root.path(),
            "production",
            "production",
            "production",
            "false",
        );
        let request = root.path().join("request.json");
        let error = import(root.path(), "production", &request).unwrap_err();
        assert!(
            format!("{error:#}").contains("Could not read encrypted request"),
            "{error:#}"
        );

        std::fs::write(&request, vec![b'a'; 1024 * 1024 + 1]).unwrap();
        let error = import(root.path(), "production", &request).unwrap_err();
        assert!(error.to_string().contains("too large"), "{error}");

        std::fs::write(&request, b"not json").unwrap();
        let error = import(root.path(), "production", &request).unwrap_err();
        assert!(
            error.to_string().contains("Invalid encrypted request"),
            "{error}"
        );

        let mut stale = row();
        stale.inserted_at = (chrono::Utc::now() - chrono::Duration::hours(25)).to_rfc3339();
        std::fs::write(&request, serde_json::to_vec(&[stale]).unwrap()).unwrap();
        let error = import(root.path(), "production", &request).unwrap_err();
        assert!(error.to_string().contains("expired"), "{error}");
    }

    #[test]
    fn request_timestamps_allow_one_day_and_five_minutes_of_skew() {
        let now = chrono::Utc::now();
        let mut request = row();
        request.inserted_at = "not-a-timestamp".into();
        let error = validate_requests(&[request.clone()], now).unwrap_err();
        assert!(error.to_string().contains("invalid timestamp"), "{error}");

        request.inserted_at = (now + chrono::Duration::minutes(6)).to_rfc3339();
        let error = validate_requests(&[request.clone()], now).unwrap_err();
        assert!(error.to_string().contains("future"), "{error}");

        request.inserted_at = (now + chrono::Duration::minutes(5)).to_rfc3339();
        assert!(validate_requests(&[request.clone()], now).is_ok());

        request.inserted_at = (now - chrono::Duration::hours(24)).to_rfc3339();
        assert!(validate_requests(&[request.clone()], now).is_ok());

        request.inserted_at =
            (now - chrono::Duration::hours(24) - chrono::Duration::seconds(1)).to_rfc3339();
        assert!(validate_requests(&[request], now).is_err());
        assert!(validate_requests(&[], now).is_ok());
    }

    #[test]
    fn a_failed_config_rename_restores_the_encrypted_file() {
        let dir = tempfile::tempdir().unwrap();
        let original_config = "[env]\nEXISTING = \"coordinate\"\n";
        let original_secret = "EXISTING_SECRET: ENC[ORIGINAL]\n";
        std::fs::write(dir.path().join(CONFIG_FILE), original_config).unwrap();
        std::fs::write(dir.path().join(SECRETS_FILE), original_secret).unwrap();
        let key = "NAVIGATOR_META_APP_SECRET".to_string();
        let error = stage_values(
            dir.path(),
            &[(&key, "synthetic-secret".into())],
            &mut |path, _, _| {
                let config = path.parent().unwrap().join(CONFIG_FILE);
                std::fs::remove_file(&config)?;
                std::fs::create_dir(&config)?;
                std::fs::write(config.join("blocker"), b"x")?;
                Ok(())
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("rolled back"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SECRETS_FILE)).unwrap(),
            original_secret
        );
        assert!(dir.path().join(CONFIG_FILE).join("blocker").is_file());
    }

    #[test]
    fn an_unsupported_key_or_unreadable_source_leaves_the_tree_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let original_config = "[env]\nEXISTING = \"coordinate\"\n";
        let original_secret = "EXISTING_SECRET: ENC[ORIGINAL]\n";
        std::fs::write(dir.path().join(CONFIG_FILE), original_config).unwrap();
        std::fs::write(dir.path().join(SECRETS_FILE), original_secret).unwrap();
        let key = "SESSION_SECRET".to_string();
        let error =
            stage_values(dir.path(), &[(&key, "value".into())], &mut stage_synthetic).unwrap_err();
        assert!(error.to_string().contains("Unsupported key"), "{error}");
        assert_eq!(
            std::fs::read_to_string(dir.path().join(CONFIG_FILE)).unwrap(),
            original_config
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SECRETS_FILE)).unwrap(),
            original_secret
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);

        let bare = tempfile::tempdir().unwrap();
        std::fs::write(bare.path().join(CONFIG_FILE), original_config).unwrap();
        let id = "NAVIGATOR_META_APP_ID".to_string();
        assert!(stage_values(
            bare.path(),
            &[(&id, "synthetic-id".into())],
            &mut stage_synthetic
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(bare.path().join(CONFIG_FILE)).unwrap(),
            original_config
        );
        assert!(!bare.path().join(SECRETS_FILE).exists());

        std::fs::write(bare.path().join(SECRETS_FILE), original_secret).unwrap();
        std::fs::write(bare.path().join(CONFIG_FILE), "this = [").unwrap();
        assert!(stage_values(
            bare.path(),
            &[(&id, "synthetic-id".into())],
            &mut stage_synthetic
        )
        .is_err());
        assert_eq!(
            std::fs::read_to_string(bare.path().join(CONFIG_FILE)).unwrap(),
            "this = ["
        );
        assert_eq!(
            std::fs::read_to_string(bare.path().join(SECRETS_FILE)).unwrap(),
            original_secret
        );
        assert_eq!(std::fs::read_dir(bare.path()).unwrap().count(), 2);
    }

    #[test]
    fn set_secret_leaves_the_file_unchanged_when_sops_cannot_update_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(SECRETS_FILE);
        let original = b"EXISTING_SECRET: ENC[ORIGINAL]\n";
        std::fs::write(&path, original).unwrap();
        let error = set_secret(&path, "NAVIGATOR_META_APP_SECRET", "synthetic").unwrap_err();
        let text = error.to_string();
        let known = [
            "Could not start SOPS",
            "SOPS update failed",
            "SOPS stdin unavailable",
        ];
        assert!(known.iter().any(|step| text.contains(step)), "{text}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
    }

    /// The runtime key must belong to the deployment the operator named, and a request that key cannot open changes
    /// no file in the tree.
    #[test]
    fn a_foreign_or_unreachable_runtime_key_leaves_the_tree_unchanged() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let (refused, _identity) = runtime.block_on(crate::test_https::offline_google());
        let root = tempfile::tempdir().unwrap();
        deployment(
            root.path(),
            "production",
            "production",
            "production",
            "false",
        );
        let dir = root.path().join(TREE).join("production");
        let files =
            || [CONFIG_FILE, SECRETS_FILE].map(|name| std::fs::read(dir.join(name)).unwrap());
        let before = files();
        let request = root.path().join("request.json");
        std::fs::write(&request, serde_json::to_vec(&[row()]).unwrap()).unwrap();
        let key_env = cloud::RUNTIME_KMS_KEY_ENV;
        std::env::set_var(
            key_env,
            "projects/example-test/locations/global/keyRings/app/cryptoKeys/runtime",
        );
        let foreign = import(root.path(), "production", &request).unwrap_err();
        assert!(foreign
            .to_string()
            .contains("must belong to the selected production deployment"));
        assert!(refused.lock().unwrap().is_empty());

        std::env::set_var(
            key_env,
            "projects/example-project/locations/global/keyRings/app/cryptoKeys/runtime",
        );
        assert!(import(root.path(), "production", &request).is_err());
        assert_eq!(files(), before);

        // A request that changes nothing asks the key for nothing.
        let asked = refused.lock().unwrap().len();
        std::fs::write(&request, b"[]").unwrap();
        import(root.path(), "production", &request).unwrap();
        assert_eq!(refused.lock().unwrap().len(), asked);
        std::env::remove_var(key_env);
        std::env::remove_var("GOOGLE_APPLICATION_CREDENTIALS_JSON");
        assert_eq!(files(), before);
    }

    #[test]
    fn sops_receives_the_value_on_stdin_and_never_as_an_argument() {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = tempfile::tempdir().unwrap();
        let sops = bin.path().join("sops");
        std::fs::write(
            &sops,
            "#!/bin/sh\necho \"$*\" > \"$(dirname \"$0\")/arguments\"\ncat > \"$(dirname \"$0\")/stdin\"\n\
             test ! -f \"$(dirname \"$0\")/refuse\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&sops, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let path = bin.path().join(SECRETS_FILE);
        set_secret(&path, "NAVIGATOR_META_APP_SECRET", "synthetic value").unwrap();
        let arguments = std::fs::read_to_string(bin.path().join("arguments")).unwrap();
        assert!(arguments.starts_with("set --value-stdin "));
        assert!(arguments.contains("[\"NAVIGATOR_META_APP_SECRET\"]"));
        assert!(!arguments.contains("synthetic value"));
        assert_eq!(
            std::fs::read_to_string(bin.path().join("stdin")).unwrap(),
            "\"synthetic value\""
        );
        std::fs::write(bin.path().join("refuse"), "").unwrap();
        let error = set_secret(&path, "NAVIGATOR_META_APP_SECRET", "synthetic value").unwrap_err();
        assert!(error.to_string().contains("deployment was not applied"));
    }

    /// The two files change together: public coordinates that cannot be
    /// replaced put the encrypted file back as it was.
    #[test]
    fn a_config_that_cannot_be_replaced_restores_the_encrypted_file() {
        let dir = tempfile::tempdir().unwrap();
        let (config, moved) = (dir.path().join(CONFIG_FILE), dir.path().join("moved"));
        let original = "EXISTING_SECRET: ENC[ORIGINAL]\n";
        std::fs::write(&config, "[env]\n").unwrap();
        std::fs::write(dir.path().join(SECRETS_FILE), original).unwrap();
        let key = "NAVIGATOR_META_APP_SECRET".to_string();
        let refused = stage_values(
            dir.path(),
            &[(&key, "synthetic-secret".into())],
            &mut |path, key, value| {
                stage_synthetic(path, key, value)?;
                std::fs::rename(&config, &moved)?;
                std::fs::create_dir(&config)?;
                Ok(())
            },
        );
        assert!(refused.unwrap_err().to_string().contains("rolled back"));
        assert_eq!(
            std::fs::read_to_string(dir.path().join(SECRETS_FILE)).unwrap(),
            original
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 3);
    }
}
