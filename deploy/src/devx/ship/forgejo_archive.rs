//! Render the scheduled Forgejo backup's separate archive writer and verifier.
//!
//! Each identity is a Workload Identity Federation provider that admits the
//! `navigator-web` Kubernetes service account only for its own audience, so the
//! writer's projected token cannot be exchanged as the verifier. The credential
//! configurations name no service account to impersonate: the bucket grants the
//! federated principals directly.

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use workflows::dbos_engine::forgejo_backup::ENABLED_ENV;

const WRITER_PROVIDER: &str = "NAVIGATOR_FORGEJO_ARCHIVE_WRITER_PROVIDER";
const VERIFIER_PROVIDER: &str = "NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_PROVIDER";
const UPLOADER_CREDENTIALS: &str = "NAVIGATOR_FORGEJO_ARCHIVE_UPLOADER_CREDENTIALS";
const VERIFIER_CREDENTIALS: &str = "NAVIGATOR_FORGEJO_ARCHIVE_VERIFIER_CREDENTIALS";
const CREDENTIALS: &str = "navigator-forgejo-archive-credentials";
const MOUNT: &str = "/etc/navigator/forgejo-archive";
/// Follows `web-env.yaml`, whose `$patch: replace` would drop an earlier env patch.
const WEB_IMAGE_PATCH: &str = "  - path: patches/web-image.yaml\n";

/// Render the backup switch and both archive identities for an opted-in row.
pub(super) fn render(
    root: &Path,
    namespace: &str,
    coordinates: &BTreeMap<String, String>,
) -> Result<()> {
    let coordinate = |key: &str| {
        coordinates
            .get(key)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    };
    if !workflows::flags::flag_enabled(ENABLED_ENV, coordinate(ENABLED_ENV))? {
        return Ok(());
    }
    ensure!(
        coordinate(store::config::NAVIGATOR_STAGING) == Some("true"),
        "{ENABLED_ENV} is configured for staging only"
    );
    for key in [
        workflows::notify::OPS_CHANNEL_ENV,
        "NAVIGATOR_FORGEJO_ARCHIVES_BUCKET",
        "NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES",
    ] {
        ensure!(coordinate(key).is_some(), "{ENABLED_ENV} requires {key}");
    }
    let writer = provider(coordinate(WRITER_PROVIDER), WRITER_PROVIDER)?;
    let verifier = provider(coordinate(VERIFIER_PROVIDER), VERIFIER_PROVIDER)?;
    ensure!(
        writer != verifier,
        "the Forgejo archive writer and verifier require distinct providers"
    );

    let mut data = BTreeMap::new();
    let mut sources = Vec::new();
    let mut items = Vec::new();
    for (duty, provider) in [("writer", writer), ("verifier", verifier)] {
        sources.push(json!({ "serviceAccountToken": {
            "audience": format!("https://iam.googleapis.com/{provider}"),
            "expirationSeconds": 600,
            "path": format!("{duty}/token"),
        } }));
        items.push(json!({ "key": duty, "path": format!("{duty}/credentials.json") }));
        data.insert(
            duty,
            serde_json::to_string(&json!({
                "type": "external_account",
                "audience": format!("//iam.googleapis.com/{provider}"),
                "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
                "token_url": "https://sts.googleapis.com/v1/token",
                "credential_source": { "file": format!("{MOUNT}/{duty}/token") },
            }))?,
        );
    }
    sources.push(json!({ "configMap": { "name": CREDENTIALS, "items": items } }));
    write_yaml(
        &root.join("forgejo-archive-credentials.yaml"),
        &json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": { "name": CREDENTIALS, "namespace": namespace }, "data": data
        }),
    )?;
    write_yaml(
        &root.join("patches/forgejo-archive-credentials.yaml"),
        &json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": "navigator-web", "namespace": namespace },
            "spec": { "template": { "spec": {
                "volumes": [{ "name": CREDENTIALS, "projected": { "sources": sources } }],
                "containers": [{
                    "name": "web",
                    "env": [
                        { "name": ENABLED_ENV, "value": "true" },
                        { "name": UPLOADER_CREDENTIALS, "value": format!("{MOUNT}/writer/credentials.json") },
                        { "name": VERIFIER_CREDENTIALS, "value": format!("{MOUNT}/verifier/credentials.json") },
                    ],
                    "volumeMounts": [{ "name": CREDENTIALS, "mountPath": MOUNT, "readOnly": true }]
                }]
            } } }
        }),
    )?;
    let path = root.join("kustomization.yaml");
    let kustomization = fs::read_to_string(&path)?;
    ensure!(
        kustomization.contains(WEB_IMAGE_PATCH),
        "the GKE kustomization lost its web image patch"
    );
    let kustomization = kustomization
        .replace(
            "resources:\n",
            "resources:\n  - forgejo-archive-credentials.yaml\n",
        )
        .replace(
            WEB_IMAGE_PATCH,
            &format!(
                "{}{WEB_IMAGE_PATCH}",
                super::web_patch_entry("patches/forgejo-archive-credentials.yaml")
            ),
        );
    fs::write(path, kustomization)?;
    Ok(())
}

/// Accept only a full global Workload Identity Federation provider name.
fn provider<'a>(value: Option<&'a str>, key: &str) -> Result<&'a str> {
    let value = value.with_context(|| format!("{ENABLED_ENV} requires {key}"))?;
    let segments: Vec<_> = value.split('/').collect();
    let id = |segment: &str| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };
    ensure!(
        matches!(
            segments.as_slice(),
            ["projects", number, "locations", "global", "workloadIdentityPools", pool, "providers", provider]
                if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) && id(pool) && id(provider)
        ),
        "{key} must be projects/<number>/locations/global/workloadIdentityPools/<pool>/providers/<id>"
    );
    Ok(value)
}

fn write_yaml(path: &Path, data: &Value) -> Result<()> {
    fs::write(path, serde_yaml::to_string(data)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize as _;

    const POOL: &str =
        "projects/123456789/locations/global/workloadIdentityPools/archive/providers";

    fn opted_in() -> BTreeMap<String, String> {
        BTreeMap::from([
            (ENABLED_ENV.into(), "true".into()),
            (store::config::NAVIGATOR_STAGING.into(), "true".into()),
            (
                workflows::notify::OPS_CHANNEL_ENV.into(),
                "C0000000005".into(),
            ),
            (
                "NAVIGATOR_FORGEJO_ARCHIVES_BUCKET".into(),
                "example-bundles".into(),
            ),
            ("NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES".into(), "{}".into()),
            (WRITER_PROVIDER.into(), format!("{POOL}/writer")),
            (VERIFIER_PROVIDER.into(), format!("{POOL}/verifier")),
        ])
    }

    fn rendered(coordinates: &BTreeMap<String, String>) -> Result<tempfile::TempDir> {
        let tree = super::super::render_manifests_with(&[])?;
        render(
            &tree.path().join(super::super::GKE_KUSTOMIZE_SUBPATH),
            "navigator",
            coordinates,
        )?;
        Ok(tree)
    }

    #[test]
    fn opted_in_row_projects_each_archive_identity_with_its_own_audience() {
        let tree = rendered(&opted_in()).unwrap();
        let root = tree.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
        let read = |path: &str| -> Value {
            serde_yaml::from_str(&fs::read_to_string(root.join(path)).unwrap()).unwrap()
        };
        let config_map = read("forgejo-archive-credentials.yaml");
        let patch = read("patches/forgejo-archive-credentials.yaml");
        let pod = &patch["spec"]["template"]["spec"];
        let sources = pod["volumes"][0]["projected"]["sources"]
            .as_array()
            .unwrap();
        for (index, duty) in ["writer", "verifier"].into_iter().enumerate() {
            assert_eq!(
                sources[index]["serviceAccountToken"],
                json!({
                    "audience": format!("https://iam.googleapis.com/{POOL}/{duty}"),
                    "expirationSeconds": 600,
                    "path": format!("{duty}/token"),
                })
            );
            let credentials: Value =
                serde_json::from_str(config_map["data"][duty].as_str().unwrap()).unwrap();
            assert_eq!(credentials["type"], "external_account");
            assert_eq!(
                credentials["audience"],
                format!("//iam.googleapis.com/{POOL}/{duty}")
            );
            assert_eq!(
                credentials["credential_source"]["file"],
                format!("{MOUNT}/{duty}/token")
            );
            assert!(credentials
                .get("service_account_impersonation_url")
                .is_none());
        }
        assert_eq!(
            pod["containers"][0]["env"],
            json!([
                { "name": ENABLED_ENV, "value": "true" },
                { "name": UPLOADER_CREDENTIALS, "value": format!("{MOUNT}/writer/credentials.json") },
                { "name": VERIFIER_CREDENTIALS, "value": format!("{MOUNT}/verifier/credentials.json") },
            ])
        );
        let kustomization = fs::read_to_string(root.join("kustomization.yaml")).unwrap();
        assert!(kustomization.contains("  - forgejo-archive-credentials.yaml\n"));
        assert!(kustomization.contains("path: patches/forgejo-archive-credentials.yaml"));
        let built = super::super::kustomize_build(&root).unwrap();
        let web = serde_yaml::Deserializer::from_str(&built)
            .map(|document| Value::deserialize(document).unwrap())
            .find(|document| {
                document["kind"] == "Deployment" && document["metadata"]["name"] == "navigator-web"
            })
            .unwrap();
        let pod = &web["spec"]["template"]["spec"];
        assert!(pod["volumes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|volume| volume["name"] == CREDENTIALS));
        assert!(pod["containers"][0]["env"]
            .as_array()
            .unwrap()
            .iter()
            .any(|env| env["name"] == ENABLED_ENV && env["value"] == "true"));
    }

    #[test]
    fn switched_off_row_renders_no_archive_identity() {
        let mut coordinates = opted_in();
        coordinates.insert(ENABLED_ENV.into(), "false".into());
        let tree = rendered(&coordinates).unwrap();
        let root = tree.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
        assert!(!root.join("forgejo-archive-credentials.yaml").exists());
        assert!(!fs::read_to_string(root.join("kustomization.yaml"))
            .unwrap()
            .contains("forgejo-archive-credentials"));
    }

    #[test]
    fn opted_in_row_refuses_production_shared_or_partial_identities() {
        let cases: [(&str, Option<String>, &str); 5] = [
            (
                store::config::NAVIGATOR_STAGING,
                Some("false".into()),
                "staging only",
            ),
            (
                workflows::notify::OPS_CHANNEL_ENV,
                None,
                "SLACK_OPS_CHANNEL_ID",
            ),
            (VERIFIER_PROVIDER, None, VERIFIER_PROVIDER),
            (
                VERIFIER_PROVIDER,
                Some(format!("{POOL}/writer")),
                "distinct providers",
            ),
            (
                WRITER_PROVIDER,
                Some("projects/neon/providers/writer".into()),
                "must be projects/",
            ),
        ];
        for (key, value, message) in cases {
            let mut coordinates = opted_in();
            match value {
                Some(value) => coordinates.insert(key.into(), value),
                None => coordinates.remove(key),
            };
            let error = rendered(&coordinates).unwrap_err().to_string();
            assert!(error.contains(message), "{key}: {error}");
        }
    }
}
