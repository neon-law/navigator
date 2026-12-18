use std::path::Path;

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgSslMode};
use store::postgres::native_origin::{self, TierBinding};
use uuid::Uuid;

use super::{
    apply_secrets, ensure_rauthy, ensure_seed, ensure_signing_key, finish_forgejo, kustomize,
    secret_manifest, Kube, Seed,
};
use crate::devx::{
    self,
    ship::{policy, run_ordered_release, ReleaseStep},
    KindConfig,
};
use crate::KindReleaseFailure;

const MIGRATION: &str = "navigator-migrate";
const ADMISSION: &str = "navigator-postgres-application-readiness";
const ROLES: &str = "navigator-postgres-roles";
const FORGEJO_DATABASE: &str = "navigator-forgejo-database";
const WEB: &str = "navigator-web";

/// The release proof uses the same step order and success barriers as ship.
/// KIND owns its generated credentials and the provenance of its fresh database.
pub(in crate::devx) fn run(
    cfg: &KindConfig,
    web_image: &str,
    operator_image: &str,
    failure: Option<KindReleaseFailure>,
) -> Result<()> {
    ensure!(
        cfg.cluster.starts_with("navigator-release-") && std::env::var_os("KUBECONFIG").is_some(),
        "select a disposable navigator-release-* KIND cluster and its kubeconfig"
    );
    ensure!(
        cfg.namespace == "navigator",
        "the KIND release uses the navigator namespace"
    );
    let root = devx::workspace_root()?;
    let kube = Kube::new(cfg);
    let namespace_uid: Uuid = kube
        .output(&[
            "get",
            "namespace",
            &cfg.namespace,
            "-o",
            "jsonpath={.metadata.uid}",
        ])?
        .parse()
        .context("read disposable namespace identity")?;
    let database = native_origin::database_name(namespace_uid)?;
    let binding = TierBinding {
        tier_id: namespace_uid,
        namespace_uid,
        cluster_name: cfg.cluster.clone(),
    };

    let manifests = render_manifests(&root, cfg, web_image, operator_image, &database, failure)?;
    eprintln!("PASS: CUE validated final KIND release manifests");

    let control_plane = devx::orchestrate::verify_fixture_port(cfg)?;
    devx::orchestrate::apply_postgres_host_ingress(cfg, &kube, &control_plane)?;
    ensure_rauthy(&root, cfg, &kube)?;
    let seed = ensure_seed(&kube)?;
    ensure_signing_key(&kube)?;
    apply_secrets(cfg, &kube, &seed)?;
    let tls = kube
        .secret("navigator-postgres-tls")?
        .context("KIND PostgreSQL TLS missing")?;
    let ca = devx::postgres_fixture::trust_anchor(&tls)?;
    let dbos = "navigator-postgres-dbos";
    if kube.secret(dbos)?.is_none() {
        kube.apply(&secret_manifest(
            dbos,
            &cfg.namespace,
            "Opaque",
            &std::collections::BTreeMap::from([
                ("password".into(), devx::seaweedfs::random_hex()),
                ("ca.crt".into(), ca.to_owned()),
                ("ingress-token".into(), devx::seaweedfs::random_hex()),
            ]),
        )?)?;
    }
    let temp = tempfile::tempdir()?;
    let trust_anchor = temp.path().join("ca.crt");
    std::fs::write(&trust_anchor, ca)?;
    let admin = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(cfg.postgres_port)
        .database("postgres")
        .username("postgres")
        .password(&seed.postgres_password)
        .ssl_mode(PgSslMode::VerifyFull)
        .ssl_root_cert(&trust_anchor);
    run_stages(
        &root,
        cfg,
        &kube,
        &seed,
        &manifests,
        &FixtureDatabase {
            name: &database,
            admin: &admin,
            binding: &binding,
        },
    )
}

struct ReleaseManifests {
    services: Vec<Value>,
    migrations: Vec<Value>,
    admission: Vec<Value>,
    app: Vec<Value>,
}

fn render_manifests(
    root: &Path,
    cfg: &KindConfig,
    web_image: &str,
    operator_image: &str,
    database: &str,
    failure: Option<KindReleaseFailure>,
) -> Result<ReleaseManifests> {
    let mut services = policy::documents(&super::super::align_issuer(
        &kustomize(root, "k8s/overlays/kind/forgejo")?,
        cfg.rauthy_port,
    ))?;
    let mut migrations = policy::documents(&kustomize(root, "k8s/postgres/migrate")?)?;
    let mut admission = policy::documents(&kustomize(root, "k8s/postgres/admission")?)?;
    migrations.retain(|doc| is(doc, "Job", MIGRATION));
    admission.retain(|doc| is(doc, "Job", ADMISSION));
    let mut app = policy::documents(&super::super::align_issuer(
        &kustomize(root, "k8s/overlays/kind")?,
        cfg.rauthy_port,
    ))?;
    app.retain(|doc| {
        let name = name(doc);
        doc["kind"] != "Namespace"
            && doc["kind"] != "Ingress"
            && !name.starts_with("navigator-postgres")
            && !name.starts_with("rauthy")
    });

    set_workload(
        &mut migrations,
        "Job",
        MIGRATION,
        "migrate",
        web_image,
        database,
    )?;
    set_workload(
        &mut admission,
        "Job",
        ADMISSION,
        "admission",
        operator_image,
        database,
    )?;
    configure_dbos(&mut app, database)?;
    let web_deploy = app
        .iter_mut()
        .find(|doc| is(doc, "Deployment", WEB))
        .context("KIND web is missing")?;
    web_deploy["spec"]["replicas"] = json!(1);
    web_deploy["spec"]["strategy"] = json!({"type": "Recreate"});
    web_deploy["spec"]["template"]["spec"]["terminationGracePeriodSeconds"] = json!(5);
    let web = set_workload(&mut app, "Deployment", WEB, "web", web_image, database)?;
    set_env(
        web,
        "NAVIGATOR_KIND_FIXTURE_READY",
        json!({"value": "true"}),
    )?;
    let redirect = format!("http://localhost:{}/auth/callback", cfg.web_port);
    set_env(web, "OAUTH_REDIRECT_URI", json!({"value": redirect}))?;
    if matches!(failure, Some(KindReleaseFailure::Migration)) {
        migrations[0]["spec"]["template"]["spec"]["containers"][0]["args"] =
            json!(["--dir", "/nonexistent-release-migrations"]);
    }
    if matches!(failure, Some(KindReleaseFailure::Manifest)) {
        let postgres = services
            .iter_mut()
            .find(|doc| is(doc, "StatefulSet", "navigator-postgres"))
            .context("KIND PostgreSQL StatefulSet missing")?;
        postgres["spec"]["persistentVolumeClaimRetentionPolicy"]["whenDeleted"] = json!("Delete");
    }

    let postgres_pin =
        policy::pinned_image(include_str!("../../../../k8s/postgres/kustomization.yaml"))?;
    let forgejo_pin =
        policy::pinned_image(include_str!("../../../../k8s/forgejo/kustomization.yaml"))?;
    let all = [&services, &migrations, &admission, &app]
        .into_iter()
        .flatten()
        .cloned()
        .collect::<Vec<_>>();
    policy::validate(
        &all,
        &policy::ExpectedImages {
            postgres: &postgres_pin,
            forgejo: &forgejo_pin,
            web: web_image,
            operator: operator_image,
        },
        false,
    )?;
    Ok(ReleaseManifests {
        services,
        migrations,
        admission,
        app,
    })
}

struct FixtureDatabase<'a> {
    name: &'a str,
    admin: &'a PgConnectOptions,
    binding: &'a TierBinding,
}

fn run_stages(
    root: &Path,
    cfg: &KindConfig,
    kube: &Kube,
    seed: &Seed,
    manifests: &ReleaseManifests,
    database: &FixtureDatabase<'_>,
) -> Result<()> {
    let ReleaseManifests {
        services,
        migrations,
        admission,
        app,
    } = manifests;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;

    run_ordered_release(|step| {
        eprintln!("==> KIND release {step:?}");
        match step {
            ReleaseStep::Postgres => {
                apply(
                    kube,
                    services.iter().filter(|doc| {
                        name(doc).starts_with("navigator-postgres") && !is(doc, "Job", ROLES)
                    }),
                )?;
                kube.wait_rollout("statefulset/navigator-postgres", "300s")?;
                runtime.block_on(async {
                    devx::orchestrate::wait_for_native_postgres(database.admin).await?;
                    let pg = store::postgres::PostgresDb::connect(database.admin.clone()).await?;
                    let exists: bool = sqlx::query_scalar(
                        "SELECT EXISTS (SELECT FROM pg_database WHERE datname = $1)",
                    )
                    .bind(database.name)
                    .fetch_one(pg.pool())
                    .await?;
                    pg.pool().close().await;
                    if exists {
                        native_origin::resume(
                            database.admin.clone(),
                            database.binding.namespace_uid,
                            database.binding.clone(),
                        )
                        .await?;
                    } else {
                        native_origin::create(
                            database.admin.clone(),
                            database.binding.namespace_uid,
                            database.binding.clone(),
                        )
                        .await?
                        .initialize()
                        .await?;
                    }
                    Ok::<(), anyhow::Error>(())
                })
            }
            ReleaseStep::PostgresRoles => job(kube, ROLES, services),
            ReleaseStep::NavigatorMigrations => job(kube, MIGRATION, migrations),
            ReleaseStep::ForgejoDatabase => {
                apply(
                    kube,
                    services
                        .iter()
                        .filter(|doc| is(doc, "ConfigMap", FORGEJO_DATABASE)),
                )?;
                job(kube, FORGEJO_DATABASE, services)
            }
            ReleaseStep::Forgejo => {
                apply(
                    kube,
                    services.iter().filter(|doc| {
                        !name(doc).starts_with("navigator-postgres")
                            && name(doc) != FORGEJO_DATABASE
                    }),
                )?;
                kube.wait_rollout("statefulset/navigator-forgejo", "600s")?;
                finish_forgejo(root, cfg, kube, seed)
            }
            ReleaseStep::ApplicationReadiness => job(kube, ADMISSION, admission),
            ReleaseStep::RetireAutomaticMirrorRecovery => Ok(()),
            ReleaseStep::Application => {
                devx::seaweedfs::prepare(&cfg.namespace)?;
                apply(kube, app.iter())?;
                kube.wait_rollout("statefulset/seaweedfs", "300s")?;
                devx::seaweedfs::bootstrap(cfg)?;
                kube.wait_rollout("deployment/navigator-web", "600s")
            }
        }?;
        eprintln!("PASS: KIND release {step:?}");
        Ok(())
    })
}

fn name(doc: &Value) -> &str {
    doc["metadata"]["name"].as_str().unwrap_or_default()
}

fn is(doc: &Value, kind: &str, object: &str) -> bool {
    doc["kind"] == kind && name(doc) == object
}

fn configure_dbos(docs: &mut [Value], database: &str) -> Result<()> {
    let patch = policy::documents(include_str!(
        "../../../../examples/deploy/k8s/gke/postgres/web/web-dbos.yaml"
    ))?;
    let patch = &patch[0]["spec"]["template"]["spec"];
    let doc = docs
        .iter_mut()
        .find(|doc| is(doc, "Deployment", WEB))
        .context("KIND web is missing")?;
    let pod = &mut doc["spec"]["template"]["spec"];
    let container = pod["containers"]
        .as_array_mut()
        .and_then(|items| items.iter_mut().find(|item| item["name"] == "web"))
        .context("KIND web container is missing")?;
    for variable in patch["containers"][0]["env"]
        .as_array()
        .context("DBOS environment is missing")?
    {
        let key = variable["name"]
            .as_str()
            .context("DBOS environment name is missing")?;
        set_env(container, key, variable.clone())?;
    }
    set_env(
        container,
        "NAVIGATOR_DBOS_DATABASE",
        json!({"value": database}),
    )?;
    set_env(
        container,
        workflows::trigger::DBOS_INGRESS_TOKEN_ENV,
        json!({
            "valueFrom": {"secretKeyRef": {"name": "navigator-postgres-dbos", "key": "ingress-token"}}
        }),
    )?;
    set_env(
        container,
        workflows::trigger::DBOS_INGRESS_URL_ENV,
        json!({"value": "http://127.0.0.1:9083"}),
    )?;
    set_env(
        container,
        "WORKFLOWS_SERVICE_HEALTH_LISTEN",
        json!({"value": "127.0.0.1:9083"}),
    )?;
    // The proof stops one web replica before its replacement starts.
    set_env(
        container,
        "NAVIGATOR_DBOS_EXECUTOR_ID",
        json!({"value": "kind-release-web"}),
    )?;
    container["volumeMounts"]
        .as_array_mut()
        .context("web volume mounts are missing")?
        .extend(
            patch["containers"][0]["volumeMounts"]
                .as_array()
                .context("DBOS mounts are missing")?
                .iter()
                .cloned(),
        );
    let mut ca = patch["volumes"][0].clone();
    // Kubernetes expects an integer. The embedded YAML spells this mode
    // in YAML 1.1 octal, which serde_yaml reads as a string.
    ca["secret"]["defaultMode"] = json!(0o444);
    pod["volumes"]
        .as_array_mut()
        .context("web volumes are missing")?
        .push(ca);
    Ok(())
}

fn set_workload<'a>(
    docs: &'a mut [Value],
    kind: &str,
    object: &str,
    container: &str,
    image: &str,
    database: &str,
) -> Result<&'a mut Value> {
    let doc = docs
        .iter_mut()
        .find(|doc| is(doc, kind, object))
        .with_context(|| format!("missing {kind}/{object}"))?;
    let workload = doc["spec"]["template"]["spec"]["containers"]
        .as_array_mut()
        .and_then(|items| items.iter_mut().find(|item| item["name"] == container))
        .with_context(|| format!("missing container {container} in {kind}/{object}"))?;
    workload["image"] = json!(image);
    set_env(
        workload,
        "NAVIGATOR_POSTGRES_DATABASE",
        json!({"value": database}),
    )?;
    Ok(workload)
}

fn set_env(container: &mut Value, key: &str, mut value: Value) -> Result<()> {
    let env = container["env"]
        .as_array_mut()
        .context("missing container environment")?;
    value["name"] = json!(key);
    if let Some(existing) = env.iter_mut().find(|entry| entry["name"] == key) {
        *existing = value;
    } else {
        env.push(value);
    }
    Ok(())
}

fn apply<'a>(kube: &Kube, docs: impl Iterator<Item = &'a Value>) -> Result<()> {
    let mut yaml = String::new();
    for doc in docs {
        yaml.push_str("---\n");
        yaml.push_str(&serde_yaml::to_string(doc)?);
    }
    ensure!(!yaml.is_empty(), "ordered KIND stage has no manifests");
    eprint!("{}", kube.apply(&yaml)?);
    Ok(())
}

fn job(kube: &Kube, name: &str, docs: &[Value]) -> Result<()> {
    kube.run(&["delete", "job", name, "--ignore-not-found", "--wait=true"])?;
    apply(kube, docs.iter().filter(|doc| is(doc, "Job", name)))?;
    kube.wait_job(name)
}
