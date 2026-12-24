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
    vet("cue", &projection(docs, expected, gke)?)
}

/// Run `cue` (the pinned CLI, or a test's stand-in) over the policy input.
fn vet(cue: &str, input: &Value) -> Result<()> {
    let version = Command::new(cue)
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
    let mut cue = Command::new(cue)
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

    const P: &str = "fixture.example/postgres@sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const F: &str = "fixture.example/forgejo@sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const W: &str = "fixture.example/neon-server:26.12.17";
    const O: &str = "fixture.example/navigator-ops:26.12.17";

    fn expected() -> ExpectedImages<'static> {
        ExpectedImages {
            postgres: P,
            forgejo: F,
            web: W,
            operator: O,
        }
    }

    fn storage(kind: &str, name: &str, pod: &str) -> String {
        format!(
            "kind: {kind}
metadata: {{name: {name}}}
spec:
  persistentVolumeClaimRetentionPolicy: {{whenDeleted: Retain, whenScaled: Retain}}
  volumeClaimTemplates:
  - metadata: {{name: data}}
    spec: {{storageClassName: navigator-postgres-retain}}
  template:
    spec:
{pod}"
        )
    }

    /// A workload whose container reads the shared client database and logs in
    /// with `user`, a password secret, and a read-only CA mount.
    fn client(kind: &str, name: &str, container: &str, image: &str, login: (&str, &str)) -> String {
        let (user, secret) = login;
        let database = if container == "migrate" {
            "value: navigator".to_owned()
        } else {
            "valueFrom: {configMapKeyRef: {name: navigator-postgres-client, key: database}}"
                .to_owned()
        };
        format!(
            "kind: {kind}
metadata: {{name: {name}}}
spec:
  template:
    spec:
      containers:
      - name: {container}
        image: {image}
        env:
        - {{name: NAVIGATOR_POSTGRES_DATABASE, {database}}}
        - {{name: NAVIGATOR_POSTGRES_USER, value: {user}}}
        - name: NAVIGATOR_POSTGRES_PASSWORD
          valueFrom: {{secretKeyRef: {{name: {secret}, key: password}}}}
        - {{name: NAVIGATOR_POSTGRES_ROOT_CERT, value: /etc/postgres/ca.crt}}
        volumeMounts:
        - {{name: scratch, mountPath: /etc/postgres}}
        - {{name: postgres-ca, mountPath: /etc/postgres, readOnly: true}}
      volumes:
      - {{name: postgres-ca, secret: {{secretName: {secret}}}}}"
        )
    }

    fn render() -> String {
        [
            storage(
                "StatefulSet",
                "navigator-postgres",
                &format!(
                    "      containers:
      - name: postgres
        image: {P}
        env: [{{name: POSTGRES_DB, value: navigator}}]"
                ),
            ),
            storage(
                "StatefulSet",
                "navigator-forgejo",
                &format!(
                    "      initContainers:
      - {{name: admission, image: {F}}}
      - {{name: identity, image: {F}}}
      containers: [{{name: forgejo, image: {F}}}]
      volumes:
      - {{name: config-base, secret: {{secretName: navigator-forgejo-config}}}}
      - {{name: postgres-ca, secret: {{secretName: navigator-forgejo-postgres-ca}}}}"
                ),
            ),
            "kind: ConfigMap\nmetadata: {name: navigator-postgres-client}\ndata: {database: navigator}"
                .to_owned(),
            client(
                "Deployment",
                "navigator-web",
                "web",
                W,
                ("navigator_app", "navigator-postgres-app"),
            ),
            format!(
                "kind: Job\nmetadata: {{name: navigator-postgres-roles}}\nspec: {{template: {{spec: {{containers: [{{name: roles, image: {P}}}]}}}}}}"
            ),
            format!(
                "kind: Job
metadata: {{name: navigator-forgejo-database}}
spec:
  template:
    spec:
      containers: [{{name: database, image: {P}}}]
      volumes: [{{name: database, secret: {{secretName: navigator-forgejo-database}}}}]"
            ),
            client(
                "Job",
                "navigator-migrate",
                "migrate",
                W,
                ("navigator_owner", "navigator-postgres-migrator"),
            ),
            client(
                "Job",
                "navigator-postgres-application-readiness",
                "admission",
                O,
                ("navigator_app", "navigator-postgres-app"),
            ),
            "kind: StorageClass\nmetadata: {name: navigator-postgres-retain}\nreclaimPolicy: Retain"
                .to_owned(),
        ]
        .join("\n---\n")
            + "\n---\n"
    }

    #[test]
    fn a_release_render_projects_onto_the_policy_input_the_cue_fixture_accepts() -> Result<()> {
        let docs = documents(&render())?;
        assert_eq!(docs.len(), 9, "empty YAML documents are dropped");
        let valid: Value = serde_json::from_str(include_str!("release-valid.json"))?;
        assert_eq!(projection(&docs, &expected(), true)?, valid);
        Ok(())
    }

    #[test]
    fn a_kind_render_needs_no_retain_storage_class() -> Result<()> {
        let docs: Vec<Value> = documents(&render())?
            .into_iter()
            .filter(|doc| doc["kind"] != "StorageClass")
            .collect();
        let error = projection(&docs, &expected(), true).unwrap_err();
        assert_eq!(
            error.to_string(),
            "missing StorageClass/navigator-postgres-retain in release render"
        );
        let kind = projection(&docs, &expected(), false)?;
        assert_eq!(kind["gke"], json!(false));
        assert_eq!(kind["storage"]["reclaim"], json!(""));
        Ok(())
    }

    #[test]
    fn a_missing_or_duplicated_release_object_fails_before_cue_runs() -> Result<()> {
        let mut docs = documents(&render())?;
        docs.push(docs[3].clone());
        let error = validate(&docs, &expected(), true).unwrap_err();
        assert_eq!(
            error.to_string(),
            "duplicate Deployment/navigator-web in release render"
        );
        docs.pop();
        docs.retain(|doc| doc["metadata"]["name"] != "navigator-migrate");
        let error = validate(&docs, &expected(), true).unwrap_err();
        assert_eq!(
            error.to_string(),
            "missing Job/navigator-migrate in release render"
        );
        Ok(())
    }

    #[test]
    fn a_writable_or_unmatched_certificate_mount_names_no_ca_secret() -> Result<()> {
        let mut docs = documents(&render())?;
        let web = docs
            .iter_mut()
            .find(|doc| doc["kind"] == "Deployment")
            .expect("web");
        web["spec"]["template"]["spec"]["containers"][0]["volumeMounts"][1]["readOnly"] =
            json!(false);
        let migrate = docs
            .iter_mut()
            .find(|doc| doc["metadata"]["name"] == "navigator-migrate")
            .expect("migrate");
        migrate["spec"]["template"]["spec"]["containers"][0]["env"][3]["value"] =
            json!("/elsewhere/ca.crt");
        let projected = projection(&docs, &expected(), true)?;
        assert_eq!(projected["credentials"]["web"]["ca"], Value::Null);
        assert_eq!(projected["credentials"]["migration"]["ca"], Value::Null);
        assert_eq!(
            projected["credentials"]["admission"]["ca"],
            json!("navigator-postgres-app")
        );
        Ok(())
    }

    #[test]
    fn a_database_read_from_another_config_map_is_taken_literally() -> Result<()> {
        let mut docs = documents(&render())?;
        let web = docs
            .iter_mut()
            .find(|doc| doc["kind"] == "Deployment")
            .expect("web");
        web["spec"]["template"]["spec"]["containers"][0]["env"][0]["valueFrom"]
            ["configMapKeyRef"]["name"] = json!("example-other");
        let projected = projection(&docs, &expected(), true)?;
        assert_eq!(projected["database"]["web"], Value::Null);
        assert_eq!(projected["database"]["admission"], json!("navigator"));
        Ok(())
    }

    #[test]
    fn a_release_render_that_is_not_yaml_is_refused() {
        let error = documents("kind: [unterminated").unwrap_err();
        assert_eq!(error.to_string(), "parse release manifest");
    }

    #[test]
    fn the_pinned_image_is_the_repository_at_its_digest() -> Result<()> {
        assert_eq!(
            pinned_image(
                "images:\n- name: postgres\n  newName: registry.example/postgres\n  digest: sha256:abc\n"
            )
            .unwrap(),
            "registry.example/postgres@sha256:abc"
        );
        let pinned = pinned_image(include_str!("../../../../k8s/postgres/kustomization.yaml"))?;
        assert!(pinned.contains("@sha256:"), "{pinned}");
        assert_eq!(
            pinned_image("images:\n- newName: registry.example/postgres\n")
                .unwrap_err()
                .to_string(),
            "missing image digest"
        );
        assert_eq!(
            pinned_image("images:\n- digest: sha256:abc\n")
                .unwrap_err()
                .to_string(),
            "missing image repository"
        );
        assert!(pinned_image("images: [").is_err());
        Ok(())
    }

    /// A stand-in `cue` that prints `version_line`, keeps the vetted input and
    /// policy beside itself, and accepts only a GKE release.
    fn fake_cue(dir: &std::path::Path, version_line: &str) -> String {
        stub_cue(
            dir,
            version_line,
            "grep -q '\"gke\":true' \"$dir/input.json\"",
        )
    }

    /// A verdict that admits only the two releases written beside the stand-in.
    const ADMITS_THE_GOOD_RELEASES: &str = "cmp -s \"$dir/true.json\" \"$dir/input.json\" || \
                                            cmp -s \"$dir/false.json\" \"$dir/input.json\"";

    /// The pinned version of `cue`, which accepts an input when `verdict` does.
    fn judging_cue(dir: &std::path::Path, verdict: &str) -> String {
        stub_cue(dir, CUE_VERSION, verdict)
    }

    fn stub_cue(dir: &std::path::Path, version_line: &str, verdict: &str) -> String {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join("cue");
        std::fs::write(
            &path,
            format!(
                "#!/bin/sh
dir=$(dirname \"$0\")
case \"$1\" in
  version) printf '%s\\n' '{version_line}' 'go version fixture' ;;
  vet) cp \"$5\" \"$dir/policy.cue\"; cat > \"$dir/input.json\"; {verdict} ;;
esac
"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path.to_str().unwrap().to_owned()
    }

    #[test]
    fn cue_vets_the_projection_on_stdin_with_the_bundled_policy() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let cue = fake_cue(dir.path(), CUE_VERSION);
        let mut input = projection(&documents(&render())?, &expected(), true)?;
        vet(&cue, &input)?;
        let piped: Value = serde_json::from_slice(&std::fs::read(dir.path().join("input.json"))?)?;
        assert_eq!(piped, input);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("policy.cue"))?,
            POLICY
        );

        input["gke"] = json!(false);
        assert_eq!(
            vet(&cue, &input).unwrap_err().to_string(),
            "CUE rejected release storage, database, credentials, or image identities"
        );
        Ok(())
    }

    #[test]
    fn another_cue_version_or_no_cue_refuses_before_vetting() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let input = json!({"gke": true});
        let cue = fake_cue(dir.path(), "cue version v0.13.0");
        assert_eq!(
            vet(&cue, &input).unwrap_err().to_string(),
            format!("release manifest validation requires {CUE_VERSION}")
        );
        assert!(!dir.path().join("input.json").exists());
        let absent = dir.path().join("absent-cue");
        assert_eq!(
            vet(absent.to_str().unwrap(), &input)
                .unwrap_err()
                .to_string(),
            "run pinned CUE CLI"
        );
        Ok(())
    }

    /// The CUE that `scripts/kind-release.sh` names in `NAVIGATOR_TEST_CUE`, or the stand-in without that setting. A
    /// named CUE that is missing or of another version fails the proof.
    fn proof_cue(named: Option<std::ffi::OsString>, stand_in: String) -> Result<String> {
        let cue = named.map_or(Ok(stand_in), std::ffi::OsString::into_string);
        let cue = cue.ok().context("NAVIGATOR_TEST_CUE is not UTF-8")?;
        eprintln!("release policy proof: {cue}");
        Ok(cue)
    }

    #[test]
    fn cue_policy_fixtures() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let good = valid_release()?;
        std::fs::write(dir.path().join("true.json"), good.to_string())?;
        let native = native_release(good).to_string();
        std::fs::write(dir.path().join("false.json"), native)?;
        let stand_in = judging_cue(dir.path(), ADMITS_THE_GOOD_RELEASES);
        let named = std::env::var_os("NAVIGATOR_TEST_CUE");
        let cue = proof_cue(named, stand_in.clone())?;
        check_policy(&cue)?;

        let absent = proof_cue(Some("/nonexistent/navigator-test-cue".into()), stand_in)?;
        assert_eq!(
            check_policy(&absent).unwrap_err().to_string(),
            "run pinned CUE CLI"
        );
        Ok(())
    }

    /// The release proof fails on a policy that lets one bad release through
    /// or refuses a good one, so a green proof means the policy holds.
    #[test]
    fn the_policy_proof_passes_only_when_exactly_the_good_releases_are_admitted() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let good = |gke: bool| -> Result<()> {
            let release = if gke {
                valid_release()?
            } else {
                native_release(valid_release()?)
            };
            std::fs::write(dir.path().join(format!("{gke}.json")), release.to_string())?;
            Ok(())
        };
        let cue = judging_cue(dir.path(), ADMITS_THE_GOOD_RELEASES);
        assert!(check_policy(&cue).is_err(), "nothing is admitted yet");
        good(true)?;
        assert!(check_policy(&cue).is_err(), "the native release is refused");
        good(false)?;
        check_policy(&cue)?;

        let permissive = judging_cue(dir.path(), "true");
        assert_eq!(
            check_policy(&permissive).unwrap_err().to_string(),
            "CUE accepted /storage/postgres/deleted"
        );
        Ok(())
    }

    fn valid_release() -> Result<Value> {
        Ok(serde_json::from_str(include_str!("release-valid.json"))?)
    }

    fn native_release(mut release: Value) -> Value {
        release["gke"] = json!(false);
        for field in ["web", "migration", "admission"] {
            release["database"][field] = json!("navigator_native_0123456789abcdef0123456789abcdef");
        }
        release
    }

    fn check_policy(cue: &str) -> Result<()> {
        let valid = valid_release()?;
        vet(cue, &valid)?;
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
            ensure!(vet(cue, &invalid).is_err(), "CUE accepted {path}");
        }
        vet(cue, &native_release(valid))
    }
}
