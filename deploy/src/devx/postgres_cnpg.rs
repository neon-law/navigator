//! `hudson ops postgres-cnpg`: move a deployment's PostgreSQL from the
//! `navigator-postgres` `StatefulSet` onto the `CloudNativePG` Cluster
//! `navigator-pg` without losing an acknowledged write.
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
use serde_json::Value;

use super::ship::{kubectl, kubectl_ctx, kubectl_json_if_present, ShipConfig};

static CNPG_MANIFESTS: Dir<'static> = include_dir!("$CARGO_MANIFEST_DIR/../k8s/cnpg");

/// The `CloudNativePG` Cluster that takes over.
pub(crate) const CLUSTER: &str = "navigator-pg";
/// The Service every client connects through, before and after.
const SERVICE: &str = "navigator-postgres";
const STATEFULSET: &str = "navigator-postgres";
const STATEFULSET_POD: &str = "navigator-postgres-0";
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

/// New transactions on the `StatefulSet` are read-only, then every client
/// session ends, each waited for (up to 5 s) so a commit in flight either
/// lands before the fenced position is read or never acknowledges.
/// `ALTER SYSTEM` writes `postgresql.auto.conf`, not WAL, so the replica does
/// not inherit the fence. WAL senders are not client backends.
const FENCE_SQL: &str = "ALTER SYSTEM SET default_transaction_read_only = on;
SELECT pg_reload_conf();
SELECT pg_sleep(1);
SELECT count(pg_terminate_backend(pid, 5000)) FROM pg_stat_activity
WHERE backend_type = 'client backend' AND pid <> pg_backend_pid();";
const UNFENCE_SQL: &str = "ALTER SYSTEM RESET default_transaction_read_only;
SELECT pg_reload_conf();";
const TERMINATE_CLIENTS_SQL: &str =
    "SELECT count(pg_terminate_backend(pid, 5000)) FROM pg_stat_activity
WHERE backend_type = 'client backend' AND pid <> pg_backend_pid();";
/// The `StatefulSet`'s backup workloads, retired once `navigator-pg` is primary.
const LEGACY_WAL_ARCHIVE: &str = "navigator-postgres-wal-archive";
const LEGACY_BASE_BACKUP: &str = "navigator-postgres-base-backup";
const STREAMING_SQL: &str =
    "SELECT state FROM pg_stat_replication WHERE application_name = 'navigator-pg'";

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
        let mut child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("run kubectl {what}"))?;
        if let Some(input) = input {
            child
                .stdin
                .take()
                .ok_or_else(|| anyhow!("kubectl {what} has no stdin"))?
                .write_all(input.as_bytes())
                .with_context(|| format!("write to kubectl {what}"))?;
        }
        let out = child
            .wait_with_output()
            .with_context(|| format!("wait for kubectl {what}"))?;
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
        command.args(["patch", kind, name, "--type", patch_type, "-p", patch]);
        Self::run(command, None, &format!("patch {kind} {name}")).map(drop)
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

fn selects_cluster(service: &Value) -> bool {
    service["spec"]["selector"]["cnpg.io/cluster"] == CLUSTER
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
            "cert-manager already runs {image}; installing {ours} would replace it. \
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
fn preflight<C: Cluster>(cluster: &mut C) -> Result<String> {
    require_not_moved(cluster)?;
    let object = cluster_object(cluster)?.ok_or_else(|| {
        anyhow!("{CLUSTER} is missing; run `hudson ops postgres-cnpg replica` first")
    })?;
    ensure!(
        is_replica(&object),
        "{CLUSTER} is not a replica of {STATEFULSET}"
    );
    ensure!(ready(&object, "Ready"), "{CLUSTER} is not Ready");
    ensure!(
        ready(&object, "ContinuousArchiving"),
        "{CLUSTER} is not archiving WAL; its backups must run before it takes writes"
    );
    let pod = object["status"]["currentPrimary"]
        .as_str()
        .filter(|pod| pod.starts_with(CLUSTER))
        .ok_or_else(|| anyhow!("{CLUSTER} reports no current instance"))?
        .to_owned();
    let state = cluster.psql(STATEFULSET_POD, STREAMING_SQL)?;
    ensure!(
        state == "streaming",
        "{CLUSTER} is not streaming from {STATEFULSET}"
    );
    Ok(pod)
}

/// Fence, wait for replay, promote, move the Service, and stop the
/// `StatefulSet`'s pod. A failure before the promotion leaves the `StatefulSet`
/// fenced and the Service unchanged; `abort` lifts the fence.
pub(crate) fn switchover<C: Cluster>(
    cluster: &mut C,
    replay_timeout: Duration,
    dry_run: bool,
) -> Result<()> {
    let pod = preflight(cluster)?;
    if dry_run {
        eprintln!(
            "DRY-RUN: {CLUSTER} ({pod}) is a Ready, archiving, streaming replica; the switchover \
             would fence {STATEFULSET}, wait for replay, promote, and move {SERVICE}"
        );
        return Ok(());
    }
    cluster.psql(STATEFULSET_POD, FENCE_SQL)?;
    let fence = cluster.psql(STATEFULSET_POD, "SELECT pg_current_wal_lsn()")?;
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
        |cluster| Ok(cluster.psql(&pod, &replayed)? == "t"),
    )?;
    eprintln!("==> {CLUSTER} replayed through {fence}; promoting");
    cluster.patch(
        "cluster",
        CLUSTER,
        "merge",
        r#"{"spec":{"replica":{"enabled":false}}}"#,
    )?;
    wait_until(
        cluster,
        Duration::from_secs(600),
        &format!("{CLUSTER} was not promoted; {SERVICE} still selects the fenced {STATEFULSET}"),
        |cluster| {
            Ok(cluster
                .psql(&pod, "SELECT NOT pg_is_in_recovery()")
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
    cluster.patch(
        "service",
        SERVICE,
        "json",
        &format!(
            r#"[{{"op":"replace","path":"/spec/selector","value":{{"cnpg.io/cluster":"{CLUSTER}","cnpg.io/instanceRole":"primary"}}}},{{"op":"replace","path":"/spec/ports/0/targetPort","value":5432}}]"#
        ),
    )?;
    eprintln!("==> {SERVICE} selects the {CLUSTER} primary");
    // A client that connected during the fence holds a read-only session on
    // the StatefulSet; end it, then stop the pod. Its volume is retained.
    cluster.psql(STATEFULSET_POD, TERMINATE_CLIENTS_SQL)?;
    cluster.scale_statefulset(STATEFULSET, 0)?;
    eprintln!(
        "==> {STATEFULSET} scaled to 0 with its volume retained; {CLUSTER} takes every write"
    );
    Ok(())
}

/// Lift the fence after a switchover stopped before the promotion.
pub(crate) fn abort<C: Cluster>(cluster: &mut C, dry_run: bool) -> Result<()> {
    require_not_moved(cluster)?;
    if let Some(object) = cluster_object(cluster)? {
        ensure!(
            is_replica(&object),
            "{CLUSTER} is promoted; lifting the fence would give the data two writers"
        );
    }
    if dry_run {
        eprintln!("DRY-RUN: would lift the fence on {STATEFULSET}");
        return Ok(());
    }
    cluster.psql(STATEFULSET_POD, UNFENCE_SQL)?;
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::collections::{BTreeMap, VecDeque};

    #[derive(Default)]
    struct FakeCluster {
        objects: BTreeMap<(String, String, String), Value>,
        psql: BTreeMap<String, VecDeque<String>>,
        calls: Vec<String>,
        fail_first_apply: bool,
    }

    impl FakeCluster {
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
            let mut cluster = Self::default()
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
                .with(NAMESPACE, "statefulset", LEGACY_WAL_ARCHIVE, json!({}))
                .with(NAMESPACE, "cronjob", LEGACY_BASE_BACKUP, json!({}))
                .answers("SELECT state", &["streaming"])
                .answers("SELECT pg_current_wal_lsn", &["0/60087E8"])
                .answers("SELECT pg_last_wal_replay_lsn", &["f", "t"])
                .answers("SELECT NOT pg_is_in_recovery", &["f", "t"]);
            cluster
                .psql
                .insert("ALTER SYSTEM SET".into(), VecDeque::new());
            cluster
        }

        fn position(&self, prefix: &str) -> usize {
            self.calls
                .iter()
                .position(|call| call.starts_with(prefix))
                .unwrap_or_else(|| panic!("no call {prefix}: {:?}", self.calls))
        }
    }

    impl Cluster for FakeCluster {
        fn get(&mut self, kind: &str, name: &str) -> Result<Option<Value>> {
            self.get_json(NAMESPACE, kind, name)
        }

        fn get_json(&mut self, namespace: &str, kind: &str, name: &str) -> Result<Option<Value>> {
            Ok(self
                .objects
                .get(&(namespace.into(), kind.into(), name.into()))
                .cloned())
        }

        fn apply(&mut self, document: &str) -> Result<()> {
            self.calls.push(format!("apply {document}"));
            if std::mem::take(&mut self.fail_first_apply) {
                bail!("no matches for kind Certificate");
            }
            Ok(())
        }

        fn patch(&mut self, kind: &str, name: &str, patch_type: &str, patch: &str) -> Result<()> {
            self.calls
                .push(format!("patch {kind} {name} {patch_type} {patch}"));
            Ok(())
        }

        fn scale_statefulset(&mut self, name: &str, replicas: u32) -> Result<()> {
            self.calls.push(format!("scale {name} {replicas}"));
            Ok(())
        }

        fn psql(&mut self, pod: &str, sql: &str) -> Result<String> {
            self.calls.push(format!("psql {pod} {sql}"));
            let answers = self
                .psql
                .iter_mut()
                .find(|(prefix, _)| sql.starts_with(prefix.as_str()))
                .map(|(_, answers)| answers);
            Ok(match answers {
                Some(answers) if answers.len() > 1 => answers.pop_front().unwrap_or_default(),
                Some(answers) => answers.front().cloned().unwrap_or_default(),
                None => String::new(),
            })
        }

        fn sleep(&mut self, _duration: Duration) {}
    }

    #[test]
    fn switchover_promotes_only_after_replay_through_the_fenced_position() {
        let mut cluster = FakeCluster::ready_replica();
        switchover(&mut cluster, Duration::from_secs(60), false).unwrap();
        let fence = cluster.position("psql navigator-postgres-0 ALTER SYSTEM SET");
        let replay =
            cluster.position("psql navigator-pg-1 SELECT pg_last_wal_replay_lsn() >= '0/60087E8'");
        let promote = cluster.position("patch cluster navigator-pg merge");
        let archiver = cluster.position("scale navigator-postgres-wal-archive 0");
        let base_backup = cluster.position("patch cronjob navigator-postgres-base-backup merge");
        let service = cluster.position("patch service navigator-postgres json");
        let scale = cluster.position("scale navigator-postgres 0");
        assert!(fence < replay && replay < promote && promote < service && service < scale);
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
    fn switchover_that_never_replays_keeps_the_fence_and_the_service() {
        let mut cluster =
            FakeCluster::ready_replica().answers("SELECT pg_last_wal_replay_lsn", &["f"]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("stays fenced"), "{error}");
        assert!(error.to_string().contains("abort"), "{error}");
        assert!(!cluster.calls.iter().any(|c| c.starts_with("patch")));
        assert!(!cluster.calls.iter().any(|c| c.starts_with("scale")));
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
        assert!(!cluster.calls.iter().any(|c| c.contains("ALTER SYSTEM")));
    }

    #[test]
    fn switchover_dry_run_checks_everything_and_changes_nothing() {
        let mut cluster = FakeCluster::ready_replica();
        switchover(&mut cluster, Duration::from_secs(60), true).unwrap();
        assert!(
            cluster.calls.iter().all(|c| c.contains("SELECT state")),
            "{:?}",
            cluster.calls
        );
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
        abort(&mut cluster, false).unwrap();
        assert!(cluster.calls[0].contains("ALTER SYSTEM RESET default_transaction_read_only"));
        let mut promoted = FakeCluster::ready_replica().with(
            NAMESPACE,
            "cluster",
            CLUSTER,
            json!({"spec": {"replica": {"enabled": false}}}),
        );
        assert!(abort(&mut promoted, false)
            .unwrap_err()
            .to_string()
            .contains("two writers"));
        assert!(promoted.calls.is_empty());
        let mut dry = FakeCluster::ready_replica();
        abort(&mut dry, true).unwrap();
        assert!(dry.calls.is_empty());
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
        assert!(ours.contains("@sha256:"), "{ours}");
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
            fail_first_apply: true,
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
            fail_first_apply: true,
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
        let mut cluster =
            FakeCluster::ready_replica().answers("SELECT pg_current_wal_lsn", &["0/1' OR true"]);
        let error = switchover(&mut cluster, Duration::from_secs(60), false).unwrap_err();
        assert!(error.to_string().contains("stays fenced"), "{error}");
        assert!(!cluster
            .calls
            .iter()
            .any(|c| c.contains("pg_last_wal_replay_lsn")));
    }
}
