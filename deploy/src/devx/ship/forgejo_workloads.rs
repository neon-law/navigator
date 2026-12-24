//! Materialize the deployment's opt-in Forgejo workloads and rotating credentials.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{ensure, Context, Result};
use cloud::forgejo_forge::NAVIGATOR_FORGEJO_ROOT_URL_ENV;
use cloud::forgejo_operator::{
    NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV, NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV,
    OPERATOR_DUTY,
};
use cloud::forgejo_organization::{
    FORGEJO_IDENTITY_DIR, FORGEJO_NON_PROJECT_REPOSITORIES, FORGEJO_PROJECT_TEAM_IDS,
};
use cloud::forgejo_projection::{Binding, RulesBinding, RULES_IDENTITY_DIR};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

const WORKLOAD_IDENTITIES: &str = "NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES";
const WORKLOAD_BINDINGS: &str = "navigator-forgejo-workload-bindings";
const WORKLOAD_MOUNT: &str = "/etc/navigator/forgejo-workload-identities";
const RULES_IDENTITIES: &str = "NAVIGATOR_FORGEJO_RULES_IDENTITIES";
const BINDINGS: &str = "navigator-forgejo-rules-bindings";
const RUNNER: &str = "NAVIGATOR_FORGEJO_RUNNER_OWNER";
const RUNNER_AUDIENCE: &str = "NAVIGATOR_FORGEJO_RUNNER_AUDIENCE";
const PUBLISHER_AUDIENCE: &str = "NAVIGATOR_FORGEJO_RELEASE_PUBLISHER_AUDIENCE";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkloadIdentities {
    issuer: String,
    audiences: BTreeMap<String, String>,
}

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
    let workloads = coordinate(WORKLOAD_IDENTITIES);
    let operator_login = coordinate(NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV);
    ensure!(
        operator_login.is_none() || workloads.is_some(),
        "Forgejo operator login requires a workload identity"
    );
    let teams = coordinate(FORGEJO_PROJECT_TEAM_IDS);
    let non_project = coordinate(FORGEJO_NON_PROJECT_REPOSITORIES);
    if runner == (None, None, None)
        && rules.is_none()
        && workloads.is_none()
        && teams.is_none()
        && non_project.is_none()
    {
        return Ok(());
    }

    let path = root.join("kustomization.yaml");
    let mut kustomization = fs::read_to_string(&path)?;
    kustomization = with_firm_maps(root, namespace, kustomization, teams, non_project)?;
    if let Some(rules) = rules {
        let origin = coordinate(NAVIGATOR_FORGEJO_ROOT_URL_ENV)
            .context("a Forgejo rules identity requires NAVIGATOR_FORGEJO_ROOT_URL")?;
        let identities: BTreeMap<Uuid, RulesIdentity> =
            serde_json::from_str(rules).context("invalid NAVIGATOR_FORGEJO_RULES_IDENTITIES")?;
        if !identities.is_empty() {
            render_rules(root, namespace, origin, identities)?;
            kustomization = with_binding_overlay(
                &kustomization,
                "forgejo-rules-bindings.yaml",
                "patches/forgejo-rules.yaml",
            );
        }
    }
    if let Some(workloads) = workloads {
        let origin = coordinate(NAVIGATOR_FORGEJO_ROOT_URL_ENV)
            .context("Forgejo workload identities require NAVIGATOR_FORGEJO_ROOT_URL")?;
        let identities = serde_json::from_str(workloads)
            .context("invalid NAVIGATOR_FORGEJO_WORKLOAD_IDENTITIES")?;
        render_workload_identities(
            root,
            namespace,
            origin,
            identities,
            operator_login.map(|s| s.trim()),
        )?;
        kustomization = with_binding_overlay(
            &kustomization,
            "forgejo-workload-bindings.yaml",
            "patches/forgejo-workload-identities.yaml",
        );
    }
    if runner != (None, None, None) {
        let (Some(owner), Some(audience), Some(publisher)) = runner else {
            anyhow::bail!(
                "a Forgejo runner requires its organization and two integration audiences"
            );
        };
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

fn with_binding_overlay(kustomization: &str, manifest: &str, patch: &str) -> String {
    kustomization
        .replace("resources:\n", &format!("resources:\n  - {manifest}\n"))
        .replace(
            "patches:\n",
            &format!("patches:\n{}", super::web_patch_entry(patch)),
        )
}

/// Validate each configured Firm map and pass it to the web container.
fn with_firm_maps(
    root: &Path,
    namespace: &str,
    mut kustomization: String,
    teams: Option<&String>,
    non_project: Option<&String>,
) -> Result<String> {
    if let Some(teams) = teams {
        let ids: BTreeMap<Uuid, i64> =
            serde_json::from_str(teams).context("invalid NAVIGATOR_FORGEJO_PROJECT_TEAM_IDS")?;
        ensure!(
            ids.values().all(|id| *id > 0),
            "Forgejo Project team IDs must be positive"
        );
        kustomization = with_web_env(
            root,
            namespace,
            &kustomization,
            "patches/forgejo-project-teams.yaml",
            (FORGEJO_PROJECT_TEAM_IDS, teams),
        )?;
    }
    if let Some(repositories) = non_project {
        serde_json::from_str::<BTreeMap<Uuid, BTreeSet<String>>>(repositories)
            .context("invalid NAVIGATOR_FORGEJO_NON_PROJECT_REPOSITORIES")?;
        kustomization = with_web_env(
            root,
            namespace,
            &kustomization,
            "patches/forgejo-non-project-repositories.yaml",
            (FORGEJO_NON_PROJECT_REPOSITORIES, repositories),
        )?;
    }
    Ok(kustomization)
}

/// Write a patch that sets one variable on the web container and add it to
/// `kustomization`.
fn with_web_env(
    root: &Path,
    namespace: &str,
    kustomization: &str,
    patch: &str,
    (name, value): (&str, &str),
) -> Result<String> {
    write_yaml(
        &root.join(patch),
        &json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": "navigator-web", "namespace": namespace },
            "spec": { "template": { "spec": { "containers": [
                { "name": "web", "env": [{ "name": name, "value": value }] }
            ] } } }
        }),
    )?;
    Ok(kustomization.replace(
        "patches:\n",
        &format!("patches:\n{}", super::web_patch_entry(patch)),
    ))
}

fn valid_audience(audience: &str) -> bool {
    !audience.is_empty()
        && audience
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b":_-".contains(&byte))
}

fn render_workload_identities(
    root: &Path,
    namespace: &str,
    origin: &str,
    identities: WorkloadIdentities,
    operator_login: Option<&str>,
) -> Result<()> {
    let mut env = vec![json!({ "name": FORGEJO_IDENTITY_DIR, "value": WORKLOAD_MOUNT })];
    if let Some(login) = operator_login {
        ensure!(
            identities.audiences.contains_key(OPERATOR_DUTY),
            "Forgejo operator login requires an operator-git audience"
        );
        env.extend([
            json!({ "name": NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV, "value": login }),
            json!({ "name": NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV, "value": WORKLOAD_MOUNT }),
        ]);
    }
    let issuer = url::Url::parse(&identities.issuer).context("invalid Forgejo workload issuer")?;
    ensure!(
        issuer.scheme() == "https"
            && issuer.has_host()
            && issuer.username().is_empty()
            && issuer.password().is_none()
            && issuer.query().is_none()
            && issuer.fragment().is_none(),
        "Forgejo workload identities require a trusted HTTPS issuer"
    );
    ensure!(
        !identities.audiences.is_empty(),
        "Forgejo workload identities require an audience"
    );
    let mut bindings = BTreeMap::new();
    let mut sources = Vec::new();
    let mut items = Vec::new();
    let mut audiences = std::collections::BTreeSet::new();
    for (duty, audience) in identities.audiences {
        let is_firm =
            Uuid::parse_str(&duty).is_ok_and(|firm| !firm.is_nil() && firm.to_string() == duty);
        ensure!(
            matches!(
                duty.as_str(),
                "provisioner" | "release-publisher" | OPERATOR_DUTY
            ) || is_firm,
            "invalid Forgejo workload identity directory"
        );
        ensure!(
            valid_audience(&audience) && audiences.insert(audience.clone()),
            "Forgejo workload identities require distinct generated audiences"
        );
        let binding = Binding {
            origin: origin.to_owned(),
            issuer: identities.issuer.clone(),
            subject: format!("system:serviceaccount:{namespace}:navigator-web"),
            audience,
            service_account_uid: None,
        };
        items.push(json!({ "key": duty, "path": format!("{duty}/binding.json") }));
        sources.push(json!({ "serviceAccountToken": {
            "audience": binding.audience, "expirationSeconds": 600, "path": format!("{duty}/token")
        } }));
        bindings.insert(duty, serde_json::to_string(&binding)?);
    }
    sources.push(json!({ "configMap": { "name": WORKLOAD_BINDINGS, "items": items } }));
    write_yaml(
        &root.join("forgejo-workload-bindings.yaml"),
        &json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": { "name": WORKLOAD_BINDINGS, "namespace": namespace }, "data": bindings
        }),
    )?;
    write_yaml(
        &root.join("patches/forgejo-workload-identities.yaml"),
        &json!({
            "apiVersion": "apps/v1", "kind": "Deployment",
            "metadata": { "name": "navigator-web", "namespace": namespace },
            "spec": { "template": { "spec": {
                "volumes": [{ "name": WORKLOAD_BINDINGS, "projected": { "sources": sources } }],
                "containers": [{
                    "name": "web",
                    "env": env,
                    "volumeMounts": [{ "name": WORKLOAD_BINDINGS, "mountPath": WORKLOAD_MOUNT, "readOnly": true }]
                }]
            } } }
        }),
    )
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
    fn project_team_ids_reach_the_web_container_and_must_be_positive() {
        let rendered = super::super::render_manifests_with(&[]).unwrap();
        let root = rendered.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
        let project = "6e608601-5fd5-4486-8ef1-02484a475d34";
        let teams = json!({ project: 42 }).to_string();
        let coordinates = BTreeMap::from([(FORGEJO_PROJECT_TEAM_IDS.into(), teams.clone())]);
        assert!(!runner_enabled(&coordinates));
        render(&root, "navigator", &coordinates).unwrap();
        let patch: Value = serde_yaml::from_str(
            &fs::read_to_string(root.join("patches/forgejo-project-teams.yaml")).unwrap(),
        )
        .unwrap();
        assert_eq!(patch["metadata"]["namespace"], "navigator");
        assert_eq!(
            patch["spec"]["template"]["spec"]["containers"][0]["env"],
            json!([{ "name": FORGEJO_PROJECT_TEAM_IDS, "value": teams }])
        );
        let configuration = fs::read_to_string(root.join("kustomization.yaml")).unwrap();
        assert!(configuration.contains("patches/forgejo-project-teams.yaml"));

        for (invalid, message) in [
            (json!({ project: 0 }).to_string(), "must be positive"),
            (
                "not json".to_owned(),
                "invalid NAVIGATOR_FORGEJO_PROJECT_TEAM_IDS",
            ),
        ] {
            let coordinates = BTreeMap::from([(FORGEJO_PROJECT_TEAM_IDS.into(), invalid)]);
            let error = render(&root, "navigator", &coordinates).unwrap_err();
            assert!(format!("{error:#}").contains(message), "{error:#}");
        }
        assert!(runner_enabled(&BTreeMap::from([(
            RUNNER.into(),
            "sample-firm".into()
        )])));
        assert!(!runner_enabled(&BTreeMap::from([(
            RUNNER.into(),
            " ".into()
        )])));
    }

    #[test]
    fn non_project_repositories_reach_the_web_container_and_must_name_firms() {
        let rendered = super::super::render_manifests_with(&[]).unwrap();
        let root = rendered.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
        let names = json!({ "6e608601-5fd5-4486-8ef1-02484a475d34": ["shared-rules"] }).to_string();
        let coordinates =
            |value: &str| BTreeMap::from([(FORGEJO_NON_PROJECT_REPOSITORIES.into(), value.into())]);
        render(&root, "navigator", &coordinates(&names)).unwrap();
        let file = "patches/forgejo-non-project-repositories.yaml";
        let patch: Value =
            serde_yaml::from_str(&fs::read_to_string(root.join(file)).unwrap()).unwrap();
        assert_eq!(
            patch["spec"]["template"]["spec"]["containers"][0]["env"],
            json!([{ "name": FORGEJO_NON_PROJECT_REPOSITORIES, "value": names }])
        );
        assert!(fs::read_to_string(root.join("kustomization.yaml"))
            .unwrap()
            .contains(file));

        let error = render(
            &root,
            "navigator",
            &coordinates(r#"{"sample-firm":["shared-rules"]}"#),
        )
        .unwrap_err();
        assert!(
            format!("{error:#}").contains("invalid NAVIGATOR_FORGEJO_NON_PROJECT_REPOSITORIES"),
            "{error:#}"
        );
    }

    #[test]
    fn web_workload_projects_each_forgejo_duty_to_a_distinct_path() {
        let rendered = super::super::render_manifests_with(&[]).unwrap();
        let root = rendered.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
        let firm = "6e608601-5fd5-4486-8ef1-02484a475d34";
        let identities = json!({
            "issuer": "https://issuer.example.test/cluster",
            "audiences": { firm: "u:1:firm", "provisioner": "u:2:provisioner", "release-publisher": "u:3:release", "operator-git": "u:4:operator" }
        });
        let coordinates = BTreeMap::from([
            (
                NAVIGATOR_FORGEJO_ROOT_URL_ENV.into(),
                "https://forge.example.test/".into(),
            ),
            (WORKLOAD_IDENTITIES.into(), identities.to_string()),
            (
                NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV.into(),
                "navigator-operator".into(),
            ),
        ]);
        render(&root, "navigator", &coordinates).unwrap();
        let config_map: Value = serde_yaml::from_str(
            &fs::read_to_string(root.join("forgejo-workload-bindings.yaml")).unwrap(),
        )
        .unwrap();
        let patch: Value = serde_yaml::from_str(
            &fs::read_to_string(root.join("patches/forgejo-workload-identities.yaml")).unwrap(),
        )
        .unwrap();
        let pod = &patch["spec"]["template"]["spec"];
        assert_eq!(
            pod["containers"][0]["env"],
            json!([
                {"name": FORGEJO_IDENTITY_DIR, "value": WORKLOAD_MOUNT},
                {"name": NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV, "value": "navigator-operator"},
                {"name": NAVIGATOR_FORGEJO_OPERATOR_IDENTITY_DIR_ENV, "value": WORKLOAD_MOUNT},
            ])
        );
        let sources = pod["volumes"][0]["projected"]["sources"]
            .as_array()
            .unwrap();
        for (index, (duty, audience)) in [
            (firm, "u:1:firm"),
            (OPERATOR_DUTY, "u:4:operator"),
            ("provisioner", "u:2:provisioner"),
            ("release-publisher", "u:3:release"),
        ]
        .into_iter()
        .enumerate()
        {
            let binding: Binding =
                serde_json::from_str(config_map["data"][duty].as_str().unwrap()).unwrap();
            assert_eq!(binding.audience, audience);
            assert_eq!(
                binding.subject,
                "system:serviceaccount:navigator:navigator-web"
            );
            assert_eq!(
                sources[index]["serviceAccountToken"],
                json!({"audience": audience, "expirationSeconds": 600, "path": format!("{duty}/token")})
            );
            assert_eq!(
                sources[4]["configMap"]["items"][index]["path"],
                format!("{duty}/binding.json")
            );
        }
        let configuration = fs::read_to_string(root.join("kustomization.yaml")).unwrap();
        assert!(configuration.contains("forgejo-workload-bindings.yaml"));
        assert!(configuration.contains("patches/forgejo-workload-identities.yaml"));
    }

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
            (store::config::NAVIGATOR_STAGING.into(), "false".into()),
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

    /// A manifest that cannot be written stops the render before the
    /// kustomization names it.
    #[test]
    fn an_unwritable_manifest_leaves_the_kustomization_unchanged() {
        let id = "6e608601-5fd5-4486-8ef1-02484a475d34";
        let rules = json!({ id: {
            "repository": "sample-firm/team-rules", "issuer": "https://issuer.example.test/cluster",
            "audience": "u:1:rules", "service_account_uid": id
        }})
        .to_string();
        let workloads = json!({
            "issuer": "https://issuer.example.test/cluster",
            "audiences": { id: "u:1:firm", "provisioner": "u:2:provisioner", "release-publisher": "u:3:release" }
        })
        .to_string();
        for (key, value, manifest) in [
            (
                FORGEJO_PROJECT_TEAM_IDS,
                json!({ id: 42 }).to_string(),
                "patches/forgejo-project-teams.yaml",
            ),
            (
                FORGEJO_NON_PROJECT_REPOSITORIES,
                json!({ id: ["shared-rules"] }).to_string(),
                "patches/forgejo-non-project-repositories.yaml",
            ),
            (
                RULES_IDENTITIES,
                rules.clone(),
                "forgejo-rules-bindings.yaml",
            ),
            (RULES_IDENTITIES, rules, "patches/forgejo-rules.yaml"),
            (
                WORKLOAD_IDENTITIES,
                workloads.clone(),
                "forgejo-workload-bindings.yaml",
            ),
            (
                WORKLOAD_IDENTITIES,
                workloads,
                "patches/forgejo-workload-identities.yaml",
            ),
        ] {
            let rendered = super::super::render_manifests_with(&[]).unwrap();
            let root = rendered.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
            let before = fs::read_to_string(root.join("kustomization.yaml")).unwrap();
            fs::create_dir(root.join(manifest)).unwrap();
            let coordinates = BTreeMap::from([
                (
                    NAVIGATOR_FORGEJO_ROOT_URL_ENV.into(),
                    "https://forge.example.test/".into(),
                ),
                (key.into(), value),
                (store::config::NAVIGATOR_STAGING.into(), "false".into()),
            ]);
            assert!(
                render(&root, "navigator", &coordinates).is_err(),
                "{manifest}"
            );
            assert_eq!(
                fs::read_to_string(root.join("kustomization.yaml")).unwrap(),
                before
            );
        }
    }

    /// An empty rules map renders no binding, and a workload without an
    /// operator login names none.
    #[test]
    fn optional_identities_are_omitted() {
        let rendered = super::super::render_manifests_with(&[]).unwrap();
        let root = rendered.path().join(super::super::GKE_KUSTOMIZE_SUBPATH);
        let coordinates = BTreeMap::from([
            (
                NAVIGATOR_FORGEJO_ROOT_URL_ENV.into(),
                "https://forge.example.test/".into(),
            ),
            (RULES_IDENTITIES.into(), "{}".into()),
            (
                WORKLOAD_IDENTITIES.into(),
                json!({
                    "issuer": "https://issuer.example.test/cluster",
                    "audiences": { "6e608601-5fd5-4486-8ef1-02484a475d34": "u:1:firm", "provisioner": "u:2:provisioner", "release-publisher": "u:3:release" }
                })
                .to_string(),
            ),
        ]);
        render(&root, "navigator", &coordinates).unwrap();
        assert!(!root.join("forgejo-rules-bindings.yaml").exists());
        let patch =
            fs::read_to_string(root.join("patches/forgejo-workload-identities.yaml")).unwrap();
        assert!(
            !patch.contains(NAVIGATOR_FORGEJO_OPERATOR_LOGIN_ENV),
            "{patch}"
        );
    }
}
