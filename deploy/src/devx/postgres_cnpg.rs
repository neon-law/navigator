//! `hudson ops postgres-cnpg`: move a deployment's PostgreSQL from the
//! `navigator-postgres` `StatefulSet` onto the `CloudNativePG` Cluster
//! `navigator-pg` while preserving acknowledged application writes.
//!
//! The Cluster first runs as a streaming replica of the `StatefulSet` and backs
//! up on its own (`replica`). The switchover then fences the `StatefulSet`,
//! waits until the replica has replayed the `StatefulSet`'s last WAL position,
//! promotes it, and points the `navigator-postgres` Service at it, so every
//! client keeps its host name, CA bundle, and password. A commit the
//! `StatefulSet` acknowledged sits at or before the fenced position, and the
//! promotion waits for replay through it. See `docs/postgres-cnpg.md`.

use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use include_dir::{include_dir, Dir};
use serde_json::{json, Value};

use super::ship::{kubectl, kubectl_ctx, kubectl_json_if_present, ShipConfig};

static CNPG_MANIFESTS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../k8s/cnpg");

/// The `CloudNativePG` Cluster that takes over.
pub(crate) const CLUSTER: &str = "navigator-pg";
/// The Service every client connects through, before and after.
const SERVICE: &str = "navigator-postgres";
const STATEFULSET: &str = "navigator-postgres";
const STATEFULSET_POD: &str = "navigator-postgres-0";
const SOURCE_CONFIG: &str = "navigator-postgres-config";
const HBA_ORIGINAL: &str = "navigator.neonlaw.org/cnpg-original-hba";
const FENCE_CLUSTER: &str = "navigator.neonlaw.org/cnpg-fence-cluster";
const FENCE_REPLAYED: &str = "navigator.neonlaw.org/cnpg-replayed";
const POSTGRES_OPERATION: &str = "navigator-postgres-operation";
const SOURCE_HBA_FENCE: &str = "local all postgres peer\n\
hostssl replication navigator_backup all scram-sha-256\n\
host all all all reject\n";
/// The namespace the manifests carry, in each object and in the
/// `StatefulSet`'s host name; the command replaces it with the row's, as
/// `ops ship` does.
const NAMESPACE: &str = "navigator";
const BUCKET_PLACEHOLDER: &str = "gs://BACKUP_BUCKET/cnpg";
const REQUIRED_SECRETS: &[&str] = &[
    "navigator-pg-superuser",
    "navigator-postgres-tls",
    "navigator-postgres-app",
    "navigator-postgres-backup",
];
const REQUIRED_CRDS: &[&str] = &[
    "clusters.postgresql.cnpg.io",
    "objectstores.barmancloud.cnpg.io",
];
const POLL: Duration = Duration::from_secs(5);

/// Require a successful termination for every client in the snapshot.
/// Physical WAL senders are separate from client backends and remain connected.
const TERMINATE_CLIENTS_SQL: &str =
    "SELECT coalesce(bool_and(pg_terminate_backend(pid, 5000)), true) FROM pg_stat_activity
WHERE backend_type = 'client backend' AND pid <> pg_backend_pid();";
/// The `StatefulSet`'s backup workloads, retired once `navigator-pg` is primary.
const LEGACY_WAL_ARCHIVE: &str = "navigator-postgres-wal-archive";
const LEGACY_BASE_BACKUP: &str = "navigator-postgres-base-backup";
const STREAMING_SQL: &str =
    "SELECT state FROM pg_stat_replication WHERE application_name = 'navigator-pg'";
const SUBSCRIPTIONS_SQL: &str = "SELECT NOT EXISTS (SELECT FROM pg_subscription WHERE subenabled)";

/// The cluster effects the cutover needs, behind a seam so tests script them.
pub(crate) trait Cluster {
    /// An object in the deployment's namespace as JSON, or `None` when absent.
    fn get(&mut self, kind: &str, name: &str) -> Result<Option<Value>>;
    /// The same in another namespace; an empty one reads a cluster-scoped kind.
    fn get_json(&mut self, namespace: &str, kind: &str, name: &str) -> Result<Option<Value>>;
    /// Server-side apply of a multi-document manifest that names its own
    /// namespaces.
    fn apply(&mut self, document: &str) -> Result<()>;
    fn patch(&mut self, kind: &str, name: &str, patch_type: &str, patch: &str) -> Result<()>;
    fn scale_statefulset(&mut self, name: &str, replicas: u32) -> Result<()>;
    /// `psql -At` as `postgres` on the pod's local socket, trimmed output.
    fn psql(&mut self, pod: &str, sql: &str) -> Result<String>;
    /// Whether the source explicitly rejects an SSL SQL connection in `pg_hba.conf`.
    fn source_rejects_tcp(&mut self) -> Result<bool>;
    /// Request a clean fast shutdown. Kubernetes restarts the container.
    fn restart_source(&mut self) -> Result<()>;
    fn sleep(&mut self, duration: Duration);
}

struct KubectlCluster<'a> {
    cfg: &'a ShipConfig,
}

impl KubectlCluster<'_> {
    fn run(mut command: std::process::Command, input: Option<&str>, what: &str) -> Result<String> {
        use std::io::Write as _;
        use std::process::Stdio;
        command.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
        let running = || format!("run kubectl {what}");
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(running)?;
        if let (Some(input), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin
                .write_all(input.as_bytes())
                .with_context(|| format!("write to kubectl {what}"))?;
        }
        let out = child.wait_with_output().with_context(running)?;
        ensure!(
            out.status.success(),
            "kubectl {what} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    }
}

impl Cluster for KubectlCluster<'_> {
    fn get(&mut self, kind: &str, name: &str) -> Result<Option<Value>> {
        kubectl_json_if_present(self.cfg, kind, name)
    }

    fn get_json(&mut self, namespace: &str, kind: &str, name: &str) -> Result<Option<Value>> {
        let mut command = kubectl_ctx(self.cfg);
        if !namespace.is_empty() {
            command.args(["-n", namespace]);
        }
        command.args(["get", kind, name, "--ignore-not-found", "-o", "json"]);
        let out = Self::run(command, None, &format!("get {kind} {name}"))?;
        if out.is_empty() {
            return Ok(None);
        }
        serde_json::from_str(&out)
            .map(Some)
            .with_context(|| format!("parse kubectl get {kind} {name}"))
    }

    fn apply(&mut self, document: &str) -> Result<()> {
        let mut command = kubectl_ctx(self.cfg);
        command.args([
            "apply",
            "--server-side",
            "--field-manager=hudson-postgres-cnpg",
            "-f",
            "-",
        ]);
        Self::run(command, Some(document), "apply").map(drop)
    }

    fn patch(&mut self, kind: &str, name: &str, patch_type: &str, patch: &str) -> Result<()> {
        let mut command = kubectl(self.cfg);
        command.args([
            "patch",
            kind,
            name,
            "--type",
            patch_type,
            "--patch-file",
            "/dev/stdin",
        ]);
        Self::run(command, Some(patch), &format!("patch {kind} {name}")).map(drop)
    }

    fn scale_statefulset(&mut self, name: &str, replicas: u32) -> Result<()> {
        let mut command = kubectl(self.cfg);
        command.args([
            "scale",
            &format!("statefulset/{name}"),
            &format!("--replicas={replicas}"),
        ]);
        Self::run(command, None, &format!("scale statefulset {name}")).map(drop)
    }

    fn psql(&mut self, pod: &str, sql: &str) -> Result<String> {
        let mut command = kubectl(self.cfg);
        command.args([
            "exec",
            "-i",
            pod,
            "-c",
            "postgres",
            "--",
            "psql",
            "--no-psqlrc",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            "postgres",
            "-d",
            "postgres",
            "-At",
            "-f",
            "-",
        ]);
        Self::run(command, Some(sql), &format!("exec psql on {pod}"))
    }

    fn source_rejects_tcp(&mut self) -> Result<bool> {
        let output = kubectl(self.cfg)
            .args([
                "exec",
                STATEFULSET_POD,
                "-c",
                "postgres",
                "--",
                "psql",
                "--no-psqlrc",
                "--no-password",
                "--dbname=host=127.0.0.1 dbname=postgres user=postgres sslmode=require connect_timeout=3",
                "-c",
                "SELECT 1",
            ])
            .output()
            .context("probe source PostgreSQL SSL client admission")?;
        let error = String::from_utf8_lossy(&output.stderr);
        if error.contains("pg_hba.conf rejects connection") {
            return Ok(true);
        }
        ensure!(
            output.status.success() || error.contains("no password supplied"),
            "could not verify source PostgreSQL SSL client admission"
        );
        Ok(false)
    }

    fn restart_source(&mut self) -> Result<()> {
        let mut command = kubectl(self.cfg);
        command.args([
            "exec",
            STATEFULSET_POD,
            "-c",
            "postgres",
            "--",
            "sh",
            "-ec",
            "pg_ctl --pgdata=\"$PGDATA\" stop --mode=fast --no-wait",
        ]);
        Self::run(command, None, "request clean source PostgreSQL restart").map(drop)
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }
}

/// Whether the `navigator-postgres` Service already selects `navigator-pg`.
/// `ops ship` reads this to leave the retired `StatefulSet` stage alone.
pub(crate) fn service_moved(cfg: &ShipConfig) -> Result<bool> {
    Ok(kubectl_json_if_present(cfg, "service", SERVICE)?
        .as_ref()
        .is_some_and(selects_cluster))
}

pub(super) fn ensure_no_pending_fence(cfg: &ShipConfig) -> Result<()> {
    let source = kubectl_json_if_present(cfg, "configmap", SOURCE_CONFIG)?;
    ensure!(
        !source
            .as_ref()
            .is_some_and(|map| map["metadata"]["annotations"][HBA_ORIGINAL].is_string()),
        "PostgreSQL switchover is incomplete; resume or abort it before shipping"
    );
    Ok(())
}

/// A Kubernetes create serializes ship and CNPG operations in the namespace.
/// Keep the record on abrupt exit so a replacement cannot race a surviving owner.
pub(super) fn with_postgres_operation<T>(
    cfg: &ShipConfig,
    dry_run: bool,
    operation: &str,
    run: impl FnOnce() -> Result<T>,
) -> Result<T> {
    if dry_run {
        return run();
    }
    let mut create = kubectl(cfg);
    create.args([
        "create",
        "configmap",
        POSTGRES_OPERATION,
        &format!("--from-literal=operation={operation}"),
        "-o",
        "json",
    ]);
    let created = KubectlCluster::run(create, None, "reserve PostgreSQL operation").context(
        "PostgreSQL operation could not be reserved; check the namespace's operation record",
    )?;
    let lock: Value =
        serde_json::from_str(&created).context("parse PostgreSQL operation record")?;
    let uid = required_string(&lock["metadata"]["uid"], "PostgreSQL operation UID")?;
    let result = run();
    let mut release = kubectl_ctx(cfg);
    release.args([
        "delete",
        "--raw",
        &format!(
            "/api/v1/namespaces/{}/configmaps/{POSTGRES_OPERATION}",
            cfg.namespace
        ),
        "-f",
        "-",
    ]);
    let options = json!({
        "apiVersion": "v1",
        "kind": "DeleteOptions",
        "preconditions": {"uid": uid}
    });
    let released = KubectlCluster::run(
        release,
        Some(&options.to_string()),
        "release PostgreSQL operation",
    );
    if let Err(error) = released {
        if result.is_ok() {
            return Err(error);
        }
        eprintln!("PostgreSQL operation record could not be released: {error:#}");
    }
    result
}

fn selects_cluster(service: &Value) -> bool {
    service["spec"]["selector"]["cnpg.io/cluster"] == CLUSTER
}

fn required_string<'a>(value: &'a Value, what: &str) -> Result<&'a str> {
    value
        .as_str()
        .filter(|value| !value.is_empty())
        .with_context(|| format!("missing {what}"))
}

/// Render one embedded kustomization (`operators` or `cluster`).
fn render(part: &str) -> Result<String> {
    let tmp = tempfile::tempdir().context("create a temp dir for the CNPG manifests")?;
    CNPG_MANIFESTS
        .extract(tmp.path())
        .context("write the CNPG manifests")?;
    super::ship::kustomize_build(&tmp.path().join(part))
}

/// The Cluster manifest in the row's namespace: each object's and the
/// `StatefulSet` host's, as `ops ship` places the PostgreSQL overlays.
fn place(rendered: &str, namespace: &str) -> String {
    rendered
        .replace(
            &format!("namespace: {NAMESPACE}\n"),
            &format!("namespace: {namespace}\n"),
        )
        .replace(
            &format!(".{NAMESPACE}.svc.cluster.local"),
            &format!(".{namespace}.svc.cluster.local"),
        )
}

/// The operator manifests' cert-manager controller image.
fn bundled_cert_manager_image(operators: &str) -> Option<&str> {
    operators
        .lines()
        .map(str::trim)
        .filter_map(|line| line.strip_prefix("image: "))
        .find(|image| image.starts_with("quay.io/jetstack/cert-manager-controller"))
}

fn ready(object: &Value, condition: &str) -> bool {
    object["status"]["conditions"]
        .as_array()
        .is_some_and(|conditions| {
            conditions
                .iter()
                .any(|c| c["type"] == condition && c["status"] == "True")
        })
}

fn available(deployment: Option<&Value>) -> bool {
    deployment.is_some_and(|d| d["status"]["availableReplicas"].as_u64().unwrap_or(0) >= 1)
}

fn wait_until<C: Cluster>(
    cluster: &mut C,
    timeout: Duration,
    what: &str,
    mut done: impl FnMut(&mut C) -> Result<bool>,
) -> Result<()> {
    let attempts = (timeout.as_secs() / POLL.as_secs()).max(1);
    for _ in 0..attempts {
        if done(cluster)? {
            return Ok(());
        }
        cluster.sleep(POLL);
    }
    bail!("{what} within {} minutes", timeout.as_secs() / 60)
}

fn wait_deployment<C: Cluster>(cluster: &mut C, namespace: &str, name: &str) -> Result<()> {
    wait_until(
        cluster,
        Duration::from_secs(600),
        &format!("deployment {namespace}/{name} did not become available"),
        |cluster| {
            Ok(available(
                cluster.get_json(namespace, "deployment", name)?.as_ref(),
            ))
        },
    )
}

/// Install cert-manager, `CloudNativePG`, and the Barman Cloud plugin. Refuses
/// a cluster whose cert-manager is another build, which this would replace.
pub(crate) fn operators<C: Cluster>(cluster: &mut C, rendered: &str, dry_run: bool) -> Result<()> {
    let ours = bundled_cert_manager_image(rendered)
        .ok_or_else(|| anyhow!("the operator manifests carry no cert-manager controller"))?;
    if let Some(live) = cluster.get_json("cert-manager", "deployment", "cert-manager")? {
        let image = live["spec"]["template"]["spec"]["containers"][0]["image"]
            .as_str()
            .unwrap_or_default();
        ensure!(
            image == ours,
            "The existing cert-manager installation uses a different image and this command would replace it. \
             Install CloudNativePG and the Barman Cloud plugin by hand instead"
        );
    }
    if dry_run {
        eprintln!("DRY-RUN: would server-side apply cert-manager, CloudNativePG, and the Barman Cloud plugin");
        return Ok(());
    }
    // The plugin's Certificate needs cert-manager's CRDs and webhook, which
    // the same apply creates; the second apply converges it.
    if cluster.apply(rendered).is_err() {
        eprintln!("==> waiting for cert-manager before the second apply");
    }
    wait_deployment(cluster, "cert-manager", "cert-manager-webhook")?;
    // The webhook answers only once cainjector has written its CA bundle.
    wait_until(
        cluster,
        Duration::from_secs(600),
        "cert-manager's webhook CA bundle was not injected",
        |cluster| {
            Ok(cluster
                .get_json("", "validatingwebhookconfiguration", "cert-manager-webhook")?
                .is_some_and(|hook| {
                    hook["webhooks"][0]["clientConfig"]["caBundle"]
                        .as_str()
                        .is_some_and(|bundle| !bundle.is_empty())
                }))
        },
    )?;
    cluster.apply(rendered)?;
    wait_deployment(cluster, "cnpg-system", "cnpg-controller-manager")?;
    wait_deployment(cluster, "cnpg-system", "barman-cloud")?;
    eprintln!("==> cert-manager, CloudNativePG, and the Barman Cloud plugin are available");
    Ok(())
}

fn valid_bucket(bucket: &str) -> bool {
    (3..=222).contains(&bucket.len())
        && bucket
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

fn cluster_object<C: Cluster>(cluster: &mut C) -> Result<Option<Value>> {
    cluster.get("cluster", CLUSTER)
}

fn is_replica(object: &Value) -> bool {
    object["spec"]["replica"]["enabled"] == true
}

fn source_config<C: Cluster>(cluster: &mut C) -> Result<Value> {
    cluster
        .get("configmap", SOURCE_CONFIG)?
        .with_context(|| format!("{SOURCE_CONFIG} is missing"))
}

fn patch_source_config<C: Cluster>(
    cluster: &mut C,
    config: &Value,
    hba: &str,
    annotations: &Value,
) -> Result<()> {
    let resource_version = required_string(
        &config["metadata"]["resourceVersion"],
        "source configuration version",
    )?;
    let patch = json!({
        "metadata": {
            "resourceVersion": resource_version,
            "annotations": annotations,
        },
        "data": {"pg_hba.conf": hba},
    });
    cluster.patch("configmap", SOURCE_CONFIG, "merge", &patch.to_string())
}

fn observe_source_hba<C: Cluster>(cluster: &mut C, hba: &str, reject: bool) -> Result<()> {
    let expected = format!("hba:{hba}:end");
    wait_until(
        cluster,
        Duration::from_secs(300),
        "the source PostgreSQL admission file was not projected",
        |cluster| {
            Ok(cluster.psql(
                STATEFULSET_POD,
                "SELECT 'hba:' || pg_read_file(current_setting('hba_file')) || ':end'",
            )? == expected)
        },
    )?;
    ensure!(
        cluster.psql(STATEFULSET_POD, "SELECT pg_reload_conf()")? == "t",
        "could not reload source PostgreSQL admission"
    );
    wait_until(
        cluster,
        Duration::from_secs(60),
        "source PostgreSQL did not adopt the expected SSL admission",
        |cluster| Ok(cluster.source_rejects_tcp()? == reject),
    )
}

fn fence_source<C: Cluster>(cluster: &mut C, config: &Value, uid: &str) -> Result<()> {
    let annotations = &config["metadata"]["annotations"];
    let hba = required_string(&config["data"]["pg_hba.conf"], "source admission file")?;
    if annotations[HBA_ORIGINAL].is_string() {
        ensure!(
            annotations[FENCE_CLUSTER] == uid,
            "source is fenced for a different replica"
        );
        ensure!(
            hba == SOURCE_HBA_FENCE,
            "source admission restoration is in progress; finish abort"
        );
    } else {
        ensure!(
            !cluster.source_rejects_tcp()?,
            "source SSL admission already rejects the local probe; cannot verify an admission change"
        );
        patch_source_config(
            cluster,
            config,
            SOURCE_HBA_FENCE,
            &json!({
                (HBA_ORIGINAL): hba,
                (FENCE_CLUSTER): uid,
            }),
        )?;
    }
    observe_source_hba(cluster, SOURCE_HBA_FENCE, true)
}

fn drain_source<C: Cluster>(cluster: &mut C) -> Result<()> {
    ensure!(
        cluster.psql(STATEFULSET_POD, TERMINATE_CLIENTS_SQL)? == "t",
        "could not confirm that all source PostgreSQL client sessions ended"
    );
    // A startup process forked before HBA reload can still carry the old
    // admission policy. A clean fast shutdown flushes WAL and removes those
    // processes before we measure the source. The new container loads the fence.
    let generation = cluster.psql(STATEFULSET_POD, "SELECT pg_postmaster_start_time()")?;
    ensure!(
        !generation.is_empty(),
        "source PostgreSQL returned no start time"
    );
    cluster.restart_source()?;
    wait_until(
        cluster,
        Duration::from_secs(300),
        "the fenced source PostgreSQL did not restart",
        |cluster| {
            Ok(cluster
                .psql(STATEFULSET_POD, "SELECT pg_postmaster_start_time()")
                .is_ok_and(|current| !current.is_empty() && current != generation))
        },
    )?;
    observe_source_hba(cluster, SOURCE_HBA_FENCE, true)?;
    require_no_logical_subscriptions(cluster)?;
    wait_until(
        cluster,
        Duration::from_secs(300),
        "the replica did not resume streaming after the source restart",
        |cluster| Ok(cluster.psql(STATEFULSET_POD, STREAMING_SQL)? == "streaming"),
    )
}

fn require_not_moved<C: Cluster>(cluster: &mut C) -> Result<()> {
    let moved = cluster
        .get("service", SERVICE)?
        .as_ref()
        .is_some_and(selects_cluster);
    ensure!(
        !moved,
        "{SERVICE} already selects {CLUSTER}; the switchover is done"
    );
    Ok(())
}

/// Start (or update) `navigator-pg` as a streaming replica of the
/// `StatefulSet`, backing up to the deployment's PostgreSQL bucket.
pub(crate) fn replica<C: Cluster>(cluster: &mut C, template: &str, dry_run: bool) -> Result<()> {
    for crd in REQUIRED_CRDS {
        ensure!(
            cluster.get_json("", "crd", crd)?.is_some(),
            "{crd} is missing; run `hudson ops postgres-cnpg operators` first"
        );
    }
    for secret in REQUIRED_SECRETS {
        ensure!(
            cluster.get("secret", secret)?.is_some(),
            "secret {secret} is missing; `hudson ops secrets apply --service postgres` writes it"
        );
    }
    require_not_moved(cluster)?;
    if let Some(source) = cluster.get("configmap", SOURCE_CONFIG)? {
        ensure!(
            !source["metadata"]["annotations"][HBA_ORIGINAL].is_string(),
            "source PostgreSQL is fenced; resume or abort the switchover"
        );
    }
    if let Some(existing) = cluster_object(cluster)? {
        ensure!(
            is_replica(&existing),
            "{CLUSTER} is already promoted; refusing to turn it back into a replica"
        );
    }
    let target = cluster
        .get("configmap", "navigator-postgres-backup-target")?
        .ok_or_else(|| anyhow!("configmap navigator-postgres-backup-target is missing"))?;
    let bucket = target["data"]["bucket"].as_str().unwrap_or_default();
    ensure!(
        valid_bucket(bucket),
        "navigator-postgres-backup-target has no valid bucket"
    );
    ensure!(
        template.contains(BUCKET_PLACEHOLDER),
        "the Cluster manifest has no backup bucket placeholder"
    );
    let document = template.replace(BUCKET_PLACEHOLDER, &format!("gs://{bucket}/cnpg"));
    if dry_run {
        eprintln!("DRY-RUN: would apply {CLUSTER} as a replica backing up to gs://{bucket}/cnpg");
        return Ok(());
    }
    cluster.apply(&document)?;
    wait_until(
        cluster,
        Duration::from_secs(3600),
        &format!("{CLUSTER} did not become Ready"),
        |cluster| {
            Ok(cluster_object(cluster)?
                .as_ref()
                .is_some_and(|c| ready(c, "Ready")))
        },
    )?;
    let state = cluster.psql(STATEFULSET_POD, STREAMING_SQL)?;
    ensure!(
        state == "streaming",
        "{CLUSTER} is Ready but not streaming from {STATEFULSET} (state {state:?})"
    );
    eprintln!("==> {CLUSTER} is streaming from {STATEFULSET}; the application still writes to the StatefulSet");
    Ok(())
}

/// A `pg_lsn` as PostgreSQL prints it: two hex numbers around a slash. The
/// fenced position is interpolated into SQL, so nothing else passes.
fn valid_lsn(lsn: &str) -> bool {
    lsn.split_once('/').is_some_and(|(high, low)| {
        [high, low].iter().all(|part| {
            (1..=8).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_hexdigit())
        })
    })
}

/// Everything the switchover checks before it changes anything. Returns
/// the replica's pod.
fn primary_pod(object: &Value) -> Result<&str> {
    object["status"]["currentPrimary"]
        .as_str()
        .filter(|pod| pod.starts_with(CLUSTER))
        .ok_or_else(|| anyhow!("{CLUSTER} reports no current instance"))
}

fn replica_preflight<C: Cluster>(cluster: &mut C, object: &Value) -> Result<()> {
    ensure!(ready(object, "Ready"), "{CLUSTER} is not Ready");
    ensure!(
        ready(object, "ContinuousArchiving"),
        "{CLUSTER} is not archiving WAL; its backups must run before it takes writes"
    );
    let state = cluster.psql(STATEFULSET_POD, STREAMING_SQL)?;
    ensure!(
        state == "streaming",
        "{CLUSTER} is not streaming from {STATEFULSET}"
    );
    require_no_logical_subscriptions(cluster)
}

fn require_no_logical_subscriptions<C: Cluster>(cluster: &mut C) -> Result<()> {
    ensure!(
        cluster.psql(STATEFULSET_POD, SUBSCRIPTIONS_SQL)? == "t",
        "source PostgreSQL has an enabled logical subscription that can write without client admission"
    );
    Ok(())
}

fn replay_and_request_promotion<C: Cluster>(
    cluster: &mut C,
    pod: &str,
    uid: &str,
    replay_timeout: Duration,
) -> Result<()> {
    drain_source(cluster)?;
    let fence = cluster.psql(STATEFULSET_POD, "SELECT pg_current_wal_insert_lsn()")?;
    ensure!(
        valid_lsn(&fence),
        "unexpected WAL position {fence:?}; {STATEFULSET} stays fenced"
    );
    eprintln!("==> {STATEFULSET} fenced at {fence}");
    let replayed = format!("SELECT pg_last_wal_replay_lsn() >= '{fence}'::pg_lsn");
    wait_until(
        cluster,
        replay_timeout,
        &format!(
            "{CLUSTER} did not replay through {fence}; {STATEFULSET} stays fenced and \
             {SERVICE} unchanged. `hudson ops postgres-cnpg abort` lifts the fence"
        ),
        |cluster| Ok(cluster.psql(pod, &replayed)? == "t"),
    )?;
    let config = source_config(cluster)?;
    ensure!(
        config["data"]["pg_hba.conf"] == SOURCE_HBA_FENCE
            && config["metadata"]["annotations"][FENCE_CLUSTER] == uid,
        "source admission changed while waiting for WAL replay; refusing promotion"
    );
    patch_source_config(
        cluster,
        &config,
        SOURCE_HBA_FENCE,
        &json!({(FENCE_REPLAYED): fence}),
    )?;
    eprintln!("==> {CLUSTER} replayed through {fence}; promoting");
    let promotion = json!([
        {"op": "test", "path": "/metadata/uid", "value": uid},
        {"op": "test", "path": "/spec/replica/enabled", "value": true},
        {"op": "replace", "path": "/spec/replica/enabled", "value": false},
    ]);
    cluster.patch("cluster", CLUSTER, "json", &promotion.to_string())
}

/// Fence, wait for replay, promote, move the Service, and stop the
/// `StatefulSet`'s pod. A failure before the promotion leaves the `StatefulSet`
/// fenced and the Service unchanged; `abort` lifts the fence.
pub(crate) fn switchover<C: Cluster>(
    cluster: &mut C,
    replay_timeout: Duration,
    dry_run: bool,
) -> Result<()> {
    let object = cluster_object(cluster)?.ok_or_else(|| {
        anyhow!("{CLUSTER} is missing; run `hudson ops postgres-cnpg replica` first")
    })?;
    let pod = primary_pod(&object)?;
    let uid = required_string(&object["metadata"]["uid"], "replica UID")?;
    let service = cluster
        .get("service", SERVICE)?
        .with_context(|| format!("{SERVICE} is missing"))?;
    let config = source_config(cluster)?;
    let annotations = &config["metadata"]["annotations"];
    let verified_fence = annotations[FENCE_CLUSTER] == uid
        && annotations[FENCE_REPLAYED].as_str().is_some_and(valid_lsn)
        && config["data"]["pg_hba.conf"] == SOURCE_HBA_FENCE;
    if selects_cluster(&service) {
        ensure!(
            verified_fence
                && !is_replica(&object)
                && cluster.psql(pod, "SELECT NOT pg_is_in_recovery()")? == "t",
            "{SERVICE} already selects {CLUSTER} without a recorded switchover"
        );
        if !dry_run {
            cluster.scale_statefulset(STATEFULSET, 0)?;
        }
        return Ok(());
    }
    let source = cluster
        .get("statefulset", STATEFULSET)?
        .with_context(|| format!("{STATEFULSET} is missing"))?;
    ensure!(
        service["spec"]["selector"]["app"] == STATEFULSET && source["spec"]["replicas"] == 1,
        "{SERVICE} must select the single PostgreSQL source instance"
    );
    if is_replica(&object) {
        replica_preflight(cluster, &object)?;
    } else {
        ensure!(
            verified_fence,
            "{CLUSTER} already promoted without a recorded switchover"
        );
    }
    if dry_run {
        eprintln!(
            "DRY-RUN: would fence {STATEFULSET}, verify replay, and move {SERVICE} to {CLUSTER} ({pod})"
        );
        return Ok(());
    }
    fence_source(cluster, &config, uid)?;
    if is_replica(&object) {
        replay_and_request_promotion(cluster, pod, uid, replay_timeout)?;
    }
    wait_until(
        cluster,
        Duration::from_secs(600),
        &format!("{CLUSTER} was not promoted; {SERVICE} still selects the fenced {STATEFULSET}"),
        |cluster| {
            Ok(cluster
                .psql(pod, "SELECT NOT pg_is_in_recovery()")
                .unwrap_or_default()
                == "t")
        },
    )?;
    // The StatefulSet's own WAL receiver would follow the Service onto the
    // new primary and create an unmanaged replication slot there; CNPG now
    // archives and takes base backups itself, so stop both before the move.
    if cluster.get("statefulset", LEGACY_WAL_ARCHIVE)?.is_some() {
        cluster.scale_statefulset(LEGACY_WAL_ARCHIVE, 0)?;
    }
    if cluster.get("cronjob", LEGACY_BASE_BACKUP)?.is_some() {
        cluster.patch(
            "cronjob",
            LEGACY_BASE_BACKUP,
            "merge",
            r#"{"spec":{"suspend":true}}"#,
        )?;
    }
    let service_move = json!([
        {"op": "test", "path": "/spec/selector", "value": service["spec"]["selector"]},
        {"op": "replace", "path": "/spec/selector",
         "value": {"cnpg.io/cluster": CLUSTER, "cnpg.io/instanceRole": "primary"}},
        {"op": "replace", "path": "/spec/ports/0/targetPort", "value": 5432},
    ]);
    cluster.patch("service", SERVICE, "json", &service_move.to_string())?;
    eprintln!("==> {SERVICE} selects the {CLUSTER} primary");
    cluster.scale_statefulset(STATEFULSET, 0)?;
    eprintln!(
        "==> {STATEFULSET} scaled to 0 with its volume retained; {CLUSTER} takes every write"
    );
    Ok(())
}

/// Lift the fence after a switchover stopped before the promotion.
pub(crate) fn abort<C: Cluster>(cluster: &mut C, dry_run: bool) -> Result<()> {
    require_not_moved(cluster)?;
    let config = source_config(cluster)?;
    let annotations = &config["metadata"]["annotations"];
    let Some(original) = annotations[HBA_ORIGINAL].as_str() else {
        eprintln!("==> source PostgreSQL has no recorded switchover fence");
        return Ok(());
    };
    ensure!(
        config["data"]["pg_hba.conf"] == SOURCE_HBA_FENCE
            || config["data"]["pg_hba.conf"] == original,
        "source admission changed outside the switchover; refusing to overwrite it"
    );
    let object = cluster_object(cluster)?
        .with_context(|| format!("{CLUSTER} is missing; cannot verify safe abort"))?;
    ensure!(
        is_replica(&object)
            && object["metadata"]["uid"] == annotations[FENCE_CLUSTER]
            && cluster.psql(primary_pod(&object)?, "SELECT pg_is_in_recovery()")? == "t",
        "{CLUSTER} is no longer the same standby; reopening the source could create two writers"
    );
    if dry_run {
        eprintln!("DRY-RUN: would lift the fence on {STATEFULSET}");
        return Ok(());
    }
    patch_source_config(cluster, &config, original, &json!({}))?;
    observe_source_hba(cluster, original, false)?;
    let restored = source_config(cluster)?;
    patch_source_config(
        cluster,
        &restored,
        original,
        &json!({
            (HBA_ORIGINAL): null,
            (FENCE_CLUSTER): null,
            (FENCE_REPLAYED): null,
        }),
    )?;
    eprintln!("==> {STATEFULSET} accepts writes again; {CLUSTER} keeps streaming");
    Ok(())
}

/// Which step `hudson ops postgres-cnpg` runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Step {
    Operators,
    Replica,
    Switchover,
    Abort,
}

/// Resolve the deployment and run one step against its cluster.
pub fn run_for_deployment(
    step: Step,
    deployment: &str,
    deployments_dir: Option<&std::path::Path>,
    project_id: Option<&str>,
    replay_timeout_minutes: u32,
    dry_run: bool,
) -> Result<()> {
    let loaded = if let Some(project) = project_id {
        super::deployment_config::load(project, deployment)?
    } else {
        let root = super::deployments::root(deployments_dir)?;
        super::deployments::Deployment::load(&root, deployment)?
    };
    let cfg = ShipConfig::from_deployment(&loaded)
        .with_context(|| format!("resolve ShipConfig for deployment {deployment}"))?;
    let _credentials = super::ship::ShipCredentials::cluster(&cfg)?;
    with_postgres_operation(&cfg, dry_run, "postgres-cnpg", || {
        let mut cluster = KubectlCluster { cfg: &cfg };
        match step {
            Step::Operators => operators(&mut cluster, &render("operators")?, dry_run),
            Step::Replica => replica(
                &mut cluster,
                &place(&render("cluster")?, &cfg.namespace),
                dry_run,
            ),
            Step::Switchover => switchover(
                &mut cluster,
                Duration::from_secs(u64::from(replay_timeout_minutes) * 60),
                dry_run,
            ),
            Step::Abort => abort(&mut cluster, dry_run),
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::{BTreeMap, VecDeque};

    const ORIGINAL_HBA: &str = "local all all peer\nhostssl all all all scram-sha-256\n";
    const CLUSTER_UID: &str = "replica-fixture";

    #[derive(PartialEq, Eq)]
    enum FixtureFault {
        FirstApply,
        AdmissionReload,
        AdmissionChangedDuringReplay,
        Restart,
        ServiceMove,
    }

    #[derive(Default)]
    struct FakeCluster {
        objects: BTreeMap<(String, String, String), Value>,
        psql: BTreeMap<String, VecDeque<String>>,
        calls: Vec<String>,
        fault: Option<FixtureFault>,
        reject_after_reload: bool,
        source_generation: u32,
        /// How many effects run before the one that is refused.
        refuse_after: Option<usize>,
    }

    impl FakeCluster {
        fn effect(&mut self) -> Result<()> {
            match &mut self.refuse_after {
                Some(0) => {
                    self.refuse_after = None;
                    bail!("injected refusal")
                }
                Some(left) => *left -= 1,
                None => {}
            }
            Ok(())
        }

        fn with(mut self, namespace: &str, kind: &str, name: &str, value: Value) -> Self {
            self.objects
                .insert((namespace.into(), kind.into(), name.into()), value);
            self
        }

        fn answers(mut self, sql_prefix: &str, answers: &[&str]) -> Self {
            self.psql.insert(
                sql_prefix.into(),
                answers.iter().map(|a| (*a).to_owned()).collect(),
            );
            self
        }

        fn ready_replica() -> Self {
            Self::default()
                .with(
                    NAMESPACE,
                    "service",
                    SERVICE,
                    json!({"spec": {"selector": {"app": "navigator-postgres"}}}),
                )
                .with(
                    NAMESPACE,
                    "cluster",
                    CLUSTER,
                    json!({
                        "metadata": {"uid": CLUSTER_UID},
                        "spec": {"replica": {"enabled": true}},
                        "status": {
                            "currentPrimary": "navigator-pg-1",
                            "conditions": [
                                {"type": "Ready", "status": "True"},
                                {"type": "ContinuousArchiving", "status": "True"}
                            ]
                        }
                    }),
                )
                .with(
                    NAMESPACE,
                    "configmap",
                    SOURCE_CONFIG,
                    json!({
                        "metadata": {"resourceVersion": "1", "annotations": {}},
                        "data": {"pg_hba.conf": ORIGINAL_HBA},
                    }),
                )
                .with(NAMESPACE, "statefulset", LEGACY_WAL_ARCHIVE, json!({}))
                .with(
                    NAMESPACE,
                    "statefulset",
                    STATEFULSET,
                    json!({"spec": {"replicas": 1}}),
                )
                .with(NAMESPACE, "cronjob", LEGACY_BASE_BACKUP, json!({}))
                .answers("SELECT state", &["streaming"])
                .answers(SUBSCRIPTIONS_SQL, &["t"])
                .answers("SELECT pg_reload_conf", &["t"])
                .answers("SELECT coalesce(bool_and(pg_terminate_backend", &["t"])
                .answers("SELECT pg_current_wal_insert_lsn", &["0/60087E8"])
                .answers("SELECT pg_last_wal_replay_lsn", &["f", "t"])
                .answers("SELECT NOT pg_is_in_recovery", &["f", "t"])
                .answers("SELECT pg_is_in_recovery()", &["t"])
        }

        fn position(&self, prefix: &str) -> usize {
            self.calls
                .iter()
                .position(|call| call.starts_with(prefix))
                .expect(prefix)
        }
    }

    impl Cluster for FakeCluster {
        fn get(&mut self, kind: &str, name: &str) -> Result<Option<Value>> {
            self.get_json(NAMESPACE, kind, name)
        }

        fn get_json(&mut self, namespace: &str, kind: &str, name: &str) -> Result<Option<Value>> {
            self.effect()?;
            Ok(self
                .objects
                .get(&(namespace.into(), kind.into(), name.into()))
                .cloned())
        }

        fn apply(&mut self, document: &str) -> Result<()> {
            self.effect()?;
            self.calls.push(format!("apply {document}"));
            if self.fault == Some(FixtureFault::FirstApply) {
                self.fault = None;
                bail!("no matches for kind Certificate");
            }
            Ok(())
        }

        fn patch(&mut self, kind: &str, name: &str, patch_type: &str, patch: &str) -> Result<()> {
            self.effect()?;
            self.calls
                .push(format!("patch {kind} {name} {patch_type} {patch}"));
            if kind == "service" && self.fault == Some(FixtureFault::ServiceMove) {
                self.fault = None;
                bail!("service patch interrupted");
            }
            let key = (NAMESPACE.into(), kind.into(), name.into());
            let object = self.objects.get_mut(&key).expect("a seeded object");
            let patch: Value = serde_json::from_str(patch)?;
            match kind {
                "configmap" => {
                    object["data"]["pg_hba.conf"] = patch["data"]["pg_hba.conf"].clone();
                    let annotations = object["metadata"]["annotations"].as_object_mut().unwrap();
                    for (key, value) in patch["metadata"]["annotations"].as_object().unwrap() {
                        if value.is_null() {
                            annotations.remove(key);
                        } else {
                            annotations.insert(key.clone(), value.clone());
                        }
                    }
                }
                "cluster" => object["spec"]["replica"]["enabled"] = json!(false),
                "service" => object["spec"]["selector"] = patch[1]["value"].clone(),
                _ => {}
            }
            Ok(())
        }

        fn scale_statefulset(&mut self, name: &str, replicas: u32) -> Result<()> {
            self.effect()?;
            self.calls.push(format!("scale {name} {replicas}"));
            Ok(())
        }

        fn psql(&mut self, pod: &str, sql: &str) -> Result<String> {
            self.effect()?;
            self.calls.push(format!("psql {pod} {sql}"));
            let answers = self
                .psql
                .iter_mut()
                .find(|(prefix, _)| sql.starts_with(prefix.as_str()))
                .map(|(_, answers)| answers);
            let result = match answers {
                Some(answers) if answers.len() > 1 => answers.pop_front().unwrap_or_default(),
                Some(answers) => answers.front().cloned().unwrap_or_default(),
                None if sql.contains("pg_read_file") => {
                    let hba = source_config(self)?["data"]["pg_hba.conf"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    format!("hba:{hba}:end")
                }
                None => {
                    assert!(sql.contains("pg_postmaster_start_time"), "{sql}");
                    self.source_generation.to_string()
                }
            };
            if sql.starts_with("SELECT pg_last_wal_replay_lsn")
                && result == "t"
                && self.fault == Some(FixtureFault::AdmissionChangedDuringReplay)
            {
                let key = (NAMESPACE.into(), "configmap".into(), SOURCE_CONFIG.into());
                self.objects.get_mut(&key).unwrap()["metadata"]["annotations"][FENCE_CLUSTER] =
                    json!("replacement-replica");
            }
            if sql == "SELECT pg_reload_conf()"
                && result == "t"
                && self.fault != Some(FixtureFault::AdmissionReload)
            {
                self.reject_after_reload =
                    source_config(self)?["data"]["pg_hba.conf"] == SOURCE_HBA_FENCE;
            }
            Ok(result)
        }

        fn source_rejects_tcp(&mut self) -> Result<bool> {
            self.effect()?;
            self.calls.push(format!(
                "probe source rejects SSL: {}",
                self.reject_after_reload
            ));
            Ok(self.reject_after_reload)
        }

        fn restart_source(&mut self) -> Result<()> {
            self.effect()?;
            self.calls.push("restart source".into());
            if self.fault != Some(FixtureFault::Restart) {
                self.source_generation += 1;
            }
            Ok(())
        }

        fn sleep(&mut self, _duration: Duration) {}
    }

    /// Run `step` once for every effect it makes, refusing that one effect.
    /// Returns the clusters whose step stopped; a tolerated refusal finishes.
    fn refuse_each_effect(
        fixture: impl Fn() -> FakeCluster,
        step: impl Fn(&mut FakeCluster) -> Result<()>,
    ) -> Vec<FakeCluster> {
        let mut stopped = Vec::new();
        for effects in 0.. {
            let mut cluster = fixture();
            cluster.refuse_after = Some(effects);
            let result = step(&mut cluster);
            if cluster.refuse_after.is_some() {
                result.unwrap();
                break;
            }
            if let Err(error) = result {
                assert_eq!(error.root_cause().to_string(), "injected refusal");
                stopped.push(cluster);
            }
        }
        stopped
    }

    #[test]
    fn a_refused_effect_stops_every_step_and_never_moves_the_service_unpromoted() {
        let switch =
            |cluster: &mut FakeCluster| switchover(cluster, Duration::from_secs(60), false);
        let stopped = refuse_each_effect(FakeCluster::ready_replica, switch);
        assert!(stopped.len() > 20, "{}", stopped.len());
        for cluster in &stopped {
            let made = |prefix: &str| cluster.calls.iter().any(|call| call.starts_with(prefix));
            assert!(
                !made("patch service") || made("patch cluster navigator-pg json"),
                "{:?}",
                cluster.calls
            );
            assert!(!made("scale navigator-postgres 0"), "{:?}", cluster.calls);
        }

        let fenced = || {
            let mut cluster = FakeCluster::ready_replica();
            let config = source_config(&mut cluster).unwrap();
            fence_source(&mut cluster, &config, CLUSTER_UID).unwrap();
            cluster
        };
        let stopped = refuse_each_effect(fenced, |cluster| abort(cluster, false));
        assert!(stopped.len() > 6, "{}", stopped.len());
        for mut cluster in stopped {
            let config = source_config(&mut cluster).unwrap();
            assert_eq!(
                config["metadata"]["annotations"][HBA_ORIGINAL], ORIGINAL_HBA,
                "an unfinished abort keeps the recorded admission file"
            );
        }

        let template = render("cluster").unwrap();
        let ready = || {
            replica_prerequisites().with(
                NAMESPACE,
                "cluster",
                CLUSTER,
                json!({"spec": {"replica": {"enabled": true}}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}}),
            )
        };
        let stopped = refuse_each_effect(ready, |cluster| replica(cluster, &template, false));
        assert!(stopped.len() > 10, "{}", stopped.len());
    }

    #[test]
    fn switchover_promotes_only_after_replay_through_the_fenced_position() {
        let mut cluster = FakeCluster::ready_replica();
        switchover(&mut cluster, Duration::from_secs(60), false).unwrap();
        let fence = cluster.position("patch configmap navigator-postgres-config");
        let rejected = cluster.position("probe source rejects SSL: true");
        let drain = cluster
            .position("psql navigator-postgres-0 SELECT coalesce(bool_and(pg_terminate_backend");
        let restart = cluster.position("restart source");
        let position =
            cluster.position("psql navigator-postgres-0 SELECT pg_current_wal_insert_lsn");
        let replay =
            cluster.position("psql navigator-pg-1 SELECT pg_last_wal_replay_lsn() >= '0/60087E8'");
        let promote = cluster.position("patch cluster navigator-pg json");
        let archiver = cluster.position("scale navigator-postgres-wal-archive 0");
        let base_backup = cluster.position("patch cronjob navigator-postgres-base-backup merge");
        let service = cluster.position("patch service navigator-postgres json");
        let scale = cluster.position("scale navigator-postgres 0");
        assert!(fence < rejected && rejected < drain && drain < restart && restart < position);
        assert!(position < replay);
        assert!(replay < promote && promote < service && service < scale);
        // The old backup workloads stop after the promotion and before the
        // Service would lead the WAL receiver to the new primary.
        assert!(promote < archiver && archiver < service);
        assert!(promote < base_backup && base_backup < service);
        assert!(cluster.calls[base_backup].contains(r#""suspend":true"#));
        // The replay check ran until it answered `t`, then promoted once.
        let replay_checks = cluster
            .calls
            .iter()
            .filter(|c| c.contains("pg_last_wal_replay_lsn"))
            .count();
        assert_eq!(replay_checks, 2);
        assert!(cluster.calls[service].contains(r#""cnpg.io/instanceRole":"primary""#));
        assert!(cluster.calls[service].contains(r#"/spec/ports/0/targetPort","value":5432"#));
    }

    #[test]
    fn switchover_refuses_to_measure_wal_when_the_source_fence_cannot_be_confirmed() {
        for (mut cluster, message) in [
            (
                FakeCluster::ready_replica().answers("SELECT pg_reload_conf", &["f"]),
                "could not reload",
            ),
            (
                FakeCluster {
                    fault: Some(FixtureFault::AdmissionReload),
                    ..FakeCluster::ready_replica()
                },
                "did not adopt",
            ),
            (
                FakeCluster::ready_replica()
                    .answers("SELECT coalesce(bool_and(pg_terminate_backend", &["f"]),
                "could not confirm that all source PostgreSQL client sessions ended",
            ),
            (
                FakeCluster {
                    fault: Some(FixtureFault::Restart),
                    ..FakeCluster::ready_replica()
                },
                "did not restart",
            ),
            (
                FakeCluster::ready_replica().answers(SUBSCRIPTIONS_SQL, &["t", "f"]),
                "enabled logical subscription",
            ),
        ] {
            let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
            assert!(!cluster
                .calls
                .iter()
                .any(|c| c.contains("pg_current_wal_insert_lsn")));
            assert!(!cluster.calls.iter().any(|c| c.starts_with("patch cluster")));
            assert!(!cluster.calls.iter().any(|c| c.starts_with("patch service")));
            assert!(!cluster.calls.iter().any(|c| c.starts_with("scale")));
        }
    }

    #[test]
    fn switchover_that_never_replays_keeps_the_fence_and_the_service() {
        let mut cluster =
            FakeCluster::ready_replica().answers("SELECT pg_last_wal_replay_lsn", &["f"]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("stays fenced"), "{error}");
        assert!(error.to_string().contains("abort"), "{error}");
        assert!(!cluster.calls.iter().any(|c| c.starts_with("patch cluster")));
        assert!(!cluster.calls.iter().any(|c| c.starts_with("patch service")));
        assert!(!cluster.calls.iter().any(|c| c.starts_with("scale")));
    }

    #[test]
    fn switchover_refuses_promotion_when_fence_ownership_changes_during_replay() {
        let mut cluster = FakeCluster {
            fault: Some(FixtureFault::AdmissionChangedDuringReplay),
            ..FakeCluster::ready_replica()
        };
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("changed while waiting for WAL"));
        let config = source_config(&mut cluster).unwrap();
        assert!(config["metadata"]["annotations"][FENCE_REPLAYED].is_null());
        assert!(cluster.source_rejects_tcp().unwrap());
        assert!(is_replica(&cluster_object(&mut cluster).unwrap().unwrap()));
        assert!(!selects_cluster(
            &cluster.get("service", SERVICE).unwrap().unwrap()
        ));
        assert!(!cluster.calls.iter().any(|call| call.starts_with("scale")));
    }

    #[test]
    fn unconfirmed_promotion_leaves_service_on_the_fenced_source() {
        let mut cluster =
            FakeCluster::ready_replica().answers("SELECT NOT pg_is_in_recovery", &["f"]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("was not promoted"));
        let config = source_config(&mut cluster).unwrap();
        assert!(config["metadata"]["annotations"][FENCE_REPLAYED].is_string());
        assert!(cluster.source_rejects_tcp().unwrap());
        assert!(!selects_cluster(
            &cluster.get("service", SERVICE).unwrap().unwrap()
        ));
        assert!(!cluster.calls.iter().any(|call| call.starts_with("scale")));
        assert!(abort(&mut cluster, false)
            .unwrap_err()
            .to_string()
            .contains("two writers"));
    }

    #[test]
    fn switchover_resumes_after_promotion_only_with_the_durable_fence() {
        let mut cluster = FakeCluster {
            fault: Some(FixtureFault::ServiceMove),
            ..FakeCluster::ready_replica()
        };
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert_eq!(error.to_string(), "service patch interrupted");
        assert!(abort(&mut cluster, false)
            .unwrap_err()
            .to_string()
            .contains("two writers"));
        switchover(&mut cluster, Duration::from_secs(60), false).unwrap();
        switchover(&mut cluster, Duration::from_secs(60), false).unwrap();
        assert_eq!(
            cluster
                .calls
                .iter()
                .filter(|call| call.starts_with("restart source"))
                .count(),
            1
        );
        assert_eq!(
            cluster
                .calls
                .iter()
                .filter(|call| call.starts_with("patch cluster"))
                .count(),
            1
        );
        assert!(selects_cluster(
            &cluster.get("service", SERVICE).unwrap().unwrap()
        ));
    }

    #[test]
    fn switchover_refuses_before_fencing_when_the_replica_is_not_ready_to_take_writes() {
        for (condition, message) in [
            ("Ready", "not Ready"),
            ("ContinuousArchiving", "not archiving"),
        ] {
            let mut cluster = FakeCluster::ready_replica();
            let key = (
                NAMESPACE.to_owned(),
                "cluster".to_owned(),
                CLUSTER.to_owned(),
            );
            let object = cluster.objects.get_mut(&key).unwrap();
            for c in object["status"]["conditions"].as_array_mut().unwrap() {
                if c["type"] == condition {
                    c["status"] = json!("False");
                }
            }
            let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
            assert!(cluster.calls.is_empty(), "{:?}", cluster.calls);
        }
        let mut cluster = FakeCluster::ready_replica().answers("SELECT state", &["catchup"]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("not streaming"), "{error}");
        assert!(!cluster.calls.iter().any(|c| c.starts_with("patch")));
        let mut cluster = FakeCluster::ready_replica()
            .answers("SELECT NOT EXISTS (SELECT FROM pg_subscription", &["f"]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(
            error.to_string().contains("enabled logical subscription"),
            "{error}"
        );
        assert!(!cluster.calls.iter().any(|c| c.starts_with("patch")));
    }

    #[test]
    fn switchover_dry_run_checks_everything_and_changes_nothing() {
        let mut cluster = FakeCluster::ready_replica();
        switchover(&mut cluster, Duration::from_secs(60), true).unwrap();
        assert!(
            cluster.calls.iter().all(|c| {
                c.contains("SELECT state")
                    || c.contains("SELECT NOT EXISTS (SELECT FROM pg_subscription")
            }),
            "{:?}",
            cluster.calls
        );
    }

    #[test]
    fn a_switchover_without_legacy_backups_moves_the_service_and_a_rerun_dry_run_changes_nothing() {
        let mut cluster = FakeCluster::ready_replica();
        cluster
            .objects
            .retain(|(_, _, name), _| name != LEGACY_WAL_ARCHIVE && name != LEGACY_BASE_BACKUP);
        switchover(&mut cluster, Duration::from_secs(60), false).unwrap();
        assert!(!cluster.calls.iter().any(|c| c.contains(LEGACY_WAL_ARCHIVE)));
        assert!(!cluster.calls.iter().any(|c| c.starts_with("patch cronjob")));
        assert!(selects_cluster(
            &cluster.get("service", SERVICE).unwrap().unwrap()
        ));

        cluster.calls.clear();
        switchover(&mut cluster, Duration::from_secs(60), true).unwrap();
        assert!(!cluster.calls.iter().any(|c| c.starts_with("scale")));
    }

    #[test]
    fn steps_refuse_without_their_prerequisites_and_an_abort_dry_run_keeps_the_fence() {
        let mut missing = FakeCluster::ready_replica();
        missing.objects.retain(|(_, kind, _), _| kind != "cluster");
        let error = switchover(&mut missing, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("replica` first"), "{error}");

        let template = render("cluster").unwrap();
        let mut fenced = replica_prerequisites().with(
            NAMESPACE,
            "configmap",
            SOURCE_CONFIG,
            json!({"metadata": {"annotations": {(HBA_ORIGINAL): ORIGINAL_HBA}}}),
        );
        let error = replica(&mut fenced, &template, false).unwrap_err();
        assert!(error.to_string().contains("source PostgreSQL is fenced"));
        assert!(fenced.calls.is_empty());

        let mut cluster = FakeCluster::ready_replica();
        let config = source_config(&mut cluster).unwrap();
        fence_source(&mut cluster, &config, CLUSTER_UID).unwrap();
        cluster.calls.clear();
        abort(&mut cluster, true).unwrap();
        assert!(!cluster.calls.iter().any(|c| c.starts_with("patch")));
        assert_eq!(
            source_config(&mut cluster).unwrap()["data"]["pg_hba.conf"],
            SOURCE_HBA_FENCE
        );
    }

    #[test]
    fn switchover_and_abort_refuse_a_cluster_they_cannot_account_for() {
        let key = |kind: &str, name: &str| (NAMESPACE.to_owned(), kind.to_owned(), name.to_owned());
        let refused = |cluster: &mut FakeCluster| {
            let error = switchover(cluster, Duration::from_secs(60), false).unwrap_err();
            assert!(!cluster.calls.iter().any(|call| call.starts_with("patch")));
            assert!(!cluster.calls.iter().any(|call| call.starts_with("scale")));
            error.to_string()
        };

        let mut cluster = FakeCluster::ready_replica();
        cluster.objects.get_mut(&key("cluster", CLUSTER)).unwrap()["status"]["currentPrimary"] =
            json!("unrelated-pod-1");
        assert_eq!(
            refused(&mut cluster),
            "navigator-pg reports no current instance"
        );

        let mut cluster = FakeCluster::ready_replica();
        cluster.objects.get_mut(&key("cluster", CLUSTER)).unwrap()["metadata"]["uid"] = json!("");
        assert_eq!(refused(&mut cluster), "missing replica UID");

        for (kind, name) in [
            ("service", SERVICE),
            ("configmap", SOURCE_CONFIG),
            ("statefulset", STATEFULSET),
        ] {
            let mut cluster = FakeCluster::ready_replica();
            cluster.objects.remove(&key(kind, name));
            assert_eq!(refused(&mut cluster), format!("{name} is missing"));
        }

        let mut cluster = FakeCluster::ready_replica();
        cluster
            .objects
            .get_mut(&key("statefulset", STATEFULSET))
            .unwrap()["spec"]["replicas"] = json!(2);
        assert!(refused(&mut cluster).contains("single PostgreSQL source instance"));

        // A promoted cluster with no recorded fence, before and after the Service moved.
        let mut cluster = FakeCluster::ready_replica();
        cluster.objects.get_mut(&key("cluster", CLUSTER)).unwrap()["spec"]["replica"]["enabled"] =
            json!(false);
        assert!(refused(&mut cluster).contains("already promoted without a recorded switchover"));
        cluster.objects.insert(
            key("service", SERVICE),
            json!({"spec": {"selector": {"cnpg.io/cluster": CLUSTER}}}),
        );
        assert!(refused(&mut cluster).contains("already selects navigator-pg without a recorded"));

        let mut cluster = FakeCluster::ready_replica();
        cluster
            .objects
            .get_mut(&key("configmap", SOURCE_CONFIG))
            .unwrap()["metadata"]["resourceVersion"] = json!(null);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert_eq!(error.to_string(), "missing source configuration version");
        assert!(!cluster.calls.iter().any(|call| call.starts_with("patch")));

        // A probe that already fails cannot show that the fence took effect.
        let mut cluster = FakeCluster {
            reject_after_reload: true,
            ..FakeCluster::ready_replica()
        };
        assert!(refused(&mut cluster).contains("already rejects the local probe"));

        let mut cluster =
            FakeCluster::ready_replica().answers("SELECT pg_postmaster_start_time", &[""]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "source PostgreSQL returned no start time"
        );
        assert!(!cluster.calls.iter().any(|call| call == "restart source"));
    }

    #[test]
    fn abort_and_a_resumed_fence_refuse_admission_they_did_not_write() {
        let key = (
            NAMESPACE.to_owned(),
            "configmap".to_owned(),
            SOURCE_CONFIG.to_owned(),
        );
        let fenced = || {
            let mut cluster = FakeCluster::ready_replica();
            let config = source_config(&mut cluster).unwrap();
            fence_source(&mut cluster, &config, CLUSTER_UID).unwrap();
            cluster.calls.clear();
            cluster
        };

        let mut cluster = fenced();
        let config = source_config(&mut cluster).unwrap();
        let error = fence_source(&mut cluster, &config, "replacement-replica").unwrap_err();
        assert_eq!(
            error.to_string(),
            "source is fenced for a different replica"
        );

        let mut cluster = fenced();
        cluster.objects.get_mut(&key).unwrap()["data"]["pg_hba.conf"] =
            json!("host all all all trust\n");
        let error = abort(&mut cluster, false).unwrap_err();
        assert!(
            error.to_string().contains("changed outside the switchover"),
            "{error}"
        );
        assert!(cluster.calls.is_empty());

        let mut cluster = fenced();
        cluster.objects.retain(|(_, kind, _), _| kind != "cluster");
        let error = abort(&mut cluster, false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "navigator-pg is missing; cannot verify safe abort"
        );
        assert!(cluster.calls.is_empty());

        let mut cluster = FakeCluster::ready_replica();
        cluster.objects.remove(&key);
        let error = abort(&mut cluster, false).unwrap_err();
        assert_eq!(error.to_string(), "navigator-postgres-config is missing");
    }

    #[test]
    fn replica_and_operators_refuse_manifests_and_targets_they_cannot_use() {
        let mut cluster = replica_prerequisites();
        let error = replica(&mut cluster, "kind: Cluster\n", false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the Cluster manifest has no backup bucket placeholder"
        );
        assert!(cluster.calls.is_empty());

        let mut cluster = replica_prerequisites();
        cluster
            .objects
            .retain(|(_, _, name), _| name != "navigator-postgres-backup-target");
        let error = replica(&mut cluster, BUCKET_PLACEHOLDER, false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "configmap navigator-postgres-backup-target is missing"
        );

        // A replica that never reports Ready is not asked whether it streams.
        let mut cluster = replica_prerequisites();
        let error = replica(&mut cluster, BUCKET_PLACEHOLDER, false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "navigator-pg did not become Ready within 60 minutes"
        );
        assert!(!cluster.calls.iter().any(|call| call.starts_with("psql")));

        let mut cluster = FakeCluster::default();
        let error = operators(&mut cluster, "image: example.com/unrelated:1\n", false).unwrap_err();
        assert_eq!(
            error.to_string(),
            "the operator manifests carry no cert-manager controller"
        );
        assert!(cluster.calls.is_empty());
    }

    #[test]
    fn a_moved_service_ends_every_step_that_would_change_the_statefulset() {
        let moved = || {
            FakeCluster::ready_replica().with(
                NAMESPACE,
                "service",
                SERVICE,
                json!({"spec": {"selector": {"cnpg.io/cluster": "navigator-pg"}}}),
            )
        };
        for result in [
            switchover(&mut moved(), Duration::from_secs(60), false),
            abort(&mut moved(), false),
        ] {
            assert!(result.unwrap_err().to_string().contains("already selects"));
        }
        assert!(selects_cluster(
            &json!({"spec": {"selector": {"cnpg.io/cluster": "navigator-pg"}}})
        ));
        assert!(!selects_cluster(
            &json!({"spec": {"selector": {"app": "navigator-postgres"}}})
        ));
    }

    #[test]
    fn abort_lifts_the_fence_only_while_the_cluster_is_still_a_replica() {
        let mut cluster = FakeCluster::ready_replica();
        let config = source_config(&mut cluster).unwrap();
        fence_source(&mut cluster, &config, CLUSTER_UID).unwrap();
        assert!(cluster.source_rejects_tcp().unwrap());
        abort(&mut cluster, false).unwrap();
        let restored = source_config(&mut cluster).unwrap();
        assert_eq!(restored["data"]["pg_hba.conf"], ORIGINAL_HBA);
        assert!(restored["metadata"]["annotations"][HBA_ORIGINAL].is_null());
        assert!(!cluster.source_rejects_tcp().unwrap());

        for replica in [
            json!({"metadata": {"uid": CLUSTER_UID}, "spec": {"replica": {"enabled": false}}}),
            json!({"metadata": {"uid": "unrelated-replica"}, "spec": {"replica": {"enabled": true}}}),
        ] {
            let mut cluster =
                FakeCluster::ready_replica().with(NAMESPACE, "cluster", CLUSTER, replica);
            let config = source_config(&mut cluster).unwrap();
            fence_source(&mut cluster, &config, CLUSTER_UID).unwrap();
            assert!(abort(&mut cluster, false)
                .unwrap_err()
                .to_string()
                .contains("two writers"));
            assert_eq!(
                source_config(&mut cluster).unwrap()["data"]["pg_hba.conf"],
                SOURCE_HBA_FENCE
            );
        }
    }

    #[test]
    fn interrupted_abort_keeps_its_record_until_active_admission_is_restored() {
        let mut cluster = FakeCluster::ready_replica();
        let config = source_config(&mut cluster).unwrap();
        fence_source(&mut cluster, &config, CLUSTER_UID).unwrap();
        cluster.fault = Some(FixtureFault::AdmissionReload);

        let error = abort(&mut cluster, false).unwrap_err();
        assert!(error.to_string().contains("expected SSL admission"));
        let config = source_config(&mut cluster).unwrap();
        assert_eq!(config["data"]["pg_hba.conf"], ORIGINAL_HBA);
        assert_eq!(
            config["metadata"]["annotations"][FENCE_CLUSTER],
            CLUSTER_UID
        );
        assert!(cluster.source_rejects_tcp().unwrap());
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("finish abort"));

        cluster.fault = None;
        abort(&mut cluster, false).unwrap();
        let config = source_config(&mut cluster).unwrap();
        assert_eq!(config["data"]["pg_hba.conf"], ORIGINAL_HBA);
        assert!(config["metadata"]["annotations"][FENCE_CLUSTER].is_null());
        assert!(!cluster.source_rejects_tcp().unwrap());

        cluster.calls.clear();
        abort(&mut cluster, false).unwrap();
        assert!(cluster.calls.is_empty());
    }

    #[test]
    fn kubectl_runner_pipes_requests_and_reports_refusals() {
        use std::process::Command;

        let result = KubectlCluster::run(Command::new("cat"), Some("  fixture request\n"), "patch");
        assert_eq!(result.unwrap(), "fixture request");
        assert!(KubectlCluster::run(Command::new("cat"), None, "get")
            .unwrap()
            .is_empty());

        let mut rejected = Command::new("sh");
        rejected.args(["-c", "printf 'mutation refused\\n' >&2; exit 1"]);
        let error = KubectlCluster::run(rejected, None, "patch").unwrap_err();
        assert_eq!(error.to_string(), "kubectl patch failed: mutation refused");

        let tmp = tempfile::tempdir().unwrap();
        let missing = Command::new(tmp.path().join("missing-kubectl"));
        let error = KubectlCluster::run(missing, None, "patch").unwrap_err();
        assert_eq!(error.to_string(), "run kubectl patch");
    }

    const KUBECTL_FIXTURE: &str = "NAVIGATOR_CNPG_KUBECTL_FIXTURE";

    /// Re-run `test` (this module's test of that name) in a child whose PATH
    /// starts with a fake `kubectl` running `script`, and whose
    /// `NAVIGATOR_CNPG_KUBECTL_FIXTURE` names the script's directory.
    fn rerun_with_kubectl(test: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt as _;
        use std::process::Command;

        let directory = tempfile::tempdir().unwrap();
        let kubectl = directory.path().join("kubectl");
        std::fs::write(&kubectl, script).unwrap();
        std::fs::set_permissions(&kubectl, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path =
            std::env::join_paths([directory.path(), "/usr/bin".as_ref(), "/bin".as_ref()]).unwrap();
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", &format!("devx::postgres_cnpg::tests::{test}")])
            .env(KUBECTL_FIXTURE, directory.path())
            .env("PATH", path)
            .status()
            .unwrap();
        assert!(status.success());
    }

    fn fixture_config() -> ShipConfig {
        ShipConfig {
            name: "cnpg-fixture".into(),
            environment: store::DeploymentEnvironment::Production,
            capabilities: store::deployment::DeploymentCapabilities::default(),
            project_id: String::new(),
            location: String::new(),
            cluster: String::new(),
            registry: String::new(),
            namespace: "cnpg-fixture".into(),
            web_image_name: String::new(),
            public_host: String::new(),
            staging: false,
            asset_base_url: String::new(),
            google_service_account_id: String::new(),
            primary_domain: String::new(),
            secret_name: String::new(),
            context: "cnpg-fixture".into(),
        }
    }

    #[test]
    fn kubectl_enforces_operation_ownership_and_classifies_source_admission() {
        if let Some(directory) = std::env::var_os(KUBECTL_FIXTURE) {
            check_kubectl_fixture(std::path::Path::new(&directory));
            return;
        }
        rerun_with_kubectl(
            "kubectl_enforces_operation_ownership_and_classifies_source_admission",
            r#"#!/bin/sh
set -eu
fixture=$NAVIGATOR_CNPG_KUBECTL_FIXTURE
case "$*" in
  "--context cnpg-fixture -n cnpg-fixture create configmap navigator-postgres-operation --from-literal=operation=fixture -o json")
    mkdir "$fixture/lock"
    printf '%s\n' '{"metadata":{"uid":"fixture-lock-uid"}}'
    ;;
  "--context cnpg-fixture delete --raw /api/v1/namespaces/cnpg-fixture/configmaps/navigator-postgres-operation -f -")
    cat > "$fixture/release.json"
    if [ -f "$fixture/replaced" ]; then
      printf '%s\n' 'UID precondition failed' >&2
      exit 1
    fi
    rmdir "$fixture/lock"
    ;;
  "--context cnpg-fixture -n cnpg-fixture exec navigator-postgres-0 -c postgres -- psql --no-psqlrc --no-password "*)
    case "$(cat "$fixture/admission")" in
      fenced) printf '%s\n' 'FATAL: pg_hba.conf rejects connection' >&2 ;;
      open) printf '%s\n' 'fe_sendauth: no password supplied' >&2 ;;
      disconnected) printf '%s\n' 'connection refused' >&2 ;;
    esac
    exit 1
    ;;
  *) printf '%s\n' 'unexpected fixture command' >&2; exit 1 ;;
esac
"#,
        );
    }

    fn check_kubectl_fixture(directory: &std::path::Path) {
        let cfg = fixture_config();
        let lock = directory.join("lock");
        let reserve = |dry_run, step: Box<dyn FnOnce() -> Result<()> + '_>| {
            with_postgres_operation(&cfg, dry_run, "fixture", step)
        };
        let unlocked = || -> Result<()> {
            assert!(!lock.exists());
            Ok(())
        };
        reserve(true, Box::new(unlocked)).unwrap();
        reserve(
            false,
            Box::new(|| {
                assert!(lock.exists());
                let error = reserve(false, Box::new(unlocked)).unwrap_err();
                assert!(error.to_string().contains("could not be reserved"));
                Ok(())
            }),
        )
        .unwrap();
        assert!(!lock.exists());
        let release: Value =
            serde_json::from_slice(&std::fs::read(directory.join("release.json")).unwrap())
                .unwrap();
        assert_eq!(release["kind"], "DeleteOptions");
        assert_eq!(release["preconditions"]["uid"], "fixture-lock-uid");

        let error = reserve(
            false,
            Box::new(|| {
                std::fs::write(directory.join("replaced"), "")?;
                Ok(())
            }),
        )
        .unwrap_err();
        assert!(error.to_string().contains("UID precondition failed"));
        assert!(lock.exists());
        // A failed step is reported over the release it also could not make.
        std::fs::remove_dir(&lock).unwrap();
        let error = reserve(false, Box::new(|| bail!("fixture step failed"))).unwrap_err();
        assert_eq!(error.to_string(), "fixture step failed");
        assert!(lock.exists());

        let mut cluster = KubectlCluster { cfg: &cfg };
        let admission = directory.join("admission");
        std::fs::write(&admission, "fenced").unwrap();
        assert!(cluster.source_rejects_tcp().unwrap());
        std::fs::write(&admission, "open").unwrap();
        assert!(!cluster.source_rejects_tcp().unwrap());
        std::fs::write(&admission, "disconnected").unwrap();
        assert!(cluster
            .source_rejects_tcp()
            .unwrap_err()
            .to_string()
            .contains("could not verify source PostgreSQL SSL client admission"));
    }

    #[test]
    fn kubectl_cluster_sends_each_effect_as_one_pinned_kubectl_call() {
        if let Some(directory) = std::env::var_os(KUBECTL_FIXTURE) {
            check_kubectl_effects(std::path::Path::new(&directory));
            return;
        }
        rerun_with_kubectl(
            "kubectl_cluster_sends_each_effect_as_one_pinned_kubectl_call",
            r#"#!/bin/sh
set -eu
fixture=$NAVIGATOR_CNPG_KUBECTL_FIXTURE
printf '%s\n' "$*" >> "$fixture/calls"
case "$*" in
  *" get service navigator-postgres "*)
    printf '%s\n' '{"spec":{"selector":{"cnpg.io/cluster":"navigator-pg"}}}' ;;
  *" get configmap navigator-postgres-config "*)
    printf '%s\n' '{"metadata":{"annotations":{"navigator.neonlaw.org/cnpg-original-hba":"local all all peer"}}}' ;;
  *" get crd clusters.postgresql.cnpg.io "*)
    printf '%s\n' '{"kind":"CustomResourceDefinition"}' ;;
  *" get deployment garbled "*) printf '%s\n' 'not json' ;;
  *" get "*) ;;
  *" exec -i "*) cat >> "$fixture/stdin"; printf '%s\n' ' t ' ;;
  *" apply "*|*" patch "*) cat >> "$fixture/stdin" ;;
  *" scale "*|*" exec navigator-postgres-0 "*) ;;
  *) exit 1 ;;
esac
"#,
        );
    }

    fn check_kubectl_effects(directory: &std::path::Path) {
        let cfg = fixture_config();
        assert!(service_moved(&cfg).unwrap());
        assert!(ensure_no_pending_fence(&cfg)
            .unwrap_err()
            .to_string()
            .contains("switchover is incomplete"));

        let mut cluster = KubectlCluster { cfg: &cfg };
        assert_eq!(
            cluster
                .get_json("", "crd", "clusters.postgresql.cnpg.io")
                .unwrap(),
            Some(json!({"kind": "CustomResourceDefinition"}))
        );
        assert_eq!(
            cluster
                .get_json("cnpg-system", "deployment", "barman-cloud")
                .unwrap(),
            None
        );
        assert_eq!(
            cluster
                .get_json("cnpg-system", "deployment", "garbled")
                .unwrap_err()
                .to_string(),
            "parse kubectl get deployment garbled"
        );
        assert_eq!(cluster.get("cluster", CLUSTER).unwrap(), None);
        cluster.apply("kind: Cluster\n").unwrap();
        cluster
            .patch("service", SERVICE, "json", r#"[{"op":"test"}]"#)
            .unwrap();
        cluster.scale_statefulset(STATEFULSET, 0).unwrap();
        assert_eq!(
            cluster.psql("navigator-pg-1", "SELECT 1;\n").unwrap(),
            "t",
            "output is trimmed"
        );
        cluster.restart_source().unwrap();
        let waited = std::time::Instant::now();
        cluster.sleep(Duration::from_millis(2));
        assert!(waited.elapsed() >= Duration::from_millis(2));

        let calls = std::fs::read_to_string(directory.join("calls")).unwrap();
        let calls: Vec<&str> = calls.lines().collect();
        assert_eq!(
            calls,
            [
                "--context cnpg-fixture -n cnpg-fixture get service navigator-postgres --ignore-not-found -o json",
                "--context cnpg-fixture -n cnpg-fixture get configmap navigator-postgres-config --ignore-not-found -o json",
                "--context cnpg-fixture get crd clusters.postgresql.cnpg.io --ignore-not-found -o json",
                "--context cnpg-fixture -n cnpg-system get deployment barman-cloud --ignore-not-found -o json",
                "--context cnpg-fixture -n cnpg-system get deployment garbled --ignore-not-found -o json",
                "--context cnpg-fixture -n cnpg-fixture get cluster navigator-pg --ignore-not-found -o json",
                "--context cnpg-fixture apply --server-side --field-manager=hudson-postgres-cnpg -f -",
                "--context cnpg-fixture -n cnpg-fixture patch service navigator-postgres --type json --patch-file /dev/stdin",
                "--context cnpg-fixture -n cnpg-fixture scale statefulset/navigator-postgres --replicas=0",
                "--context cnpg-fixture -n cnpg-fixture exec -i navigator-pg-1 -c postgres -- psql --no-psqlrc -v ON_ERROR_STOP=1 -U postgres -d postgres -At -f -",
                "--context cnpg-fixture -n cnpg-fixture exec navigator-postgres-0 -c postgres -- sh -ec pg_ctl --pgdata=\"$PGDATA\" stop --mode=fast --no-wait",
            ]
        );
        assert_eq!(
            std::fs::read_to_string(directory.join("stdin")).unwrap(),
            "kind: Cluster\n[{\"op\":\"test\"}]SELECT 1;\n"
        );
    }

    #[test]
    fn an_unknown_deployment_reaches_no_cluster() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("deployments")).unwrap();
        let error = run_for_deployment(
            Step::Switchover,
            "example-absent",
            Some(root.path()),
            None,
            1,
            false,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("no deployment `example-absent`"),
            "{error:#}"
        );
        let tree = crate::test_env::unshippable_tree();
        for (deployments, project, message) in [
            (None, Some("Bad"), "--project-id must be a GCP project ID"),
            (
                Some(tree.path()),
                None,
                "resolve ShipConfig for deployment example-deployment",
            ),
        ] {
            let error = run_for_deployment(
                Step::Switchover,
                "example-deployment",
                deployments,
                project,
                1,
                false,
            )
            .unwrap_err();
            assert_eq!(error.to_string(), message);
        }
    }

    fn replica_prerequisites() -> FakeCluster {
        let mut cluster = FakeCluster::default()
            .with(
                NAMESPACE,
                "service",
                SERVICE,
                json!({"spec": {"selector": {"app": "navigator-postgres"}}}),
            )
            .with(
                NAMESPACE,
                "configmap",
                "navigator-postgres-backup-target",
                json!({"data": {"bucket": "example-prod-postgres-backups"}}),
            )
            .answers("SELECT state", &["streaming"]);
        for crd in REQUIRED_CRDS {
            cluster = cluster.with("", "crd", crd, json!({}));
        }
        for secret in REQUIRED_SECRETS {
            cluster = cluster.with(NAMESPACE, "secret", secret, json!({}));
        }
        cluster
    }

    #[test]
    fn replica_fills_the_bucket_waits_for_ready_and_requires_streaming() {
        let template = render("cluster").unwrap();
        assert!(
            template.contains("enabled: true"),
            "the manifest starts as a replica"
        );
        let mut cluster = replica_prerequisites().with(
            NAMESPACE,
            "cluster",
            CLUSTER,
            json!({"spec": {"replica": {"enabled": true}}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}}),
        );
        replica(&mut cluster, &template, false).unwrap();
        let applied = &cluster.calls[0];
        assert!(applied.contains("gs://example-prod-postgres-backups/cnpg"));
        assert!(!applied.contains(BUCKET_PLACEHOLDER));

        let mut not_streaming = replica_prerequisites()
            .answers("SELECT state", &[""])
            .with(
                NAMESPACE,
                "cluster",
                CLUSTER,
                json!({"spec": {"replica": {"enabled": true}}, "status": {"conditions": [{"type": "Ready", "status": "True"}]}}),
            );
        assert!(replica(&mut not_streaming, &template, false)
            .unwrap_err()
            .to_string()
            .contains("not streaming"));
    }

    #[test]
    fn replica_refuses_missing_prerequisites_and_a_promoted_cluster() {
        let template = render("cluster").unwrap();
        let cases: Vec<(FakeCluster, &str)> = vec![
            (
                {
                    let mut c = replica_prerequisites();
                    c.objects.retain(|(_, kind, _), _| kind != "crd");
                    c
                },
                "operators` first",
            ),
            (
                {
                    let mut c = replica_prerequisites();
                    c.objects
                        .retain(|(_, _, name), _| name != "navigator-pg-superuser");
                    c
                },
                "--service postgres",
            ),
            (
                replica_prerequisites().with(
                    NAMESPACE,
                    "cluster",
                    CLUSTER,
                    json!({"spec": {"replica": {"enabled": false}}}),
                ),
                "already promoted",
            ),
            (
                replica_prerequisites().with(
                    NAMESPACE,
                    "configmap",
                    "navigator-postgres-backup-target",
                    json!({"data": {"bucket": "gs://x/../y"}}),
                ),
                "no valid bucket",
            ),
        ];
        for (mut cluster, message) in cases {
            let error = replica(&mut cluster, &template, false).unwrap_err();
            assert!(error.to_string().contains(message), "{error}");
            assert!(cluster.calls.is_empty());
        }
        let mut dry = replica_prerequisites();
        replica(&mut dry, &template, true).unwrap();
        assert!(dry.calls.is_empty());
    }

    #[test]
    fn operators_apply_twice_and_never_replace_another_cert_manager() {
        let rendered = render("operators").unwrap();
        let ours = bundled_cert_manager_image(&rendered).unwrap();
        assert!(
            ours.contains("@sha256:"),
            "expected a pinned cert-manager controller image"
        );
        let available = json!({"status": {"availableReplicas": 1}});
        let healthy = |c: FakeCluster| {
            c.with(
                "",
                "validatingwebhookconfiguration",
                "cert-manager-webhook",
                json!({"webhooks": [{"clientConfig": {"caBundle": "LS0t"}}]}),
            )
            .with(
                "cert-manager",
                "deployment",
                "cert-manager-webhook",
                available.clone(),
            )
            .with(
                "cnpg-system",
                "deployment",
                "cnpg-controller-manager",
                available.clone(),
            )
            .with(
                "cnpg-system",
                "deployment",
                "barman-cloud",
                available.clone(),
            )
        };
        let mut fresh = healthy(FakeCluster {
            fault: Some(FixtureFault::FirstApply),
            ..FakeCluster::default()
        });
        operators(&mut fresh, &rendered, false).unwrap();
        assert_eq!(fresh.calls.len(), 2);

        let foreign = json!({"spec": {"template": {"spec": {"containers": [{"image": "quay.io/jetstack/cert-manager-controller:v1.15.0"}]}}}});
        let mut other = healthy(FakeCluster::default()).with(
            "cert-manager",
            "deployment",
            "cert-manager",
            foreign,
        );
        let error = operators(&mut other, &rendered, false).unwrap_err();
        assert!(error.to_string().contains("would replace it"), "{error}");
        assert!(other.calls.is_empty());

        // A webhook without its CA bundle stops the install before the
        // second apply.
        let mut uninjected = healthy(FakeCluster {
            fault: Some(FixtureFault::FirstApply),
            ..FakeCluster::default()
        })
        .with(
            "",
            "validatingwebhookconfiguration",
            "cert-manager-webhook",
            json!({"webhooks": [{"clientConfig": {}}]}),
        );
        let error = operators(&mut uninjected, &rendered, false).unwrap_err();
        assert!(error.to_string().contains("CA bundle"), "{error}");
        assert_eq!(uninjected.calls.len(), 1);
        // Nothing the bundle installs lands in the managed kube-system.
        assert!(!rendered.contains("namespace: kube-system"));
        assert!(!rendered.contains("--leader-election-namespace=kube-system"));

        let mut dry = FakeCluster::default();
        operators(&mut dry, &rendered, true).unwrap();
        assert!(dry.calls.is_empty());
    }

    #[test]
    fn the_cluster_manifest_moves_into_the_row_namespace() {
        let placed = place(&render("cluster").unwrap(), "example-a");
        assert!(!placed.contains("namespace: navigator\n"), "{placed}");
        assert!(placed.contains("namespace: example-a\n"));
        assert!(placed.contains("host: navigator-postgres.example-a.svc.cluster.local"));
        // Object names keep their `navigator-` prefix.
        assert!(placed.contains("name: navigator-pg\n"));
    }

    #[test]
    fn only_a_printed_pg_lsn_reaches_sql() {
        assert!(valid_lsn("0/60087E8"));
        assert!(valid_lsn("1A/0"));
        for bad in ["", "0", "0/", "/1", "0/1'; DROP TABLE x; --", "123456789/0"] {
            assert!(!valid_lsn(bad), "{bad}");
        }
        let mut cluster = FakeCluster::ready_replica()
            .answers("SELECT pg_current_wal_insert_lsn", &["0/1' OR true"]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("stays fenced"), "{error}");
        assert!(!cluster
            .calls
            .iter()
            .any(|c| c.contains("pg_last_wal_replay_lsn")));
    }

    #[test]
    fn the_rehearsal_runs_only_against_a_kind_context() {
        for refused in ["", "gke_example"] {
            let error = rehearse_on(Some(refused.into())).unwrap_err();
            assert_eq!(error.to_string(), "a disposable KIND context is required");
        }
        let config = kind_rehearsal_config(std::ffi::OsStr::new("kind-spike")).unwrap();
        assert_eq!(config.context, "kind-spike");
        assert_eq!(config.namespace, NAMESPACE);
    }

    fn kind_rehearsal_config(context: &std::ffi::OsStr) -> Result<ShipConfig> {
        let context = context
            .to_str()
            .filter(|context| context.starts_with("kind-"))
            .context("a disposable KIND context is required")?
            .to_owned();
        Ok(ShipConfig {
            name: "cnpg-rehearsal".into(),
            environment: store::DeploymentEnvironment::Dev,
            capabilities: store::deployment::DeploymentCapabilities::default(),
            project_id: String::new(),
            location: String::new(),
            cluster: String::new(),
            registry: String::new(),
            namespace: NAMESPACE.into(),
            web_image_name: String::new(),
            public_host: String::new(),
            staging: false,
            asset_base_url: String::new(),
            google_service_account_id: String::new(),
            primary_domain: String::new(),
            secret_name: String::new(),
            context,
        })
    }

    fn writer_counts(cfg: &ShipConfig) -> Result<(usize, usize)> {
        let mut command = kubectl(cfg);
        command.args(["logs", "deployment/navigator-pg-cutover-writer"]);
        let log = KubectlCluster::run(command, None, "read synthetic writer observations")?;
        Ok((
            log.lines().filter(|line| line.starts_with("ok ")).count(),
            log.lines()
                .filter(|line| line.starts_with("fenced "))
                .count(),
        ))
    }

    /// The rehearsal on the KIND `context` that `spike.sh` prepares. Only an absent setting runs the stand-in: a
    /// named context is rehearsed or refused.
    fn rehearse_on(context: Option<std::ffi::OsString>) -> Result<()> {
        let Some(context) = context else {
            eprintln!("admission fence rehearsal: stateful kubectl stand-in");
            rehearse_against_a_stateful_kubectl();
            return Ok(());
        };
        let cfg = kind_rehearsal_config(&context)?;
        eprintln!("admission fence rehearsal: context {}", cfg.context);
        rehearse_admission_fence(&cfg)
    }

    fn rehearse_admission_fence(cfg: &ShipConfig) -> Result<()> {
        let mut cluster = KubectlCluster { cfg };
        let observe =
            |cluster: &mut KubectlCluster, what, seen: &dyn Fn((usize, usize)) -> bool| {
                wait_until(cluster, Duration::from_secs(60), what, |_| {
                    Ok(seen(writer_counts(cfg)?))
                })
                .unwrap();
            };
        let unfenced = || ensure_no_pending_fence(cfg);
        require_not_moved(&mut cluster)?;
        let source = source_config(&mut cluster)?;
        let original = required_string(&source["data"]["pg_hba.conf"], "source admission file")?;
        let replica = cluster_object(&mut cluster)?.context("rehearsal replica is missing")?;
        ensure!(
            is_replica(&replica),
            "rehearsal requires a fresh streaming replica"
        );
        let uid = required_string(&replica["metadata"]["uid"], "replica UID")?;
        observe(
            &mut cluster,
            "writer never committed before the fence",
            &|now| now.0 > 0,
        );
        let before = writer_counts(cfg)?;
        let fence = || {
            let competing = with_postgres_operation(cfg, false, "ship", unfenced);
            ensure!(
                competing.is_err(),
                "ship lock did not refuse a concurrent command"
            );
            fence_source(&mut cluster, &source, uid)
        };
        with_postgres_operation(cfg, false, "postgres-cnpg", fence)?;
        ensure!(cluster.source_rejects_tcp()?, "source still admits SSL SQL");
        observe(
            &mut cluster,
            "writer did not reach the source fence",
            &|now| now.1 > before.1,
        );
        let fenced = writer_counts(cfg)?;
        cluster.sleep(POLL);
        let rejected = writer_counts(cfg)?;
        ensure!(
            rejected.0 == fenced.0 && rejected.1 > fenced.1,
            "source accepted a write after the active fence"
        );
        ensure!(
            unfenced().is_err(),
            "ship would overwrite an unfinished fence"
        );
        with_postgres_operation(cfg, false, "postgres-cnpg", || abort(&mut cluster, false))?;
        ensure!(
            !cluster.source_rejects_tcp()?,
            "abort did not reopen the source"
        );
        ensure!(
            source_config(&mut cluster)?["data"]["pg_hba.conf"] == original,
            "abort did not restore the exact source admission file"
        );
        unfenced()?;
        observe(&mut cluster, "writer never committed after abort", &|now| {
            now.0 > rejected.0
        });
        let aborted = writer_counts(cfg)?;
        let promote = || switchover(&mut cluster, Duration::from_secs(120), false);
        with_postgres_operation(cfg, false, "postgres-cnpg", promote)?;
        ensure!(service_moved(cfg)?, "Service did not move after promotion");
        observe(
            &mut cluster,
            "writer never committed after promotion",
            &|now| now.0 > aborted.0,
        );
        let promoted = writer_counts(cfg)?;
        ensure!(
            promoted.1 > aborted.1,
            "writer did not reach the switchover fence"
        );
        let source = cluster
            .get("statefulset", STATEFULSET)?
            .context("source StatefulSet is missing")?;
        ensure!(
            source["spec"]["replicas"] == 0,
            "source StatefulSet still accepts traffic"
        );
        ensure!(
            abort(&mut cluster, false).is_err(),
            "abort reopened the source after promotion"
        );
        eprintln!(
            "synthetic writer commits and admission failures: before {before:?}, fenced {rejected:?}, resumed {aborted:?}, promoted {promoted:?}"
        );
        Ok(())
    }

    /// Each state of the source's admission, as the stateful `kubectl` reads it.
    fn seed_source_admission(directory: &std::path::Path) {
        let annotations = json!({(HBA_ORIGINAL): ORIGINAL_HBA, (FENCE_CLUSTER): CLUSTER_UID});
        let mut replayed = annotations.clone();
        replayed[FENCE_REPLAYED] = json!("0/60087E8");
        for (state, hba, annotations) in [
            ("open", ORIGINAL_HBA, json!({})),
            ("fenced", SOURCE_HBA_FENCE, annotations.clone()),
            ("replayed", SOURCE_HBA_FENCE, replayed),
            ("restoring", ORIGINAL_HBA, annotations),
        ] {
            std::fs::write(
                directory.join(format!("{state}.json")),
                json!({
                    "metadata": {"resourceVersion": "1", "annotations": annotations},
                    "data": {"pg_hba.conf": hba},
                })
                .to_string(),
            )
            .unwrap();
            std::fs::write(
                directory.join(format!("{state}.hba")),
                format!("hba:{hba}:end"),
            )
            .unwrap();
        }
        for (file, content) in [
            ("state", "open"),
            ("admission", "open"),
            ("generation", "1"),
        ] {
            std::fs::write(directory.join(file), content).unwrap();
        }
    }

    /// The rehearsal's own steps. `spike.sh switchover` sets `CNPG_SPIKE_CONTEXT` and proves them on KIND; without it
    /// they run against [`rehearse_against_a_stateful_kubectl`].
    #[test]
    fn kind_admission_fence_rehearsal() {
        let Some(directory) = std::env::var_os(KUBECTL_FIXTURE) else {
            rehearse_on(std::env::var_os("CNPG_SPIKE_CONTEXT")).unwrap();
            return;
        };
        let directory = std::path::Path::new(&directory);
        seed_source_admission(directory);
        rehearse_on(Some("kind-fixture".into())).unwrap();
        assert_eq!(
            std::fs::read_to_string(directory.join("state")).unwrap(),
            "replayed"
        );
        assert!(directory.join("promoted").exists());
        assert!(!directory.join("lock").exists());
    }

    /// Rerun the rehearsal with a `kubectl` that keeps the source's admission, the synthetic writer's log, and the
    /// promotion in files.
    fn rehearse_against_a_stateful_kubectl() {
        rerun_with_kubectl(
            "kind_admission_fence_rehearsal",
            r#"#!/bin/sh
set -eu
cd "$NAVIGATOR_CNPG_KUBECTL_FIXTURE"
state=$(cat state)
case "$*" in
  *" create configmap navigator-postgres-operation "*)
    mkdir lock
    printf '%s' '{"metadata":{"uid":"fixture-lock-uid"}}' ;;
  *" delete --raw "*) cat > /dev/null; rmdir lock ;;
  *" logs deployment/navigator-pg-cutover-writer")
    if [ -f moved ]; then echo ok; else cat admission; echo; fi | sed 's/^open$/ok/; s/$/ write/' >> writes
    cat writes ;;
  *" get service navigator-postgres "*)
    if [ -f moved ]; then echo '{"spec":{"selector":{"cnpg.io/cluster":"navigator-pg"}}}'
    else echo '{"spec":{"selector":{"app":"navigator-postgres"}}}'; fi ;;
  *" get configmap navigator-postgres-config "*) cat "$state.json" ;;
  *" get cluster navigator-pg "*)
    if [ -f promoted ]; then enabled=false; else enabled=true; fi
    printf '{"metadata":{"uid":"replica-fixture"},"spec":{"replica":{"enabled":%s}},"status":{"currentPrimary":"navigator-pg-1","conditions":[{"type":"Ready","status":"True"},{"type":"ContinuousArchiving","status":"True"}]}}' "$enabled" ;;
  *" get statefulset navigator-postgres "*)
    if [ -f stopped ]; then echo '{"spec":{"replicas":0}}'; else echo '{"spec":{"replicas":1}}'; fi ;;
  *" get statefulset navigator-postgres-wal-archive "*|*" get cronjob "*) echo '{}' ;;
  *" patch configmap navigator-postgres-config "*)
    patch=$(cat)
    case "$patch" in
      *'cnpg-replayed":"'*) printf replayed > state ;;
      *'cnpg-original-hba":null'*) printf open > state ;;
      *'cnpg-original-hba":"'*) printf fenced > state ;;
      *) printf restoring > state ;;
    esac ;;
  *" patch cluster navigator-pg "*) cat > /dev/null; : > promoted ;;
  *" patch service navigator-postgres "*) cat > /dev/null; : > moved ;;
  *" patch cronjob "*) cat > /dev/null ;;
  *" scale statefulset/navigator-postgres --replicas=0") : > stopped ;;
  *" scale statefulset/navigator-postgres-wal-archive --replicas=0") ;;
  *" exec navigator-postgres-0 "*" sh -ec "*)
    echo 2 > generation
    echo 'fenced write' >> writes ;;
  *" exec navigator-postgres-0 "*)
    if [ "$(cat admission)" = fenced ]; then echo 'pg_hba.conf rejects connection' >&2
    else echo 'no password supplied' >&2; fi
    exit 1 ;;
  *" exec -i "*)
    sql=$(cat)
    case "$sql" in
      *pg_read_file*) cat "$state.hba" ;;
      *pg_reload_conf*)
        case "$state" in fenced|replayed) printf fenced > admission ;; *) printf open > admission ;; esac
        echo t ;;
      *pg_stat_replication*) echo streaming ;;
      *pg_postmaster_start_time*) cat generation ;;
      *pg_current_wal_insert_lsn*) echo 0/60087E8 ;;
      *) echo t ;;
    esac ;;
  *) echo "unexpected fixture command: $*" >&2; exit 1 ;;
esac
"#,
        );
    }

    /// A `kubectl` that exits before it reads its input is a named failure.
    #[test]
    fn a_kubectl_that_stops_reading_is_a_failed_write() {
        if std::env::var_os(KUBECTL_FIXTURE).is_some() {
            let cfg = fixture_config();
            let error = KubectlCluster { cfg: &cfg }
                .apply(&"kind: Cluster\n".repeat(100_000))
                .unwrap_err();
            assert_eq!(error.to_string(), "write to kubectl apply");
            return;
        }
        rerun_with_kubectl(
            "a_kubectl_that_stops_reading_is_a_failed_write",
            "#!/bin/sh\nexit 0\n",
        );
    }

    /// Each step's dry run reads the named deployment's own cluster through `kubectl` and changes nothing in it.
    #[test]
    fn a_dry_run_of_every_step_only_reads_the_named_deployment() {
        use std::os::unix::fs::PermissionsExt as _;
        let bin = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let path = bin.path().join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        script("gcloud", "exit 0");
        script(
            "kubectl",
            r#"echo "$*" >> "$(dirname "$0")/log"
case "$*" in
  kustomize*) echo 'image: quay.io/jetstack/cert-manager-controller:v0'; echo 'gs://BACKUP_BUCKET/cnpg' ;;
  *"get deployment cert-manager "*) ;;
  *"get cluster "*) ;;
  *"get configmap navigator-postgres-backup-target "*) echo '{"data":{"bucket":"example-backups"}}' ;;
  *" get "*) echo '{}' ;;
  *) exit 1 ;;
esac"#,
        );
        std::env::set_var("PATH", format!("{}:/bin:/usr/bin", bin.path().display()));
        let tree =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/deployment-tree");
        let dry_run =
            |step| run_for_deployment(step, "example-deployment", Some(&tree), None, 1, true);
        dry_run(Step::Operators).unwrap();
        dry_run(Step::Replica).unwrap();
        dry_run(Step::Abort).unwrap();
        // No replica exists yet, so the switchover refuses even to plan.
        let refused = dry_run(Step::Switchover).unwrap_err();
        assert!(refused
            .to_string()
            .contains("run `hudson ops postgres-cnpg replica` first"));
        let log = std::fs::read_to_string(bin.path().join("log")).unwrap();
        let calls: Vec<&str> = log
            .lines()
            .filter(|line| !line.starts_with("kustomize "))
            .collect();
        assert!(!calls.is_empty());
        for call in calls {
            assert!(
                call.starts_with("--context gke_example-project_example-region_example-cluster ")
            );
            assert!(call.contains(" get "));
        }
    }
}
