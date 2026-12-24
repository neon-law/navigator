//! The shared Firm `ManagedCertificate` across a change to its brand hosts.
//!
//! GKE re-issues a managed certificate whose `spec.domains` change, and
//! issuance takes 20 to 40 minutes, so the certificate is never edited. Its
//! name is a hash of its domain set ([`firm_certificate_name`]), and a
//! changed set is a new certificate:
//!
//! 1. [`begin`], early in `ops ship`, requests this build's certificate unless
//!    it already serves, and adds every Firm certificate serving today to the
//!    rendered Ingress annotation, so the apply never detaches one;
//! 2. the release rolls while Google issues the new certificate;
//! 3. [`finish`], after the rollouts, waits until the new certificate is
//!    `Active` for exactly its set and every host answers trusted TLS, then
//!    detaches and deletes every other Firm certificate.
//!
//! A brand host change therefore costs one issuance, overlapped with the
//! roll, and brand readiness runs only once every host serves.
//! `ops certificates pre-roll` runs the same two halves ahead of a release.
//! See `docs/dns.md`, "Changing shared certificate domains".

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};

use super::ship::{
    firm_certificate_hosts, firm_certificate_name, kubectl, kubectl_json_if_present,
    managed_certificate_document, ShipConfig, FIRM_CERTIFICATE_PREFIX,
    TARGET_PROXY_CERTIFICATE_LIMIT,
};

/// The GKE Ingress every brand host routes through.
const INGRESS_NAME: &str = "navigator-web-gke";

const MANAGED_CERTIFICATES_ANNOTATION: &str = "networking.gke.io/managed-certificates";

/// The certificates the load balancer holds, by their Compute Engine names.
/// GKE writes it, and an entry can outlive its `ManagedCertificate`.
const PRE_SHARED_CERTIFICATES_ANNOTATION: &str = "ingress.gcp.kubernetes.io/pre-shared-cert";

/// The rendered Ingress, relative to the GKE kustomize root.
const INGRESS_FILE: &str = "ingress/ingress.yaml";

/// How long [`finish`] may wait for issuance by default. New Google-managed
/// certificates took 20 to 40 minutes per environment in November 2026.
pub(crate) const DEFAULT_ISSUANCE_TIMEOUT_MINUTES: u32 = 45;

/// The pause between two issuance polls.
const POLL_INTERVAL: Duration = if cfg!(test) {
    Duration::from_secs(1)
} else {
    Duration::from_secs(30)
};

/// What [`begin`] found, carried to [`finish`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Roll {
    /// No Ingress yet: a first deployment provisions everything at once.
    FirstDeployment,
    /// This build's certificate already serves its set.
    Serving,
    /// This build's certificate is issuing; `keep` stays attached until it
    /// serves.
    Issuing { keep: Vec<String> },
}

/// The cluster and network effects the roll needs, behind a seam so tests
/// script them.
pub(crate) trait Cluster {
    fn get_json(&mut self, kind: &str, name: &str) -> Result<Option<serde_json::Value>>;
    fn list_names(&mut self, kind: &str) -> Result<Vec<String>>;
    fn apply(&mut self, document: &str) -> Result<()>;
    fn delete(&mut self, kind: &str, name: &str) -> Result<()>;
    fn annotate_ingress(&mut self, ingress: &str, key: &str, value: &str) -> Result<()>;
    /// A trusted TLS handshake to `https://<host>/` through the ordinary
    /// trust store, given at most `max`. Never insecure.
    fn tls_trusted(&mut self, host: &str, max: Duration) -> bool;
    fn sleep(&mut self, duration: Duration);
    /// Time since the roll began, reads and checks included.
    fn elapsed(&self) -> Duration;
}

/// The live cluster through `kubectl`, and `curl` for the TLS check.
pub(crate) struct KubectlCluster<'a> {
    pub cfg: &'a ShipConfig,
    pub started: std::time::Instant,
}

impl KubectlCluster<'_> {
    fn run(&self, args: &[&str], what: &str) -> Result<()> {
        let status = kubectl(self.cfg)
            .args(args)
            .status()
            .with_context(|| format!("run kubectl {what}"))?;
        ensure!(status.success(), "kubectl {what} failed");
        Ok(())
    }
}

impl Cluster for KubectlCluster<'_> {
    fn get_json(&mut self, kind: &str, name: &str) -> Result<Option<serde_json::Value>> {
        kubectl_json_if_present(self.cfg, kind, name)
    }

    fn list_names(&mut self, kind: &str) -> Result<Vec<String>> {
        let out = kubectl(self.cfg)
            .args(["get", kind, "-o", "name"])
            .output()
            .with_context(|| format!("run kubectl get {kind}"))?;
        ensure!(
            out.status.success(),
            "kubectl get {kind} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
        Ok(String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| line.rsplit_once('/').map(|(_, name)| name.to_string()))
            .collect())
    }

    fn apply(&mut self, document: &str) -> Result<()> {
        use std::io::Write as _;
        let mut child = kubectl(self.cfg)
            .args(["apply", "-f", "-"])
            .stdin(std::process::Stdio::piped())
            .spawn()
            .context("run kubectl apply")?;
        let mut stdin = child.stdin.take().expect("invariant: stdin is piped above");
        stdin
            .write_all(document.as_bytes())
            .context("write the Firm certificate to kubectl apply")?;
        drop(stdin);
        let status = child.wait().context("wait for kubectl apply")?;
        ensure!(
            status.success(),
            "kubectl apply of the Firm certificate failed"
        );
        Ok(())
    }

    fn delete(&mut self, kind: &str, name: &str) -> Result<()> {
        self.run(
            &["delete", kind, name, "--ignore-not-found=true"],
            &format!("delete {kind} {name}"),
        )
    }

    fn annotate_ingress(&mut self, ingress: &str, key: &str, value: &str) -> Result<()> {
        self.run(
            &[
                "annotate",
                "ingress",
                ingress,
                &format!("{key}={value}"),
                "--overwrite",
            ],
            &format!("annotate ingress {ingress}"),
        )
    }

    fn tls_trusted(&mut self, host: &str, max: Duration) -> bool {
        std::process::Command::new("curl")
            .args(["--silent", "--output", "/dev/null", "--max-time"])
            .arg(max.as_secs().max(1).to_string())
            .arg(format!("https://{host}/"))
            .status()
            .is_ok_and(|status| status.success())
    }

    fn sleep(&mut self, duration: Duration) {
        std::thread::sleep(duration);
    }

    fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }
}

/// Whether `name` is a shared Firm certificate, current or replaced.
fn is_firm_certificate(name: &str) -> bool {
    name.strip_prefix(FIRM_CERTIFICATE_PREFIX)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

fn certificate_domains(certificate: &serde_json::Value) -> Result<BTreeSet<String>> {
    certificate
        .pointer("/spec/domains")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| anyhow!("the certificate has no spec.domains"))?
        .iter()
        .map(|domain| {
            domain
                .as_str()
                .map(str::to_string)
                .ok_or_else(|| anyhow!("the certificate has a non-string domain"))
        })
        .collect()
}

/// The certificate names the Ingress annotation attaches, in order.
fn attached_certificates(ingress: &serde_json::Value) -> Vec<String> {
    annotation_names(ingress, MANAGED_CERTIFICATES_ANNOTATION)
}

/// The comma-separated names in the Ingress annotation `key`, in order.
fn annotation_names(ingress: &serde_json::Value, key: &str) -> Vec<String> {
    ingress
        .pointer("/metadata/annotations")
        .and_then(|annotations| annotations.get(key))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

fn certificate_status(certificate: &serde_json::Value) -> Option<&str> {
    certificate
        .pointer("/status/certificateStatus")
        .and_then(serde_json::Value::as_str)
}

/// The Compute Engine certificate behind the `ManagedCertificate` `name`.
fn compute_certificate(cluster: &mut dyn Cluster, name: &str) -> Result<Option<String>> {
    Ok(cluster
        .get_json("managedcertificate", name)?
        .as_ref()
        .and_then(|certificate| certificate.pointer("/status/certificateName"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string))
}

/// Refuse, before anything is written, a roll that would push the load
/// balancer past the target proxy's limit: every certificate it holds now,
/// wanted or not, plus each of `wanted` it does not hold yet. Past the limit
/// GKE stops syncing the load balancer at all.
fn ensure_proxy_capacity(cluster: &mut dyn Cluster, wanted: &BTreeSet<String>) -> Result<()> {
    let Some(ingress) = cluster.get_json("ingress", INGRESS_NAME)? else {
        return Ok(());
    };
    let held = annotation_names(&ingress, PRE_SHARED_CERTIFICATES_ANNOTATION);
    let mut unwanted = held.clone();
    let mut added = Vec::new();
    for name in wanted {
        match compute_certificate(cluster, name)? {
            Some(compute) if held.contains(&compute) => unwanted.retain(|entry| *entry != compute),
            _ => added.push(name.as_str()),
        }
    }
    let total = held.len() + added.len();
    if total <= TARGET_PROXY_CERTIFICATE_LIMIT {
        return Ok(());
    }
    for name in cluster.list_names("managedcertificate")? {
        if let Some(compute) = compute_certificate(cluster, &name)? {
            // The Firm certificate this roll replaces serves until it finishes.
            let keep = if is_firm_certificate(&name) {
                "; keep it until its replacement serves"
            } else {
                ""
            };
            for entry in unwanted.iter_mut().filter(|entry| **entry == compute) {
                *entry = format!("{compute} ({name}{keep})");
            }
        }
    }
    let or_none = |names: String| {
        if names.is_empty() {
            "none".into()
        } else {
            names
        }
    };
    bail!(
        "{INGRESS_NAME} would hold {total} certificates and a target HTTPS proxy accepts at most \
         {TARGET_PROXY_CERTIFICATE_LIMIT}. This roll adds {}. Held but not wanted by this build: \
         {}. Nothing was changed; free a slot first, see docs/dns.md, \"When the load balancer \
         holds too many certificates\".",
        or_none(added.join(", ")),
        or_none(unwanted.join(", "))
    )
}

/// Whether the controller reports `certificate` `Active` for exactly
/// `desired`, per domain as well as overall.
fn issued_for(certificate: &serde_json::Value, desired: &BTreeSet<String>) -> Result<bool> {
    if certificate_domains(certificate)? != *desired {
        return Ok(false);
    }
    let domains: BTreeSet<String> = certificate
        .pointer("/status/domainStatus")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("status").and_then(serde_json::Value::as_str) == Some("Active"))
        .filter_map(|entry| entry.get("domain").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect();
    Ok(certificate_status(certificate) == Some("Active") && domains == *desired)
}

/// The most one host's TLS check may take.
const TLS_CHECK_LIMIT: Duration = Duration::from_secs(15);

/// Poll until `certificate` is issued for `desired` and every host answers
/// trusted TLS, or `timeout` elapses. The bound is wall time: reads and host
/// checks count, and each check gets no more than the time left.
fn wait_serving<C: Cluster>(
    cluster: &mut C,
    certificate: &str,
    desired: &BTreeSet<String>,
    timeout: Duration,
) -> Result<()> {
    let deadline = cluster.elapsed() + timeout;
    loop {
        let live = cluster
            .get_json("managedcertificate", certificate)?
            .ok_or_else(|| anyhow!("managedcertificate {certificate} disappeared mid-roll"))?;
        let issued = issued_for(&live, desired)?;
        let mut untrusted: Vec<&str> = Vec::new();
        for host in desired {
            let remaining = deadline.saturating_sub(cluster.elapsed());
            if !issued
                || remaining.is_zero()
                || !cluster.tls_trusted(host, remaining.min(TLS_CHECK_LIMIT))
            {
                untrusted.push(host);
            }
        }
        if untrusted.is_empty() {
            return Ok(());
        }
        let remaining = deadline.saturating_sub(cluster.elapsed());
        if remaining.is_zero() {
            bail!(
                "{certificate} did not serve trusted TLS within {} minutes; pending: {}. The Firm \
                 certificate serving before it stays attached, and a rerun resumes the wait. A \
                 pending host must resolve to the Ingress; rerun once it does, or raise the \
                 timeout.",
                timeout.as_secs() / 60,
                untrusted.join(", ")
            );
        }
        cluster.sleep(remaining.min(POLL_INTERVAL));
    }
}

/// Request the certificate for `desired` unless it already serves, and name
/// the Firm certificates that must stay attached until it does.
pub(crate) fn begin_with<C: Cluster>(
    cluster: &mut C,
    namespace: &str,
    desired: &[String],
    dry_run: bool,
) -> Result<Roll> {
    let target = firm_certificate_name(desired);
    let set: BTreeSet<String> = desired.iter().cloned().collect();
    if let Some(live) = cluster.get_json("managedcertificate", &target)? {
        if issued_for(&live, &set)? {
            return Ok(Roll::Serving);
        }
    }
    let Some(ingress) = cluster.get_json("ingress", INGRESS_NAME)? else {
        return Ok(Roll::FirstDeployment);
    };
    let mut keep = Vec::new();
    for name in attached_certificates(&ingress) {
        if !is_firm_certificate(&name) || name == target {
            continue;
        }
        let live = cluster.get_json("managedcertificate", &name)?;
        if live.as_ref().and_then(certificate_status) == Some("Active") {
            keep.push(name);
        }
    }
    if dry_run {
        eprintln!("DRY-RUN request {target} for [{}]", desired.join(", "));
    } else {
        cluster.apply(&managed_certificate_document(namespace, &target, desired))?;
    }
    eprintln!(
        "==> {target} requested for this build's brand hosts; {} serves until it is Active",
        if keep.is_empty() {
            "nothing else".to_string()
        } else {
            keep.join(", ")
        }
    );
    Ok(Roll::Issuing { keep })
}

/// The rendered annotation's line, key, and certificate names.
fn rendered_annotation(rendered: &str) -> Result<(&str, &str, Vec<&str>)> {
    let line = rendered
        .lines()
        .find(|line| {
            line.trim_start()
                .starts_with(MANAGED_CERTIFICATES_ANNOTATION)
        })
        .ok_or_else(|| anyhow!("the rendered Ingress has no {MANAGED_CERTIFICATES_ANNOTATION}"))?;
    let (key, value) = line
        .split_once(": ")
        .ok_or_else(|| anyhow!("unreadable rendered annotation `{line}`"))?;
    Ok((line, key, value.split(',').map(str::trim).collect()))
}

/// The rendered annotation line with `keep` attached before the target.
fn annotation_keeping(rendered: &str, target: &str, keep: &[String]) -> Result<String> {
    let (line, key, mut names) = rendered_annotation(rendered)?;
    let at = names
        .iter()
        .position(|name| *name == target)
        .ok_or_else(|| anyhow!("the rendered Ingress does not attach {target}"))?;
    for (offset, name) in keep.iter().enumerate() {
        names.insert(at + offset, name);
    }
    Ok(rendered.replacen(line, &format!("{key}: {}", names.join(",")), 1))
}

/// Keep `roll`'s serving certificates in the rendered Ingress at `root`.
fn keep_attached(root: &Path, target: &str, roll: &Roll) -> Result<()> {
    let Roll::Issuing { keep } = roll else {
        return Ok(());
    };
    if keep.is_empty() {
        return Ok(());
    }
    let rendered = rendered_ingress(root)?;
    let path = root.join(INGRESS_FILE);
    std::fs::write(&path, annotation_keeping(&rendered, target, keep)?)
        .with_context(|| format!("write {}", path.display()))
}

fn rendered_ingress(root: &Path) -> Result<String> {
    let path = root.join(INGRESS_FILE);
    std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))
}

/// Wait for the certificate [`begin_with`] requested, then detach the ones
/// it kept and delete every other Firm certificate.
pub(crate) fn finish_with<C: Cluster>(
    cluster: &mut C,
    desired: &[String],
    roll: &Roll,
    timeout: Duration,
    dry_run: bool,
) -> Result<()> {
    let target = firm_certificate_name(desired);
    if *roll == Roll::FirstDeployment {
        return Ok(());
    }
    if dry_run {
        eprintln!("DRY-RUN wait for {target} to serve, then delete every other Firm certificate");
        return Ok(());
    }
    if let Roll::Issuing { keep } = roll {
        let set: BTreeSet<String> = desired.iter().cloned().collect();
        wait_serving(cluster, &target, &set, timeout)?;
        eprintln!("==> {target} is Active and serves trusted TLS for every host");
        if !keep.is_empty() {
            let ingress = cluster
                .get_json("ingress", INGRESS_NAME)?
                .ok_or_else(|| anyhow!("ingress {INGRESS_NAME} is missing"))?;
            let names: Vec<String> = attached_certificates(&ingress)
                .into_iter()
                .filter(|name| !keep.contains(name))
                .collect();
            cluster.annotate_ingress(
                INGRESS_NAME,
                MANAGED_CERTIFICATES_ANNOTATION,
                &names.join(","),
            )?;
        }
    }
    for name in cluster.list_names("managedcertificate")? {
        if is_firm_certificate(&name) && name != target {
            cluster.delete("managedcertificate", &name)?;
            eprintln!("==> deleted {name}, replaced by {target}");
        }
    }
    Ok(())
}

fn live_cluster(cfg: &ShipConfig) -> KubectlCluster<'_> {
    KubectlCluster {
        cfg,
        started: std::time::Instant::now(),
    }
}

/// Check that every certificate the rendered tree at `root` attaches fits,
/// then [`begin_with`] against `cfg`'s cluster and keep the serving
/// certificates in the tree the ship is about to apply.
pub(crate) fn begin(cfg: &ShipConfig, root: &Path, dry_run: bool) -> Result<Roll> {
    let desired = firm_certificate_hosts(&cfg.public_host, cfg.staging);
    let cluster = &mut live_cluster(cfg);
    let wanted = rendered_annotation(&rendered_ingress(root)?)?
        .2
        .into_iter()
        .map(str::to_string)
        .collect();
    ensure_proxy_capacity(cluster, &wanted)?;
    let roll = begin_with(cluster, &cfg.namespace, &desired, dry_run)?;
    keep_attached(root, &firm_certificate_name(&desired), &roll)?;
    Ok(roll)
}

/// [`finish_with`] against `cfg`'s cluster.
pub(crate) fn finish(
    cfg: &ShipConfig,
    roll: &Roll,
    timeout_minutes: u32,
    dry_run: bool,
) -> Result<()> {
    finish_with(
        &mut live_cluster(cfg),
        &firm_certificate_hosts(&cfg.public_host, cfg.staging),
        roll,
        Duration::from_secs(u64::from(timeout_minutes) * 60),
        dry_run,
    )
}

/// Attach `target` to the live Ingress beside what it attaches now, for a
/// roll that runs outside `ops ship`.
fn attach_live<C: Cluster>(cluster: &mut C, target: &str) -> Result<()> {
    let ingress = cluster
        .get_json("ingress", INGRESS_NAME)?
        .ok_or_else(|| anyhow!("ingress {INGRESS_NAME} is missing"))?;
    let mut names = attached_certificates(&ingress);
    if names.iter().any(|name| name == target) {
        return Ok(());
    }
    names.push(target.to_string());
    cluster.annotate_ingress(
        INGRESS_NAME,
        MANAGED_CERTIFICATES_ANNOTATION,
        &names.join(","),
    )
}

/// `begin`, attach, and `finish` against any cluster: the whole roll ahead of
/// a release.
pub(crate) fn pre_roll_with<C: Cluster>(
    cluster: &mut C,
    namespace: &str,
    desired: &[String],
    timeout: Duration,
    dry_run: bool,
) -> Result<Roll> {
    let mut wanted: BTreeSet<String> = cluster
        .get_json("ingress", INGRESS_NAME)?
        .iter()
        .flat_map(attached_certificates)
        .collect();
    wanted.insert(firm_certificate_name(desired));
    ensure_proxy_capacity(cluster, &wanted)?;
    let roll = begin_with(cluster, namespace, desired, dry_run)?;
    if matches!(roll, Roll::Issuing { .. }) && !dry_run {
        attach_live(cluster, &firm_certificate_name(desired))?;
    }
    finish_with(cluster, desired, &roll, timeout, dry_run)?;
    Ok(roll)
}

/// `hudson ops certificates pre-roll`: resolve the deployment, fetch its
/// cluster credentials, and roll the Firm certificate ahead of the release.
pub fn pre_roll_for_deployment(
    deployment: &str,
    deployments_dir: Option<&std::path::Path>,
    project_id: Option<&str>,
    timeout_minutes: u32,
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
    let desired = firm_certificate_hosts(&cfg.public_host, cfg.staging);
    let target = firm_certificate_name(&desired);
    let roll = pre_roll_with(
        &mut live_cluster(&cfg),
        &cfg.namespace,
        &desired,
        Duration::from_secs(u64::from(timeout_minutes) * 60),
        dry_run,
    )?;
    eprintln!("==> {}", roll_report(&roll, &target, dry_run));
    Ok(())
}

/// What the operator is told once a pre-roll ends.
fn roll_report(roll: &Roll, target: &str, dry_run: bool) -> String {
    match roll {
        Roll::FirstDeployment => {
            format!("no Ingress on this deployment yet; ops ship provisions {target}")
        }
        Roll::Serving => format!("{target} already serves this build's hosts"),
        Roll::Issuing { .. } if dry_run => {
            "rerun without --dry-run to pre-roll this deployment".to_string()
        }
        Roll::Issuing { .. } => format!("{target} pre-rolled; the release finds it serving"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, VecDeque};

    #[test]
    fn a_dry_run_never_claims_the_certificate_was_rolled() {
        let issuing = Roll::Issuing { keep: vec![] };
        for (roll, dry_run, expected) in [
            (
                &Roll::FirstDeployment,
                false,
                "ops ship provisions firm-tls",
            ),
            (&Roll::Serving, false, "firm-tls already serves"),
            (&issuing, true, "rerun without --dry-run"),
            (&issuing, false, "firm-tls pre-rolled"),
        ] {
            let report = roll_report(roll, "firm-tls", dry_run);
            assert!(report.contains(expected), "{report}");
        }
    }

    /// An in-memory cluster. Each `get_json` of a certificate returns the next
    /// scripted status for it, then keeps returning the last one.
    #[derive(Default)]
    struct FakeCluster {
        objects: BTreeMap<(String, String), serde_json::Value>,
        statuses: BTreeMap<String, VecDeque<serde_json::Value>>,
        untrusted: BTreeSet<String>,
        log: Vec<String>,
        slept: Duration,
        /// How long each TLS check takes, capped by the limit it is given.
        tls_cost: Duration,
        spent: Duration,
        /// The call this cluster refuses.
        refused: Option<&'static str>,
    }

    impl FakeCluster {
        fn admit(&self, call: &str) -> Result<()> {
            ensure!(self.refused != Some(call), "{call} refused");
            Ok(())
        }
    }

    impl Cluster for FakeCluster {
        fn get_json(&mut self, kind: &str, name: &str) -> Result<Option<serde_json::Value>> {
            self.admit("get")?;
            let key = (kind.to_string(), name.to_string());
            let Some(object) = self.objects.get_mut(&key) else {
                return Ok(None);
            };
            if let Some(queue) = self.statuses.get_mut(name) {
                if let Some(status) = queue.pop_front() {
                    object["status"] = status;
                }
            }
            Ok(Some(object.clone()))
        }

        fn list_names(&mut self, kind: &str) -> Result<Vec<String>> {
            self.admit("list")?;
            Ok(self
                .objects
                .keys()
                .filter(|(k, _)| k == kind)
                .map(|(_, name)| name.clone())
                .collect())
        }

        fn apply(&mut self, document: &str) -> Result<()> {
            let doc: serde_json::Value = serde_yaml::from_str(document)?;
            let name = doc["metadata"]["name"].as_str().unwrap().to_string();
            self.log.push(format!("apply {name}"));
            self.objects
                .entry(("managedcertificate".into(), name))
                .or_insert(doc);
            Ok(())
        }

        fn delete(&mut self, kind: &str, name: &str) -> Result<()> {
            self.log.push(format!("delete {name}"));
            self.objects.remove(&(kind.to_string(), name.to_string()));
            Ok(())
        }

        fn annotate_ingress(&mut self, ingress: &str, key: &str, value: &str) -> Result<()> {
            self.admit("annotate")?;
            self.log.push(format!("annotate {value}"));
            let object = self
                .objects
                .get_mut(&("ingress".to_string(), ingress.to_string()))
                .unwrap();
            object["metadata"]["annotations"][key] = value.into();
            Ok(())
        }

        fn tls_trusted(&mut self, host: &str, max: Duration) -> bool {
            self.spent += self.tls_cost.min(max);
            !self.untrusted.contains(host)
        }

        fn sleep(&mut self, duration: Duration) {
            self.slept += duration;
            self.spent += duration;
        }

        fn elapsed(&self) -> Duration {
            self.spent
        }
    }

    fn hosts(list: &[&str]) -> Vec<String> {
        list.iter().map(|host| (*host).to_string()).collect()
    }

    fn certificate(name: &str, domains: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "metadata": { "name": name },
            "spec": { "domains": domains },
            "status": active(domains),
        })
    }

    fn active(domains: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "certificateStatus": "Active",
            "domainStatus": domains
                .iter()
                .map(|domain| serde_json::json!({ "domain": domain, "status": "Active" }))
                .collect::<Vec<_>>(),
        })
    }

    fn provisioning(domains: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "certificateStatus": "Provisioning",
            "domainStatus": domains
                .iter()
                .map(|domain| serde_json::json!({ "domain": domain, "status": "Provisioning" }))
                .collect::<Vec<_>>(),
        })
    }

    const NAMESPACE: &str = "navigator";
    const SERVICES: &str = "navigator-web,navigator-forgejo";
    const HOUR: Duration = Duration::from_secs(3600);

    fn name(domains: &[&str]) -> String {
        firm_certificate_name(&hosts(domains))
    }

    /// A cluster whose Ingress attaches the services and `serving`, a Firm
    /// certificate issued for `live`.
    fn cluster(serving: &str, live: &[&str]) -> FakeCluster {
        let mut fake = FakeCluster::default();
        fake.objects.insert(
            ("managedcertificate".into(), serving.into()),
            certificate(serving, live),
        );
        fake.objects.insert(
            ("ingress".into(), INGRESS_NAME.into()),
            serde_json::json!({
                "metadata": { "annotations": {
                    MANAGED_CERTIFICATES_ANNOTATION: format!("{SERVICES},{serving}"),
                } },
            }),
        );
        fake
    }

    fn annotation(fake: &FakeCluster) -> String {
        fake.objects[&("ingress".to_string(), INGRESS_NAME.to_string())]["metadata"]["annotations"]
            [MANAGED_CERTIFICATES_ANNOTATION]
            .as_str()
            .unwrap()
            .to_string()
    }

    #[test]
    fn the_name_is_the_domain_set_whatever_its_order() {
        assert_eq!(name(&["b.test", "a.test"]), name(&["a.test", "b.test"]));
        assert_ne!(name(&["a.test"]), name(&["a.test", "b.test"]));
        assert!(name(&["a.test"]).starts_with("navigator-firm-"));
        assert!(is_firm_certificate("navigator-firm"));
        assert!(is_firm_certificate("navigator-firm-next"));
        assert!(!is_firm_certificate("navigator-firmament"));
        assert!(!is_firm_certificate("navigator-web"));
    }

    #[test]
    fn a_first_deployment_requests_nothing_and_waits_for_nothing() {
        let mut fake = FakeCluster::default();
        let desired = hosts(&["a.test"]);
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        assert_eq!(roll, Roll::FirstDeployment);
        finish_with(&mut fake, &desired, &roll, HOUR, false).unwrap();
        assert!(fake.log.is_empty(), "{:?}", fake.log);
    }

    #[test]
    fn a_serving_certificate_is_left_alone_and_replaced_ones_are_deleted() {
        let target = name(&["a.test", "b.test"]);
        let mut fake = cluster(&target, &["a.test", "b.test"]);
        fake.objects.insert(
            ("managedcertificate".into(), "navigator-firm".into()),
            certificate("navigator-firm", &["a.test"]),
        );
        let desired = hosts(&["b.test", "a.test"]);
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        assert_eq!(roll, Roll::Serving);
        finish_with(&mut fake, &desired, &roll, HOUR, false).unwrap();
        assert_eq!(fake.log, ["delete navigator-firm"]);
        assert_eq!(fake.slept, Duration::ZERO);
    }

    /// The 26.11.9 shape: a host retired. The new certificate is requested
    /// at the start without any wait, the serving one stays attached through
    /// the roll, and only after the new one serves is the old one detached
    /// and deleted.
    #[test]
    fn a_host_change_requests_early_and_swaps_only_once_serving() {
        let mut fake = cluster("navigator-firm", &["a.test", "gone.test"]);
        let desired = hosts(&["a.test"]);
        let target = name(&["a.test"]);
        fake.statuses.insert(
            target.clone(),
            VecDeque::from([
                provisioning(&["a.test"]),
                provisioning(&["a.test"]),
                active(&["a.test"]),
            ]),
        );

        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        assert_eq!(
            roll,
            Roll::Issuing {
                keep: hosts(&["navigator-firm"])
            }
        );
        assert_eq!(fake.log, [format!("apply {target}")]);
        assert_eq!(fake.slept, Duration::ZERO, "the request never waits");

        // The ship's apply attaches the rendered annotation, which keeps
        // the serving certificate beside the new one.
        fake.annotate_ingress(
            INGRESS_NAME,
            MANAGED_CERTIFICATES_ANNOTATION,
            &format!("{SERVICES},navigator-firm,{target}"),
        )
        .unwrap();
        fake.log.clear();

        finish_with(&mut fake, &desired, &roll, HOUR, false).unwrap();
        assert_eq!(
            fake.log,
            [
                format!("annotate {SERVICES},{target}"),
                "delete navigator-firm".to_string(),
            ]
        );
        assert!(fake.slept > Duration::ZERO);
    }

    #[test]
    fn the_serving_certificate_stays_while_a_host_lacks_trusted_tls() {
        let mut fake = cluster("navigator-firm", &["a.test", "gone.test"]);
        let desired = hosts(&["a.test"]);
        let target = name(&["a.test"]);
        fake.statuses
            .insert(target.clone(), VecDeque::from([active(&["a.test"])]));
        fake.untrusted.insert("a.test".into());
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        fake.log.clear();
        let timeout = Duration::from_secs(5);
        let error = finish_with(&mut fake, &desired, &roll, timeout, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("pending: a.test"), "{error}");
        assert!(fake.log.is_empty(), "{:?}", fake.log);
        assert_eq!(fake.slept, timeout);
        assert!(annotation(&fake).contains("navigator-firm"));
    }

    /// Slow or unreachable hosts count against the bound: the wait ends at
    /// the configured timeout, not at the timeout plus every host check.
    #[test]
    fn the_wait_bound_is_wall_time_including_host_checks() {
        let target_hosts = ["a.test", "b.test", "c.test"];
        let mut fake = cluster("navigator-firm", &["a.test"]);
        let desired = hosts(&target_hosts);
        fake.statuses
            .insert(name(&target_hosts), VecDeque::from([active(&target_hosts)]));
        fake.untrusted.extend(hosts(&target_hosts));
        fake.tls_cost = Duration::from_secs(15);
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        let start = fake.elapsed();
        let timeout = Duration::from_secs(60);
        let error = finish_with(&mut fake, &desired, &roll, timeout, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("did not serve trusted TLS"), "{error}");
        assert_eq!(fake.elapsed().saturating_sub(start), timeout);
    }

    /// A rerun after a timed-out wait resumes it: the certificate already
    /// requested is kept, and the one still serving is kept attached.
    #[test]
    fn a_rerun_resumes_the_issuing_certificate() {
        let target = name(&["a.test"]);
        let mut fake = cluster("navigator-firm", &["a.test", "gone.test"]);
        fake.objects.insert(
            ("managedcertificate".into(), target.clone()),
            certificate(&target, &["a.test"]),
        );
        fake.statuses
            .insert(target.clone(), VecDeque::from([provisioning(&["a.test"])]));
        let roll = begin_with(&mut fake, NAMESPACE, &hosts(&["a.test"]), false).unwrap();
        assert_eq!(
            roll,
            Roll::Issuing {
                keep: hosts(&["navigator-firm"])
            }
        );
    }

    #[test]
    fn only_an_active_firm_certificate_is_kept() {
        let mut fake = cluster("navigator-firm", &["a.test"]);
        fake.statuses.insert(
            "navigator-firm".into(),
            VecDeque::from([provisioning(&["a.test"])]),
        );
        let roll = begin_with(&mut fake, NAMESPACE, &hosts(&["b.test"]), false).unwrap();
        assert_eq!(roll, Roll::Issuing { keep: vec![] });
    }

    #[test]
    fn a_dry_run_writes_and_waits_for_nothing() {
        let mut fake = cluster("navigator-firm", &["a.test", "gone.test"]);
        let desired = hosts(&["a.test"]);
        let roll = begin_with(&mut fake, NAMESPACE, &desired, true).unwrap();
        finish_with(&mut fake, &desired, &roll, HOUR, true).unwrap();
        assert!(fake.log.is_empty(), "{:?}", fake.log);
        assert_eq!(fake.slept, Duration::ZERO);
    }

    #[test]
    fn the_rendered_annotation_keeps_the_serving_certificate_before_the_new_one() {
        let target = name(&["a.test"]);
        let rendered = format!(
            "metadata:\n  annotations:\n    {MANAGED_CERTIFICATES_ANNOTATION}: {SERVICES},{target}\n    other: x\n"
        );
        let kept = annotation_keeping(&rendered, &target, &hosts(&["navigator-firm"])).unwrap();
        assert_eq!(
            kept,
            format!(
                "metadata:\n  annotations:\n    {MANAGED_CERTIFICATES_ANNOTATION}: {SERVICES},navigator-firm,{target}\n    other: x\n"
            )
        );

        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("ingress")).unwrap();
        std::fs::write(dir.path().join(INGRESS_FILE), &rendered).unwrap();
        keep_attached(
            dir.path(),
            &target,
            &Roll::Issuing {
                keep: hosts(&["navigator-firm"]),
            },
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(INGRESS_FILE)).unwrap(),
            kept
        );
    }

    /// A cluster whose load balancer holds one certificate per `names`, each
    /// known to the cluster unless it is a raw `mcrt-` name.
    fn load_balancer(names: &[String]) -> FakeCluster {
        let mut fake = FakeCluster::default();
        let mut attached = Vec::new();
        for name in names {
            if name.starts_with("mcrt-") {
                attached.push(name.clone());
                continue;
            }
            attached.push(format!("mcrt-{name}"));
            let mut object = certificate(name, &["a.test"]);
            object["status"]["certificateName"] = format!("mcrt-{name}").into();
            fake.objects
                .insert(("managedcertificate".into(), name.clone()), object);
        }
        fake.objects.insert(
            ("ingress".into(), INGRESS_NAME.into()),
            serde_json::json!({
                "metadata": {"annotations": {PRE_SHARED_CERTIFICATES_ANNOTATION: attached.join(",")}}
            }),
        );
        fake
    }

    /// The 26.12.24 failure: the wanted list fits, but the load balancer also
    /// holds certificates nothing wants, and this build adds one more.
    #[test]
    fn the_limit_counts_what_the_load_balancer_holds_and_names_the_unwanted() {
        let wanted: Vec<String> = (1..=13).map(|i| format!("cert-{i}")).collect();
        let mut held = wanted.clone();
        held.push("navigator-web-retired".into());
        let mut fake = load_balancer(&held);
        let mut with_new: BTreeSet<String> = wanted.into_iter().collect();
        with_new.insert("navigator-web-new".into());
        ensure_proxy_capacity(&mut fake, &with_new).expect("14 held and 1 added fit");

        held.push("mcrt-orphan".into());
        held.push("navigator-firm-old".into());
        let mut fake = load_balancer(&held);
        let error = ensure_proxy_capacity(&mut fake, &with_new)
            .unwrap_err()
            .to_string();
        assert!(error.contains("would hold 17"), "{error}");
        assert!(error.contains("at most 15"), "{error}");
        assert!(error.contains("adds navigator-web-new"), "{error}");
        assert!(
            error.contains("mcrt-navigator-web-retired (navigator-web-retired), mcrt-orphan"),
            "{error}"
        );
        assert!(
            error.contains("(navigator-firm-old; keep it until its replacement serves)"),
            "{error}"
        );
        assert!(!error.contains("cert-1"), "{error}");
        assert!(fake.log.is_empty(), "{:?}", fake.log);

        // Every held certificate is wanted, and one is still being issued.
        let full: Vec<String> = (1..=15).map(|i| format!("cert-{i}")).collect();
        let mut fake = load_balancer(&full);
        fake.objects.insert(
            ("managedcertificate".into(), "navigator-web-new".into()),
            serde_json::json!({}),
        );
        let mut wanted: BTreeSet<String> = full.into_iter().collect();
        wanted.insert("navigator-web-new".into());
        let error = ensure_proxy_capacity(&mut fake, &wanted).unwrap_err();
        let kept = "Held but not wanted by this build: none.";
        assert!(error.to_string().contains(kept), "{error}");
    }

    #[test]
    fn a_pre_roll_attaches_waits_and_swaps_on_the_live_ingress() {
        let mut fake = cluster("navigator-firm", &["a.test", "gone.test"]);
        let desired = hosts(&["a.test"]);
        let target = name(&["a.test"]);
        fake.statuses.insert(
            target.clone(),
            VecDeque::from([provisioning(&["a.test"]), active(&["a.test"])]),
        );
        pre_roll_with(&mut fake, NAMESPACE, &desired, HOUR, false).unwrap();
        assert_eq!(
            fake.log,
            [
                format!("apply {target}"),
                format!("annotate {SERVICES},navigator-firm,{target}"),
                format!("annotate {SERVICES},{target}"),
                "delete navigator-firm".to_string(),
            ]
        );
        assert_eq!(annotation(&fake), format!("{SERVICES},{target}"));
    }

    #[test]
    fn issuance_counts_only_for_the_desired_domain_set() {
        let desired: BTreeSet<String> = hosts(&["a.test", "b.test"]).into_iter().collect();
        let mut cert = certificate("c", &["a.test", "b.test"]);
        assert!(issued_for(&cert, &desired).unwrap());
        cert["status"] = active(&["a.test"]);
        assert!(!issued_for(&cert, &desired).unwrap());
        cert["status"] = provisioning(&["a.test", "b.test"]);
        assert!(!issued_for(&cert, &desired).unwrap());
        cert["status"] = serde_json::Value::Null;
        assert!(!issued_for(&cert, &desired).unwrap());
    }

    /// The release workflow's ship jobs must outlast the one issuance wait at
    /// the default bound, plus the roll itself.
    #[test]
    fn the_release_ship_jobs_absorb_the_issuance_wait() {
        let workflow = include_str!("../../../.github/workflows/release-deploy.yml");
        let doc: serde_yaml::Value = serde_yaml::from_str(workflow).unwrap();
        let jobs = doc["jobs"].as_mapping().unwrap();
        let ships: Vec<u64> = jobs
            .values()
            .filter(|job| {
                job["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with("ship "))
            })
            .map(|job| job["timeout-minutes"].as_u64().unwrap())
            .collect();
        assert_eq!(ships.len(), 2, "ship staging and ship production");
        let floor = u64::from(DEFAULT_ISSUANCE_TIMEOUT_MINUTES) + 30;
        for minutes in ships {
            assert!(minutes >= floor, "ship job timeout {minutes} < {floor}");
        }
    }

    #[test]
    fn domain_sets_annotations_and_a_missing_certificate_fail_closed() {
        let desired: BTreeSet<String> = hosts(&["a.test"]).into_iter().collect();
        let unreadable = serde_json::json!({"spec": {"domains": "a.test"}});
        assert!(issued_for(&unreadable, &desired)
            .unwrap_err()
            .to_string()
            .contains("no spec.domains"));
        let mixed = serde_json::json!({"spec": {"domains": ["a.test", 2]}});
        assert!(issued_for(&mixed, &desired)
            .unwrap_err()
            .to_string()
            .contains("non-string domain"));

        let spaced = serde_json::json!({
            "metadata": {"annotations": {MANAGED_CERTIFICATES_ANNOTATION: " a , , b "}}
        });
        assert_eq!(attached_certificates(&spaced), ["a", "b"]);
        assert!(attached_certificates(&serde_json::json!({})).is_empty());

        let target = name(&["a.test"]);
        let missing = "metadata: {}\n";
        assert!(annotation_keeping(missing, &target, &[])
            .unwrap_err()
            .to_string()
            .contains("has no networking.gke.io/managed-certificates"));
        let unreadable_line = format!("    {MANAGED_CERTIFICATES_ANNOTATION}=other\n");
        assert!(annotation_keeping(&unreadable_line, &target, &[])
            .unwrap_err()
            .to_string()
            .contains("unreadable rendered annotation"));
        let other = format!("    {MANAGED_CERTIFICATES_ANNOTATION}: other\n");
        assert!(annotation_keeping(&other, &target, &[])
            .unwrap_err()
            .to_string()
            .contains("does not attach"));

        let dir = tempfile::tempdir().unwrap();
        for roll in [
            Roll::Serving,
            Roll::FirstDeployment,
            Roll::Issuing { keep: vec![] },
        ] {
            keep_attached(dir.path(), &target, &roll).unwrap();
        }
        let unread = keep_attached(
            dir.path(),
            &target,
            &Roll::Issuing {
                keep: hosts(&["navigator-firm"]),
            },
        )
        .unwrap_err();
        assert!(unread.to_string().contains("read"), "{unread}");
    }

    #[test]
    fn a_cluster_read_failure_stops_the_roll_before_it_writes() {
        let mut failing = FakeCluster {
            refused: Some("get"),
            ..FakeCluster::default()
        };
        let error = begin_with(&mut failing, NAMESPACE, &hosts(&["a.test"]), false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("get refused"), "{error}");

        assert!(failing.log.is_empty());

        let mut failing = FakeCluster {
            refused: Some("list"),
            ..FakeCluster::default()
        };
        let error = finish_with(
            &mut failing,
            &hosts(&["a.test"]),
            &Roll::Serving,
            HOUR,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("list refused"), "{error}");
    }

    #[test]
    fn the_wait_stops_when_the_certificate_or_the_ingress_disappears() {
        let mut fake = cluster("navigator-firm", &["old.test"]);
        let desired = hosts(&["a.test"]);
        let target = name(&["a.test"]);
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        fake.objects
            .remove(&("managedcertificate".into(), target.clone()));
        let error = finish_with(&mut fake, &desired, &roll, HOUR, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("disappeared mid-roll"), "{error}");

        let mut fake = cluster("navigator-firm", &["old.test"]);
        fake.statuses
            .insert(target.clone(), VecDeque::from([active(&["a.test"])]));
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        assert_eq!(
            roll,
            Roll::Issuing {
                keep: hosts(&["navigator-firm"])
            }
        );
        fake.objects
            .remove(&("ingress".into(), INGRESS_NAME.into()));
        fake.log.clear();
        let error = finish_with(&mut fake, &desired, &roll, HOUR, false)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("ingress navigator-web-gke is missing"),
            "{error}"
        );
        assert!(fake.log.is_empty(), "{:?}", fake.log);
    }

    #[test]
    fn an_issuing_certificate_with_nothing_to_keep_is_still_the_only_survivor() {
        let mut fake = cluster("navigator-firm", &["a.test"]);
        fake.statuses.insert(
            "navigator-firm".into(),
            VecDeque::from([provisioning(&["a.test"])]),
        );
        let desired = hosts(&["b.test"]);
        let target = name(&["b.test"]);
        fake.statuses
            .insert(target.clone(), VecDeque::from([active(&["b.test"])]));
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        assert_eq!(roll, Roll::Issuing { keep: vec![] });
        fake.log.clear();
        finish_with(&mut fake, &desired, &roll, HOUR, false).unwrap();
        assert_eq!(fake.log, ["delete navigator-firm"]);
    }

    #[test]
    fn pre_roll_attaches_nothing_when_the_certificate_already_serves_or_the_run_is_dry() {
        let desired = hosts(&["a.test", "b.test"]);
        let target = name(&["a.test", "b.test"]);
        let mut fake = cluster(&target, &["b.test", "a.test"]);
        fake.objects.insert(
            ("managedcertificate".into(), "navigator-firm".into()),
            certificate("navigator-firm", &["a.test"]),
        );
        let roll = pre_roll_with(&mut fake, NAMESPACE, &desired, HOUR, false).unwrap();
        assert_eq!(roll, Roll::Serving);
        assert_eq!(fake.log, ["delete navigator-firm"]);

        let mut dry = cluster("navigator-firm", &["a.test", "gone.test"]);
        let roll = pre_roll_with(&mut dry, NAMESPACE, &hosts(&["a.test"]), HOUR, true).unwrap();
        assert!(matches!(roll, Roll::Issuing { .. }));
        assert!(dry.log.is_empty(), "{:?}", dry.log);
        assert_eq!(dry.slept, Duration::ZERO);
    }

    #[test]
    fn attaching_to_the_live_ingress_refuses_a_missing_one_and_skips_a_duplicate() {
        let mut missing = FakeCluster::default();
        let error = attach_live(&mut missing, "navigator-firm-next")
            .unwrap_err()
            .to_string();
        assert!(error.contains("is missing"), "{error}");

        let target = name(&["a.test"]);
        let mut present = cluster(&target, &["a.test"]);
        attach_live(&mut present, &target).unwrap();
        assert!(present.log.is_empty(), "{:?}", present.log);
    }

    #[test]
    fn a_pre_roll_past_the_certificate_limit_requests_nothing() {
        let full: Vec<String> = (0..TARGET_PROXY_CERTIFICATE_LIMIT)
            .map(|index| format!("cert-{index}"))
            .collect();
        let mut fake = load_balancer(&full);
        let error = pre_roll_with(&mut fake, NAMESPACE, &hosts(&["a.test"]), HOUR, false)
            .unwrap_err()
            .to_string();
        assert!(error.contains("would hold 16"), "{error}");
        assert!(fake.log.is_empty(), "{:?}", fake.log);
    }

    #[test]
    fn resolving_a_deployment_fails_before_the_cluster_is_contacted() {
        let project = pre_roll_for_deployment("example", None, Some("NOPE"), 1, true)
            .unwrap_err()
            .to_string();
        assert!(project.contains("GCP project ID"), "{project}");

        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("deployments")).unwrap();
        let missing = pre_roll_for_deployment("missing-row", Some(root.path()), None, 1, true)
            .unwrap_err()
            .to_string();
        assert!(missing.contains("no deployment"), "{missing}");
    }

    /// A `kubectl` on `PATH` that serves objects from files, records every
    /// call, and fails while a `fail` marker exists.
    struct FakeKubectl {
        dir: tempfile::TempDir,
        _restore: crate::test_env::RestoreEnv,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    static PATH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    impl FakeKubectl {
        fn install() -> Self {
            use std::os::unix::fs::PermissionsExt as _;
            let lock = PATH_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let dir = tempfile::tempdir().unwrap();
            let script = dir.path().join("kubectl");
            std::fs::write(
                &script,
                format!(
                    "#!/bin/sh\nd='{}'\necho \"$*\" >> \"$d/log\"\nshift 4\n\
                     if [ \"$1\" = apply ]; then cat > \"$d/applied\"; fi\n\
                     if [ -f \"$d/fail\" ]; then echo 'example failure' >&2; exit 1; fi\n\
                     if [ \"$1\" = get ]; then\n  if [ \"$3\" = -o ]; then cat \"$d/names\"; exit 0; fi\n  \
                     f=\"$d/$2-$3.json\"; if [ -f \"$f\" ]; then cat \"$f\"; fi\nfi\nexit 0\n",
                    dir.path().display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::write(dir.path().join("names"), "").unwrap();
            let restore = crate::test_env::RestoreEnv::of(["PATH"]);
            let path = std::env::var_os("PATH");
            let inherited = path
                .as_deref()
                .map(std::ffi::OsStr::to_string_lossy)
                .unwrap_or_default();
            std::env::set_var("PATH", format!("{}:{inherited}", dir.path().display()));
            Self {
                dir,
                _restore: restore,
                _lock: lock,
            }
        }

        fn object(&self, kind: &str, name: &str, value: &serde_json::Value) {
            std::fs::write(
                self.dir.path().join(format!("{kind}-{name}.json")),
                value.to_string(),
            )
            .unwrap();
        }

        fn names(&self, names: &[&str]) {
            let listing: String = names.iter().fold(String::new(), |mut listing, name| {
                use std::fmt::Write as _;
                writeln!(listing, "managedcertificate.networking.gke.io/{name}").unwrap();
                listing
            });
            std::fs::write(self.dir.path().join("names"), listing).unwrap();
        }

        fn fail(&self) {
            std::fs::write(self.dir.path().join("fail"), "").unwrap();
        }

        fn read(&self, file: &str) -> String {
            std::fs::read_to_string(self.dir.path().join(file)).unwrap_or_default()
        }
    }

    fn ship_config() -> ShipConfig {
        ShipConfig {
            name: "example-deployment".into(),
            environment: store::DeploymentEnvironment::Dev,
            capabilities: store::deployment::DeploymentCapabilities::default(),
            project_id: "example-project".into(),
            location: "example-region".into(),
            cluster: "navigator".into(),
            registry: "registry.example/navigator".into(),
            namespace: NAMESPACE.into(),
            web_image_name: "neon-server".into(),
            public_host: "navigator.example.invalid".into(),
            staging: false,
            asset_base_url: "https://navigator.example.invalid/assets".into(),
            google_service_account_id: "navigator-web".into(),
            primary_domain: "navigator.example.invalid".into(),
            secret_name: "navigator-web-secrets".into(),
            context: "example-context".into(),
        }
    }

    fn live_ingress(kubectl: &FakeKubectl, attached: &str) {
        kubectl.object(
            "ingress",
            INGRESS_NAME,
            &serde_json::json!({
                "metadata": {"annotations": {MANAGED_CERTIFICATES_ANNOTATION: attached}}
            }),
        );
    }

    #[test]
    fn begin_requests_through_kubectl_and_keeps_the_serving_certificate_in_the_render() {
        let kubectl = FakeKubectl::install();
        let cfg = ship_config();
        let desired = firm_certificate_hosts(&cfg.public_host, cfg.staging);
        let target = firm_certificate_name(&desired);
        live_ingress(&kubectl, "navigator-web,navigator-firm");
        kubectl.object(
            "managedcertificate",
            "navigator-firm",
            &certificate("navigator-firm", &["navigator.example.invalid"]),
        );
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("ingress")).unwrap();
        std::fs::write(
            root.path().join(INGRESS_FILE),
            format!("metadata:\n  annotations:\n    {MANAGED_CERTIFICATES_ANNOTATION}: navigator-web,{target}\n"),
        )
        .unwrap();

        let roll = begin(&cfg, root.path(), false).unwrap();
        assert_eq!(
            roll,
            Roll::Issuing {
                keep: vec!["navigator-firm".into()]
            }
        );
        let applied = kubectl.read("applied");
        assert!(applied.contains(&format!("name: {target}")), "{applied}");
        assert!(applied.contains("- navigator.example.invalid"), "{applied}");
        let rendered = std::fs::read_to_string(root.path().join(INGRESS_FILE)).unwrap();
        assert!(
            rendered.contains(&format!("navigator-web,navigator-firm,{target}")),
            "{rendered}"
        );
        assert!(kubectl
            .read("log")
            .starts_with("--context example-context -n navigator get ingress"));
    }

    #[test]
    fn begin_requests_nothing_when_a_new_brand_certificate_exceeds_the_limit() {
        let kubectl = FakeKubectl::install();
        let cfg = ship_config();
        let target = firm_certificate_name(&firm_certificate_hosts(&cfg.public_host, cfg.staging));
        let held: Vec<String> = (0..TARGET_PROXY_CERTIFICATE_LIMIT)
            .map(|index| format!("mcrt-{index}"))
            .collect();
        kubectl.object(
            "ingress",
            INGRESS_NAME,
            &serde_json::json!({
                "metadata": {"annotations": {PRE_SHARED_CERTIFICATES_ANNOTATION: held.join(",")}}
            }),
        );
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("ingress")).unwrap();
        std::fs::write(
            root.path().join(INGRESS_FILE),
            format!("    {MANAGED_CERTIFICATES_ANNOTATION}: navigator-web-new,{target}\n"),
        )
        .unwrap();
        let error = begin(&cfg, root.path(), false).unwrap_err().to_string();
        assert!(error.contains("would hold 17"), "{error}");
        assert!(error.contains("navigator-web-new"), "{error}");
        assert_eq!(kubectl.read("applied"), "");
    }

    #[test]
    fn finish_deletes_every_replaced_firm_certificate_through_kubectl() {
        let kubectl = FakeKubectl::install();
        let cfg = ship_config();
        let target = firm_certificate_name(&firm_certificate_hosts(&cfg.public_host, cfg.staging));
        kubectl.names(&["navigator-firm", &target, "navigator-web"]);

        finish(&cfg, &Roll::Serving, 1, true).unwrap();
        assert_eq!(kubectl.read("log"), "", "a dry run calls nothing");
        finish(&cfg, &Roll::Serving, 1, false).unwrap();
        let log = kubectl.read("log");
        assert!(
            log.contains("delete managedcertificate navigator-firm --ignore-not-found=true"),
            "{log}"
        );
        assert!(
            !log.contains(&format!("delete managedcertificate {target}")),
            "{log}"
        );
        assert!(
            !log.contains("delete managedcertificate navigator-web"),
            "{log}"
        );
    }

    #[test]
    fn a_live_pre_roll_attaches_the_target_and_stops_when_it_disappears() {
        let kubectl = FakeKubectl::install();
        let cfg = ship_config();
        let desired = firm_certificate_hosts(&cfg.public_host, cfg.staging);
        let target = firm_certificate_name(&desired);
        live_ingress(&kubectl, "navigator-web");
        let error = pre_roll_with(
            &mut live_cluster(&cfg),
            NAMESPACE,
            &desired,
            Duration::ZERO,
            false,
        )
        .unwrap_err();
        assert!(
            error.to_string().contains("disappeared mid-roll"),
            "{error}"
        );
        let log = kubectl.read("log");
        assert!(
            log.contains(&format!(
                "annotate ingress {INGRESS_NAME} {MANAGED_CERTIFICATES_ANNOTATION}=navigator-web,{target} --overwrite"
            )),
            "{log}"
        );
    }

    #[test]
    fn a_failing_kubectl_stops_each_cluster_call() {
        let kubectl = FakeKubectl::install();
        kubectl.fail();
        let cfg = ship_config();
        let mut cluster = live_cluster(&cfg);
        let error = |result: Result<()>| result.unwrap_err().to_string();
        assert_eq!(
            cluster
                .list_names("managedcertificate")
                .unwrap_err()
                .to_string(),
            "kubectl get managedcertificate failed: example failure"
        );
        assert_eq!(
            error(cluster.delete("managedcertificate", "navigator-firm")),
            "kubectl delete managedcertificate navigator-firm failed"
        );
        assert_eq!(
            error(cluster.annotate_ingress(INGRESS_NAME, "example", "value")),
            format!("kubectl annotate ingress {INGRESS_NAME} failed")
        );
        assert_eq!(
            error(cluster.apply("kind: ManagedCertificate\n")),
            "kubectl apply of the Firm certificate failed"
        );
        assert_eq!(kubectl.read("applied"), "kind: ManagedCertificate\n");
        assert!(cluster.get_json("ingress", INGRESS_NAME).is_err());
    }

    #[test]
    fn the_live_tls_check_fails_closed_and_the_clock_is_wall_time() {
        let cfg = ship_config();
        let mut cluster = live_cluster(&cfg);
        assert!(!cluster.tls_trusted("127.0.0.1:9", Duration::from_secs(1)));
        cluster.sleep(Duration::from_millis(1));
        assert!(cluster.elapsed() >= Duration::from_millis(1));
    }

    /// A named row fetches its own cluster credentials, then reads the
    /// cluster: a dry run reports each state without requesting anything.
    #[test]
    fn a_named_deployment_fetches_its_credentials_and_a_dry_run_requests_nothing() {
        use std::os::unix::fs::PermissionsExt as _;
        let kubectl = FakeKubectl::install();
        let gcloud = kubectl.dir.path().join("gcloud");
        std::fs::write(
            &gcloud,
            format!(
                "#!/bin/sh\necho \"gcloud $*\" >> '{}/log'\n",
                kubectl.dir.path().display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&gcloud, std::fs::Permissions::from_mode(0o755)).unwrap();
        let previous = crate::test_env::RestoreEnv::of(["KUBECONFIG"]);
        let tree =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/deployment-tree");
        let loaded =
            super::super::deployments::Deployment::load(&tree, "example-deployment").unwrap();
        let cfg = ShipConfig::from_deployment(&loaded).unwrap();
        let desired = firm_certificate_hosts(&cfg.public_host, cfg.staging);
        let target = firm_certificate_name(&desired);
        let pre_roll = || pre_roll_for_deployment("example-deployment", Some(&tree), None, 1, true);

        pre_roll().expect("no Ingress yet");
        let log = kubectl.read("log");
        assert!(
            log.starts_with(&format!(
                "gcloud container clusters get-credentials {}",
                cfg.cluster
            )),
            "{log}"
        );
        assert!(
            log.contains(&format!("get managedcertificate {target}")),
            "{log}"
        );

        live_ingress(&kubectl, "navigator-web");
        pre_roll().expect("a dry run of a pending roll");

        let hosts: Vec<&str> = desired.iter().map(String::as_str).collect();
        kubectl.object("managedcertificate", &target, &certificate(&target, &hosts));
        pre_roll().expect("already serving");

        drop(previous);
        let log = kubectl.read("log");
        assert_eq!(log.matches("get-credentials").count(), 3, "{log}");
        assert!(!log.contains(" apply "), "{log}");
        assert!(!log.contains(" annotate "), "{log}");
        assert!(!log.contains(" delete "), "{log}");
        assert_eq!(kubectl.read("applied"), "");
    }

    /// A certificate issued for other domains is not the one this roll waits for.
    #[test]
    fn a_certificate_for_other_domains_is_not_issued_for_the_roll() {
        let active = serde_json::json!({
            "spec": {"domains": ["www.example.test"]},
            "status": {"certificateStatus": "Active",
                "domainStatus": [{"domain": "www.example.test", "status": "Active"}]},
        });
        let domains = |names: &[&str]| names.iter().map(ToString::to_string).collect();
        assert!(issued_for(&active, &domains(&["www.example.test"])).unwrap());
        assert!(!issued_for(&active, &domains(&["www.example.test", "new.example.test"])).unwrap());
    }

    /// The replaced certificate survives an Ingress that would not detach it.
    #[test]
    fn a_refused_detach_deletes_nothing() {
        let desired = hosts(&["a.test"]);
        let target = name(&["a.test"]);
        let mut fake = cluster("navigator-firm", &["old.test"]);
        fake.statuses
            .insert(target, VecDeque::from([active(&["a.test"])]));
        let roll = begin_with(&mut fake, NAMESPACE, &desired, false).unwrap();
        fake.refused = Some("annotate");
        fake.log.clear();
        let error = finish_with(&mut fake, &desired, &roll, HOUR, false).unwrap_err();
        assert_eq!(error.to_string(), "annotate refused");
        assert!(fake.log.is_empty(), "{:?}", fake.log);
    }

    #[test]
    fn a_rendered_ingress_that_cannot_be_rewritten_stops_the_roll() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(INGRESS_FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!("    {MANAGED_CERTIFICATES_ANNOTATION}: navigator-firm-new\n"),
        )
        .unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o400)).unwrap();
        let roll = Roll::Issuing {
            keep: hosts(&["navigator-firm"]),
        };
        let error = keep_attached(root.path(), "navigator-firm-new", &roll).unwrap_err();
        assert_eq!(error.to_string(), format!("write {}", path.display()));
    }

    /// A host without `kubectl` names the call it could not make.
    #[test]
    fn a_missing_kubectl_names_the_call() {
        let _kubectl = FakeKubectl::install();
        std::env::set_var("PATH", "/nonexistent");
        let cfg = ship_config();
        let mut cluster = live_cluster(&cfg);
        assert_eq!(
            cluster
                .delete("managedcertificate", "example")
                .unwrap_err()
                .to_string(),
            "run kubectl delete managedcertificate example"
        );
        assert_eq!(
            cluster
                .list_names("managedcertificate")
                .unwrap_err()
                .to_string(),
            "run kubectl get managedcertificate"
        );
    }

    #[test]
    fn a_pre_roll_stops_on_a_row_it_cannot_ship_or_a_cluster_it_cannot_read() {
        use std::os::unix::fs::PermissionsExt as _;
        let tree = crate::test_env::unshippable_tree();
        let pre_roll = |tree: &Path| {
            pre_roll_for_deployment("example-deployment", Some(tree), None, 1, false)
                .unwrap_err()
                .to_string()
        };
        assert_eq!(
            pre_roll(tree.path()),
            "resolve ShipConfig for deployment example-deployment"
        );
        let kubectl = FakeKubectl::install();
        let gcloud = kubectl.dir.path().join("gcloud");
        std::fs::write(&gcloud, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&gcloud, std::fs::Permissions::from_mode(0o755)).unwrap();
        kubectl.fail();
        let shippable =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/deployment-tree");
        assert!(pre_roll(&shippable).contains("example failure"));
        assert_eq!(kubectl.read("applied"), "");
    }
}
