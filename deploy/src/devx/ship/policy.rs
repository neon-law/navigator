use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use serde_json::{json, Value};

const CUE_VERSION: &str = "cue version v0.14.2";
const POLICY: &str = include_str!("release.cue");

pub(in crate::devx) fn documents(manifest: &str) -> Result<Vec<Value>> {
    serde_yaml::Deserializer::from_str(manifest)
        .map(|doc| Value::deserialize(doc).context("parse release manifest"))
        .filter(|doc| !matches!(doc, Ok(Value::Null)))
        .collect()
}

pub(in crate::devx) fn pinned_image(kustomization: &str) -> Result<String> {
    let source: Value = serde_yaml::from_str(kustomization)?;
    let name = source["images"][0]["newName"]
        .as_str()
        .context("missing image repository")?;
    let digest = source["images"][0]["digest"]
        .as_str()
        .context("missing image digest")?;
    Ok(format!("{name}@{digest}"))
}

pub(in crate::devx) struct ExpectedImages<'a> {
    pub postgres: &'a str,
    pub forgejo: &'a str,
    pub web: &'a str,
    pub operator: &'a str,
}

fn named<'a>(list: &'a Value, name: &str) -> &'a Value {
    list.as_array()
        .and_then(|items| items.iter().find(|item| item["name"] == name))
        .unwrap_or(&Value::Null)
}

fn pod(document: &Value) -> &Value {
    &document["spec"]["template"]["spec"]
}

fn container<'a>(document: &'a Value, name: &str) -> &'a Value {
    named(&pod(document)["containers"], name)
}

fn env<'a>(container: &'a Value, name: &str) -> &'a Value {
    named(&container["env"], name)
}

fn claim(document: &Value) -> Value {
    let spec = &document["spec"];
    let claim = &spec["volumeClaimTemplates"][0];
    json!({
        "deleted": spec["persistentVolumeClaimRetentionPolicy"]["whenDeleted"],
        "scaled": spec["persistentVolumeClaimRetentionPolicy"]["whenScaled"],
        "name": claim["metadata"]["name"],
        "class": claim["spec"]["storageClassName"].as_str().unwrap_or_default(),
    })
}

fn secret<'a>(doc: &'a Value, volume: &str) -> &'a Value {
    &named(&pod(doc)["volumes"], volume)["secret"]["secretName"]
}

fn login(doc: &Value, container_name: &str) -> Value {
    let container = container(doc, container_name);
    let password = &env(container, "NAVIGATOR_POSTGRES_PASSWORD")["valueFrom"]["secretKeyRef"];
    let certificate = env(container, "NAVIGATOR_POSTGRES_ROOT_CERT")["value"].as_str();
    let ca = container["volumeMounts"]
        .as_array()
        .and_then(|mounts| {
            mounts.iter().find(|mount| {
                mount["readOnly"] == true
                    && mount["mountPath"].as_str().is_some_and(|path| {
                        certificate.is_some_and(|cert| cert == format!("{path}/ca.crt"))
                    })
            })
        })
        .and_then(|mount| mount["name"].as_str());
    json!({
        "user": env(container, "NAVIGATOR_POSTGRES_USER")["value"],
        "password": [password["name"], password["key"]],
        "ca": ca.map(|name| secret(doc, name)),
    })
}

fn database_env<'a>(doc: &'a Value, name: &str, client: &'a Value) -> &'a Value {
    let entry = env(container(doc, name), "NAVIGATOR_POSTGRES_DATABASE");
    if entry["valueFrom"]["configMapKeyRef"]
        == json!({"name": "navigator-postgres-client", "key": "database"})
    {
        &client["data"]["database"]
    } else {
        &entry["value"]
    }
}

fn projection(docs: &[Value], expected: &ExpectedImages<'_>, gke: bool) -> Result<Value> {
    let object = |kind: &str, name: &str| -> Result<&Value> {
        let mut matches = docs
            .iter()
            .filter(|doc| doc["kind"] == kind && doc["metadata"]["name"] == name);
        let doc = matches
            .next()
            .with_context(|| format!("missing {kind}/{name} in release render"))?;
        ensure!(
            matches.next().is_none(),
            "duplicate {kind}/{name} in release render"
        );
        Ok(doc)
    };
    let postgres = object("StatefulSet", "navigator-postgres")?;
    let forgejo = object("StatefulSet", "navigator-forgejo")?;
    let client = object("ConfigMap", "navigator-postgres-client")?;
    let web = object("Deployment", "navigator-web")?;
    let roles = object("Job", "navigator-postgres-roles")?;
    let forgejo_database = object("Job", "navigator-forgejo-database")?;
    let migration = object("Job", "navigator-migrate")?;
    let admission = object("Job", "navigator-postgres-application-readiness")?;
    let reclaim = if gke {
        object("StorageClass", "navigator-postgres-retain")?["reclaimPolicy"].clone()
    } else {
        json!("")
    };
    let init = &pod(forgejo)["initContainers"];
    Ok(json!({
        "gke": gke,
        "expected": {
            "postgres": expected.postgres, "forgejo": expected.forgejo,
            "web": expected.web, "operator": expected.operator,
        },
        "storage": {"postgres": claim(postgres), "forgejo": claim(forgejo), "reclaim": reclaim},
        "database": {
            "migration": database_env(migration, "migrate", client),
            "admission": database_env(admission, "admission", client),
            "postgres": env(container(postgres, "postgres"), "POSTGRES_DB")["value"],
            "client": client["data"]["database"],
            "web": database_env(web, "web", client),
        },
        "credentials": {
            "web": login(web, "web"),
            "admission": login(admission, "admission"),
            "migration": login(migration, "migrate"),
            "forgejo": {
                "provision": secret(forgejo_database, "database"),
                "config": secret(forgejo, "config-base"),
                "ca": secret(forgejo, "postgres-ca"),
            },
        },
        "images": {
            "postgres": container(postgres, "postgres")["image"],
            "roles": container(roles, "roles")["image"],
            "forgejoDatabase": container(forgejo_database, "database")["image"],
            "forgejo": container(forgejo, "forgejo")["image"],
            "forgejoInit": [named(init, "admission")["image"], named(init, "identity")["image"]],
            "migration": container(migration, "migrate")["image"],
            "web": container(web, "web")["image"],
            "admission": container(admission, "admission")["image"],
        },
    }))
}

pub(in crate::devx) fn validate(
    docs: &[Value],
    expected: &ExpectedImages<'_>,
    gke: bool,
) -> Result<()> {
    vet(&projection(docs, expected, gke)?)
}

fn vet(input: &Value) -> Result<()> {
    let version = Command::new("cue")
        .arg("version")
        .output()
        .context("run pinned CUE CLI")?;
    ensure!(
        version.status.success()
            && String::from_utf8_lossy(&version.stdout).lines().next() == Some(CUE_VERSION),
        "release manifest validation requires {CUE_VERSION}"
    );
    let tmp = tempfile::tempdir().context("create CUE policy directory")?;
    let policy = tmp.path().join("release.cue");
    std::fs::write(&policy, POLICY)?;
    let mut cue = Command::new("cue")
        .args(["vet", "-c", "-d", "#Release"])
        .arg(&policy)
        .args(["json:", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("start CUE release validation")?;
    // CUE diagnostics can quote the input. Report a rule group separately via
    // tests, and keep validation subprocess output out of release logs.
    cue.stdin
        .take()
        .context("open CUE stdin")?
        .write_all(&serde_json::to_vec(input)?)?;
    ensure!(
        cue.wait()?.success(),
        "CUE rejected release storage, database, credentials, or image identities"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires pinned CUE; run the KIND release proof"]
    fn cue_policy_fixtures() -> Result<()> {
        let mut valid: Value = serde_json::from_str(include_str!("release-valid.json"))?;
        vet(&valid)?;
        for (path, failure) in [
            ("/storage/postgres/deleted", json!("Delete")),
            ("/storage/forgejo/scaled", json!("Delete")),
            ("/storage/reclaim", json!("Delete")),
            ("/database/web", json!("forgejo")),
            (
                "/credentials/web/password/0",
                json!("navigator-postgres-auth"),
            ),
            (
                "/credentials/forgejo/provision",
                json!("navigator-postgres-app"),
            ),
            ("/images/roles", json!("postgres:latest")),
            (
                "/images/migration",
                json!("release.example/neon-server:wrong"),
            ),
            (
                "/images/admission",
                json!("release.example/navigator-ops:wrong"),
            ),
        ] {
            let mut invalid = valid.clone();
            *invalid.pointer_mut(path).expect("fixture field") = failure;
            assert!(vet(&invalid).is_err(), "CUE accepted {path}");
        }
        valid["gke"] = json!(false);
        for field in ["web", "migration", "admission"] {
            valid["database"][field] = json!("navigator_native_0123456789abcdef0123456789abcdef");
        }
        vet(&valid)?;
        Ok(())
    }
}
