//! Materialize the deployment's opt-in Forgejo workloads and rotating credentials.

use std::{collections::BTreeMap, fs, path::Path};

use anyhow::{ensure, Context, Result};
use cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
use cloud::forgejo_projection::{Binding, RulesBinding, RULES_IDENTITY_DIR};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

const RULES_IDENTITIES: &str = "NAVIGATOR_FORGEJO_RULES_IDENTITIES";
const BINDINGS: &str = "navigator-forgejo-rules-bindings";
const RUNNER: &str = "NAVIGATOR_FORGEJO_RUNNER_OWNER";
const RUNNER_AUDIENCE: &str = "NAVIGATOR_FORGEJO_RUNNER_AUDIENCE";
const PUBLISHER_AUDIENCE: &str = "NAVIGATOR_FORGEJO_RELEASE_PUBLISHER_AUDIENCE";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RulesIdentity {
    repository: String,
    issuer: String,
    audience: String,
    service_account_uid: Uuid,
}

pub(super) fn runner_enabled(coordinates: &BTreeMap<String, String>) -> bool {
    coordinates
        .get(RUNNER)
        .is_some_and(|owner| !owner.trim().is_empty())
}

pub(super) fn render(
    root: &Path,
    namespace: &str,
    coordinates: &BTreeMap<String, String>,
) -> Result<()> {
    let coordinate = |key: &str| {
        coordinates
            .get(key)
            .filter(|value| !value.trim().is_empty())
    };
    let runner = (
        coordinate(RUNNER),
        coordinate(RUNNER_AUDIENCE),
        coordinate(PUBLISHER_AUDIENCE),
    );
    let rules = coordinate(RULES_IDENTITIES);
    if runner == (None, None, None) && rules.is_none() {
        return Ok(());
    }

    let path = root.join("kustomization.yaml");
    let mut kustomization = fs::read_to_string(&path)?;
    if let Some(rules) = rules {
        let origin = coordinate(NAVIGATOR_FORGEJO_ROOT_URL_ENV)
            .context("a Forgejo rules identity requires NAVIGATOR_FORGEJO_ROOT_URL")?;
        let identities: BTreeMap<Uuid, RulesIdentity> =
            serde_json::from_str(rules).context("invalid NAVIGATOR_FORGEJO_RULES_IDENTITIES")?;
        if !identities.is_empty() {
            render_rules(root, namespace, origin, identities)?;
            kustomization = kustomization.replace(
                "resources:\n",
                "resources:\n  - forgejo-rules-bindings.yaml\n",
            );
            kustomization = kustomization.replace(
                "patches:\n",
                &format!(
                    "patches:\n{}",
                    super::web_patch_entry("patches/forgejo-rules.yaml")
                ),
            );
        }
    }
    if runner != (None, None, None) {
        let (Some(owner), Some(audience), Some(publisher)) = runner else {
            anyhow::bail!(
                "a Forgejo runner requires its organization and two integration audiences"
            );
        };
        ensure!(
            coordinates
                .get(store::config::NAVIGATOR_STAGING)
                .is_some_and(|v| v == "true"),
            "the organization-scoped Forgejo runner is configured for staging only"
        );
        cloud::forgejo_governance::repository_target(&format!("{owner}/runner"))?;
        ensure!(
            valid_audience(audience) && valid_audience(publisher) && audience != publisher,
            "the Forgejo runner and release publisher require distinct generated audiences"
        );
        let manifest = root.join("forgejo/runner-controller/runner-controller.yaml");
        let contents = fs::read_to_string(&manifest)?
            .replace("YOUR_FIRM_ORGANIZATION", owner)
            .replace("YOUR_RUNNER_CONTROLLER_INTEGRATION_AUDIENCE", audience)
            .replace("YOUR_RELEASE_PUBLISHER_INTEGRATION_AUDIENCE", publisher);
        fs::write(manifest, contents)?;
        kustomization = kustomization.replace(
            "resources:\n",
            "resources:\n  - forgejo/runner-controller\n",
        );
    }
    fs::write(path, kustomization)?;
    Ok(())
}

fn valid_audience(audience: &str) -> bool {
    !audience.is_empty()
        && audience
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":_-".contains(&byte))
}

fn render_rules(
    root: &Path,
    namespace: &str,
    origin: &str,
    identities: BTreeMap<Uuid, RulesIdentity>,
) -> Result<()> {
    let mut bindings = BTreeMap::new();
    let mut audiences = std::collections::BTreeSet::new();
    let mut volumes = Vec::new();
    let mut mounts = Vec::new();
    for (firm, identity) in identities {
        let issuer =
            url::Url::parse(&identity.issuer).context("invalid Forgejo rules identity issuer")?;
        ensure!(
            issuer.scheme() == "https" && issuer.has_host() && issuer.username().is_empty()
                && issuer.password().is_none() && issuer.query().is_none() && issuer.fragment().is_none()
                && !firm.is_nil() && !identity.service_account_uid.is_nil()
                && valid_audience(&identity.audience) && audiences.insert(identity.audience.clone()),
            "the Forgejo rules identity requires a trusted HTTPS issuer, a unique audience and non-nil identifiers"
        );
        let (owner, repository) = identity
            .repository
            .split_once('/')
            .context("invalid Forgejo rules repository")?;
        ensure!(
            cloud::workspace::is_valid_slug(owner) && cloud::workspace::is_valid_slug(repository),
            "invalid Forgejo rules repository"
        );

        let name = format!("forgejo-rules-{firm}");
        let binding = RulesBinding {
            identity: Binding {
                origin: origin.to_owned(),
                issuer: identity.issuer,
                subject: format!("system:serviceaccount:{namespace}:navigator-web"),
                audience: identity.audience.clone(),
                service_account_uid: Some(identity.service_account_uid),
            },
            repository: identity.repository,
        };
        bindings.insert(firm.to_string(), serde_json::to_string(&binding)?);
        volumes.push(json!({
            "name": name,
            "projected": { "sources": [
                { "configMap": { "name": BINDINGS, "items": [
                    { "key": firm, "path": "binding.json" }
                ] } },
                { "serviceAccountToken": {
                    "audience": identity.audience, "expirationSeconds": 600, "path": "token"
                } }
            ] }
        }));
        mounts.push(json!({
            "name": name, "mountPath": format!("{RULES_IDENTITY_DIR}/{firm}"), "readOnly": true
        }));
    }

    write_yaml(
        &root.join("forgejo-rules-bindings.yaml"),
        &json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": { "name": BINDINGS, "namespace": namespace },
            "data": bindings
        }),
    )?;
    write_yaml(
        &root.join("patches/forgejo-rules.yaml"),
        &json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": "navigator-web", "namespace": namespace },
            "spec": { "template": { "spec": {
                "volumes": volumes, "containers": [{ "name": "web", "volumeMounts": mounts }]
            } } }
        }),
    )
}

fn write_yaml(path: &Path, data: &Value) -> Result<()> {
    fs::write(path, serde_yaml::to_string(data)?)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_render_persists_distinct_ten_minute_projections_for_each_duty() {
        let rendered = super::super::render_manifests_with(&[]).unwrap();
        let root = rendered.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
        let firm = "6e608601-5fd5-4486-8ef1-02484a475d34";
        let uid = "636595c4-b800-4dfa-9eb8-8cea1942db6a";
        let identities = json!({
            firm: {
                "repository": "sample-firm/team-rules", "issuer": "https://issuer.example.test/cluster",
                "audience": "u:1:rules", "service_account_uid": uid
            }
        });
        let mut coordinates = BTreeMap::from([
            (
                NAVIGATOR_FORGEJO_ROOT_URL_ENV.into(),
                "https://forge.example.test/".into(),
            ),
            (RULES_IDENTITIES.into(), identities.to_string()),
            (store::config::NAVIGATOR_STAGING.into(), "true".into()),
            (RUNNER.into(), "sample-firm".into()),
            (RUNNER_AUDIENCE.into(), "u:2:runner".into()),
            (PUBLISHER_AUDIENCE.into(), "u:3:publisher".into()),
        ]);
        render(&root, "navigator", &coordinates).unwrap();

        let configuration = fs::read_to_string(root.join("kustomization.yaml")).unwrap();
        assert!(configuration.contains("forgejo/runner-controller"));
        assert!(configuration.contains("forgejo-rules-bindings.yaml"));
        assert!(configuration.contains("patches/forgejo-rules.yaml"));
        let patch: Value = serde_yaml::from_str(
            &fs::read_to_string(root.join("patches/forgejo-rules.yaml")).unwrap(),
        )
        .unwrap();
        let pod = &patch["spec"]["template"]["spec"];
        assert_eq!(
            pod["containers"][0]["volumeMounts"][0]["mountPath"],
            format!("{RULES_IDENTITY_DIR}/{firm}")
        );
        assert_eq!(
            pod["volumes"][0]["projected"]["sources"][1]["serviceAccountToken"],
            json!({"audience": "u:1:rules", "expirationSeconds": 600, "path": "token"})
        );
        let config_map: Value = serde_yaml::from_str(
            &fs::read_to_string(root.join("forgejo-rules-bindings.yaml")).unwrap(),
        )
        .unwrap();
        let binding: RulesBinding =
            serde_json::from_str(config_map["data"][firm].as_str().unwrap()).unwrap();
        assert_eq!(binding.repository, "sample-firm/team-rules");
        assert_eq!(
            binding.identity.subject,
            "system:serviceaccount:navigator:navigator-web"
        );
        assert_eq!(
            binding.identity.service_account_uid,
            Some(Uuid::parse_str(uid).unwrap())
        );

        let workloads =
            fs::read_to_string(root.join("forgejo/runner-controller/runner-controller.yaml"))
                .unwrap();
        assert!(workloads.contains("--owner=sample-firm"));
        for audience in ["u:2:runner", "u:3:publisher"] {
            assert!(workloads.contains(&format!(
                "audience: {audience}\n                  expirationSeconds: 600"
            )));
        }
        coordinates.remove(PUBLISHER_AUDIENCE);
        let error = render(&root, "navigator", &coordinates).unwrap_err();
        assert!(error.to_string().contains("two integration audiences"));
    }
}
