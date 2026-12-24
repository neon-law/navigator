//! Repository-scoped, single-job Forgejo runners in disposable Kubernetes pods.

use cli::forgejo_release::Credential;

use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

use anyhow::{ensure, Context, Result};
use reqwest::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};

use super::cluster::Kube;

const DEADLINE_SECS: u64 = 1800;
const RUNNER_IMAGE: &str = "data.forgejo.org/forgejo/runner@sha256:99467ac759767c1e47088d766dc452d70a64cd737b077e9a374cf97927c2f015";

pub(in crate::devx) fn repository_scope(scope: &str) -> Result<()> {
    let components: Vec<_> = scope.split('/').collect();
    ensure!(
        components.len() == 2
            && components.iter().all(|part| {
                !part.is_empty()
                    && *part != "."
                    && *part != ".."
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            }),
        "runner scope must be one explicit owner/repository"
    );
    Ok(())
}

fn public_ipv4(address: &str) -> Result<Ipv4Addr> {
    let ip: Ipv4Addr = address
        .parse()
        .context("egress destination must be one IPv4 address")?;
    let [a, b, c, _] = ip.octets();
    ensure!(
        !ip.is_private() && !ip.is_loopback() && !ip.is_link_local()
            && !ip.is_documentation() && !ip.is_unspecified() && !ip.is_multicast()
            && a != 0 && a < 224 && !(a == 100 && (64..128).contains(&b))
            && !(a == 192 && b == 0 && c == 0)
            && !(a == 192 && b == 88 && c == 99)
            && !(a == 198 && (18..20).contains(&b)),
        "egress destination must be a public IPv4 address; internal and metadata endpoints are refused"
    );
    Ok(ip)
}

/// Every public IPv4 address `host` resolves to now. A name that resolves
/// to any private, metadata or non-unicast address is refused outright rather
/// than filtered, so a poisoned answer cannot quietly widen egress.
fn resolve_public_ipv4(host: &str) -> Result<Vec<Ipv4Addr>> {
    use std::net::ToSocketAddrs as _;
    ensure!(
        !host.is_empty()
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-.".contains(&c)),
        "egress host must be a DNS name"
    );
    let resolved = (host, 443)
        .to_socket_addrs()
        .with_context(|| format!("resolve egress host {host}"))?;
    public_answers(host, &mut resolved.into_iter())
}

fn public_answers(
    host: &str,
    resolved: &mut dyn Iterator<Item = std::net::SocketAddr>,
) -> Result<Vec<Ipv4Addr>> {
    let mut addresses: Vec<Ipv4Addr> = Vec::new();
    for address in resolved {
        if let std::net::IpAddr::V4(ip) = address.ip() {
            let ip = public_ipv4(&ip.to_string())?;
            if !addresses.contains(&ip) {
                addresses.push(ip);
            }
        }
    }
    ensure!(
        !addresses.is_empty(),
        "egress host {host} has no IPv4 address"
    );
    Ok(addresses)
}

/// The exact `/32` destinations: explicit addresses plus each named host's
/// current public IPv4 addresses, without duplicates.
pub(in crate::devx) fn egress_destinations(
    ips: &[String],
    hosts: &[String],
) -> Result<Vec<Ipv4Addr>> {
    let mut destinations: Vec<Ipv4Addr> = Vec::new();
    let explicit = ips
        .iter()
        .map(|ip| public_ipv4(ip))
        .collect::<Result<Vec<_>>>()?;
    let resolved = hosts
        .iter()
        .map(|host| resolve_public_ipv4(host))
        .collect::<Result<Vec<_>>>()?;
    for ip in explicit.into_iter().chain(resolved.into_iter().flatten()) {
        if !destinations.contains(&ip) {
            destinations.push(ip);
        }
    }
    Ok(destinations)
}

fn dns_ipv4(address: &str) -> Result<Ipv4Addr> {
    let ip: Ipv4Addr = address
        .parse()
        .context("cluster DNS must be one IPv4 address")?;
    ensure!(
        !ip.is_unspecified()
            && !ip.is_loopback()
            && !ip.is_multicast()
            && ip.octets()[0] != 0
            && ip.octets()[0] < 224
            && ip != Ipv4Addr::new(169, 254, 169, 254)
            && ip != Ipv4Addr::new(169, 254, 169, 252),
        "cluster DNS must be a trusted unicast address, never a metadata endpoint"
    );
    Ok(ip)
}

/// The Job annotations recovery reads: which repository-scoped registration
/// this Job holds. A numeric ID and a repository name, never a credential.
pub(in crate::devx) const REGISTRATION_ANNOTATION: &str =
    "navigator.neonlaw.org/runner-registration";
pub(in crate::devx) const REPOSITORY_ANNOTATION: &str = "navigator.neonlaw.org/runner-repository";
/// The label every disposable runner Job carries, so recovery lists exactly
/// these Jobs and nothing else in the namespace.
pub(in crate::devx) const RUNNER_JOB_LABEL: &str = "navigator.neonlaw.org/forgejo-runner";

fn job(name: &str, namespace: &str, secret: &str, repository: &str, registration: u64) -> Value {
    json!({
        "apiVersion": "batch/v1", "kind": "Job",
        "metadata": {
            "name": name, "namespace": namespace,
            "labels": {RUNNER_JOB_LABEL: "true"},
            "annotations": {
                REGISTRATION_ANNOTATION: registration.to_string(),
                REPOSITORY_ANNOTATION: repository
            }
        },
        "spec": {
            "suspend": true, "backoffLimit": 0, "activeDeadlineSeconds": DEADLINE_SECS,
            "ttlSecondsAfterFinished": 300,
            "template": {
                "metadata": {"labels": {"navigator.neonlaw.org/runner-job": name}},
                "spec": {
                    "restartPolicy": "Never", "automountServiceAccountToken": false,
                    "enableServiceLinks": false,
                    "serviceAccountName": name,
                    "securityContext": {
                        "runAsNonRoot": true, "runAsUser": 1000, "runAsGroup": 1000,
                        "fsGroup": 1000, "seccompProfile": {"type": "RuntimeDefault"}
                    },
                    "containers": [{
                        "name": "runner", "image": RUNNER_IMAGE,
                        "command": ["/bin/forgejo-runner", "one-job", "--wait", "--config", "/etc/forgejo-runner/config.yml"],
                        "env": [{"name": "HOME", "value": "/data"}, {"name": "TMPDIR", "value": "/tmp"}],
                        "securityContext": {
                            "allowPrivilegeEscalation": false, "readOnlyRootFilesystem": true,
                            "capabilities": {"drop": ["ALL"]}
                        },
                        "resources": {
                            "requests": {"cpu": "100m", "memory": "128Mi"},
                            "limits": {"cpu": "1", "memory": "512Mi"}
                        },
                        "volumeMounts": [
                            {"name": "config", "mountPath": "/etc/forgejo-runner", "readOnly": true},
                            {"name": "data", "mountPath": "/data"},
                            {"name": "tmp", "mountPath": "/tmp"}
                        ]
                    }],
                    "volumes": [
                        {"name": "config", "secret": {"secretName": secret, "defaultMode": 288}},
                        {"name": "data", "emptyDir": {"sizeLimit": "1Gi"}},
                        {"name": "tmp", "emptyDir": {"sizeLimit": "256Mi"}}
                    ]
                }
            }
        }
    })
}

/// GKE's `NodeLocal` DNS cache listener, which GKE writes into every pod's
/// `resolv.conf`. It is link-local, so a `kube-dns` pod selector never matches
/// it; without this rule the runner cannot resolve anything on GKE (ENG-1230).
#[cfg(test)]
const GKE_NODE_LOCAL_DNS: Ipv4Addr = Ipv4Addr::new(169, 254, 20, 10);

fn network_policy(name: &str, namespace: &str, ips: &[Ipv4Addr], dns: Ipv4Addr) -> Value {
    let destinations: Vec<_> = ips
        .iter()
        .map(|ip| json!({"ipBlock": {"cidr": format!("{ip}/32")}}))
        .collect();
    json!({
        "apiVersion": "networking.k8s.io/v1", "kind": "NetworkPolicy",
        "metadata": {"name": name, "namespace": namespace},
        "spec": {
            "podSelector": {"matchLabels": {"navigator.neonlaw.org/runner-job": name}},
            "policyTypes": ["Ingress", "Egress"], "ingress": [],
            "egress": [
                {"to": [{"namespaceSelector": {"matchLabels": {"kubernetes.io/metadata.name": "kube-system"}},
                    "podSelector": {"matchLabels": {"k8s-app": "kube-dns"}}}],
                    "ports": [{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}]},
                {"to": destinations, "ports": [{"protocol": "TCP", "port": 443}]},
                // NodeLocal DNS uses a link-local listener rather than a selected
                // kube-system pod. This exception permits DNS only, not metadata HTTP.
                {"to": [{"ipBlock": {"cidr": format!("{dns}/32")}}],
                    "ports": [{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}]}
            ]
        }
    })
}

#[derive(Deserialize)]
pub(in crate::devx) struct Registration {
    pub(in crate::devx) id: u64,
    uuid: uuid::Uuid,
    token: String,
}

#[derive(Deserialize)]
struct RegisteredRunner {
    id: u64,
    uuid: uuid::Uuid,
    owner_id: u64,
    repo_id: u64,
    ephemeral: bool,
    #[serde(default)]
    status: String,
}

pub(in crate::devx) struct RunnerApi {
    client: reqwest::Client,
    endpoint: String,
    token: Credential,
}

impl RunnerApi {
    pub(in crate::devx) fn new(origin: &str, repository: &str, token: Credential) -> Result<Self> {
        repository_scope(repository)?;
        let url = url::Url::parse(origin).context("parse Forgejo origin")?;
        // Unit tests drive a loopback mock over HTTP; nothing else may.
        let loopback_test =
            cfg!(test) && url.scheme() == "http" && url.host_str() == Some("127.0.0.1");
        ensure!(
            (url.scheme() == "https" || loopback_test) && url.host_str().is_some()
                && url.username().is_empty() && url.password().is_none()
                && url.query().is_none() && url.fragment().is_none() && url.path() == "/",
            "Forgejo runner registration requires an HTTPS origin without credentials, path, query or fragment"
        );
        Ok(Self {
            client: reqwest::Client::builder()
                .https_only(!loopback_test)
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(30))
                .build()?,
            endpoint: format!(
                "{}/api/v1/repos/{repository}/actions/runners",
                origin.trim_end_matches('/')
            ),
            token,
        })
    }

    pub(in crate::devx) async fn register(&self, name: &str) -> Result<Registration> {
        let response = self
            .client
            .post(&self.endpoint)
            .bearer_auth(self.token.read()?)
            .json(&json!({"name": name, "ephemeral": true}))
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::CREATED,
            "repository-scoped ephemeral runner registration refused ({})",
            response.status()
        );
        let registration: Registration =
            response.json().await.context("read runner registration")?;
        ensure!(
            registration.id > 0
                && !registration.uuid.is_nil()
                && !registration.token.trim().is_empty(),
            "incomplete runner registration"
        );
        if let Err(error) = self.verify_registration(&registration).await {
            self.remove(registration.id)
                .await
                .context("remove unverifiable runner registration")?;
            return Err(error);
        }
        Ok(registration)
    }

    async fn verify_registration(&self, registration: &Registration) -> Result<()> {
        let response = self
            .client
            .get(format!("{}/{}", self.endpoint, registration.id))
            .bearer_auth(self.token.read()?)
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::OK,
            "runner registration cannot be read back"
        );
        let observed: RegisteredRunner = response.json().await.context("read registered runner")?;
        ensure!(
            observed.id == registration.id
                && observed.uuid == registration.uuid
                && observed.ephemeral
                && observed.owner_id == 0
                && observed.repo_id > 0,
            "registered runner is not the requested repository-scoped ephemeral identity"
        );
        Ok(())
    }

    pub(in crate::devx) async fn remove(&self, id: u64) -> Result<()> {
        let response = self
            .client
            .delete(format!("{}/{id}", self.endpoint))
            .bearer_auth(self.token.read()?)
            .send()
            .await?;
        ensure!(
            matches!(
                response.status(),
                StatusCode::NO_CONTENT | StatusCode::NOT_FOUND
            ),
            "runner registration cleanup refused ({})",
            response.status()
        );
        Ok(())
    }

    /// Whether registration `id` has picked up its one job. `None` once the
    /// registration is gone. Forgejo reports `active` while a runner works.
    pub(in crate::devx) async fn busy(&self, id: u64) -> Result<Option<bool>> {
        let response = self
            .client
            .get(format!("{}/{id}", self.endpoint))
            .bearer_auth(self.token.read()?)
            .send()
            .await?;
        if response.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        ensure!(
            response.status() == StatusCode::OK,
            "runner status cannot be read ({})",
            response.status()
        );
        let runner: RegisteredRunner = response.json().await.context("read runner status")?;
        Ok(Some(runner.status == "active"))
    }

    pub(in crate::devx) async fn require_removed(&self, id: u64) -> Result<()> {
        let response = self
            .client
            .get(format!("{}/{id}", self.endpoint))
            .bearer_auth(self.token.read()?)
            .send()
            .await?;
        ensure!(
            response.status() == StatusCode::NOT_FOUND,
            "completed runner remains registered; ephemeral enforcement was not proved"
        );
        Ok(())
    }
}

fn owned(mut object: Value, name: &str, uid: &str) -> Value {
    object["metadata"]["ownerReferences"] = json!([{
        "apiVersion": "batch/v1", "kind": "Job", "name": name, "uid": uid,
        "controller": false, "blockOwnerDeletion": false
    }]);
    object
}

/// The Kubernetes operations a disposable runner needs, scoped to the one
/// runner namespace. `kubectl` on an operator host ([`Kube`]) and the
/// in-cluster API from the runner controller ([`super::kubeapi::InCluster`])
/// both implement it, so the isolation below is the same code either way.
pub(in crate::devx) trait Cluster: Send + Sync {
    fn namespace(&self) -> &str;
    fn create(&self, object: &Value) -> Result<()>;
    /// The Job's JSON, or `None` when it does not exist.
    fn job(&self, name: &str) -> Result<Option<Value>>;
    fn unsuspend(&self, name: &str) -> Result<()>;
    /// Delete the Job and, by ownership, its pod, Secret, service account and policy.
    fn delete_job(&self, name: &str) -> Result<()>;
    fn runner_namespace(&self) -> Result<Value>;
    fn network_policies(&self) -> Result<Value>;
    /// Every Job labelled [`RUNNER_JOB_LABEL`].
    fn runner_jobs(&self) -> Result<Vec<Value>>;
}

impl Cluster for Kube {
    fn namespace(&self) -> &str {
        Kube::namespace(self)
    }

    fn create(&self, object: &Value) -> Result<()> {
        self.output_with_stdin(&["create", "-f", "-"], Some(&serde_json::to_vec(object)?))
            .map_err(|_| anyhow::anyhow!("Kubernetes resource creation failed; inspect operator permissions and private cluster diagnostics"))?;
        Ok(())
    }

    fn job(&self, name: &str) -> Result<Option<Value>> {
        let found = self.output(&["get", "job", name, "--ignore-not-found", "-o", "json"])?;
        if found.trim().is_empty() {
            return Ok(None);
        }
        Ok(Some(serde_json::from_str(&found)?))
    }

    fn unsuspend(&self, name: &str) -> Result<()> {
        self.output(&[
            "patch",
            "job",
            name,
            "--type=merge",
            "-p",
            r#"{"spec":{"suspend":false}}"#,
        ])?;
        Ok(())
    }

    fn delete_job(&self, name: &str) -> Result<()> {
        self.output(&["delete", "job", name, "--ignore-not-found", "--wait=true"])?;
        Ok(())
    }

    fn runner_namespace(&self) -> Result<Value> {
        Ok(serde_json::from_str(&self.output(&[
            "get",
            "namespace",
            Kube::namespace(self),
            "-o",
            "json",
        ])?)?)
    }

    fn network_policies(&self) -> Result<Value> {
        Ok(serde_json::from_str(&self.output(&[
            "get",
            "networkpolicies",
            "-o",
            "json",
        ])?)?)
    }

    fn runner_jobs(&self) -> Result<Vec<Value>> {
        let listed: Value = serde_json::from_str(&self.output(&[
            "get",
            "jobs",
            "-l",
            &format!("{RUNNER_JOB_LABEL}=true"),
            "-o",
            "json",
        ])?)?;
        Ok(listed["items"].as_array().cloned().unwrap_or_default())
    }
}

/// Refuse to start `name` unless the runner namespace is declared isolated
/// and holds no broad `NetworkPolicy`.
pub(in crate::devx) fn require_isolated(kube: &dyn Cluster, name: &str) -> Result<()> {
    namespace_is_isolated(&kube.runner_namespace()?, &kube.network_policies()?, name)
}

fn namespace_is_isolated(namespace: &Value, policies: &Value, name: &str) -> Result<()> {
    ensure!(
        namespace["metadata"]["labels"]["navigator.neonlaw.org/runner-network-policy"] == "enforced"
            && namespace["metadata"]["labels"]["pod-security.kubernetes.io/enforce"] == "restricted",
        "runner namespace must declare enforced NetworkPolicy and restricted Pod Security admission"
    );
    let policies = policies["items"]
        .as_array()
        .context("NetworkPolicy inventory is incomplete")?;
    for policy in policies {
        // NetworkPolicy permissions are additive. Refuse every existing rule
        // except other invocations' exact, unique job selectors.
        let selector = &policy["spec"]["podSelector"];
        let labels = selector["matchLabels"]
            .as_object()
            .context("runner namespace has a broad NetworkPolicy")?;
        ensure!(
            labels.len() == 1
                && labels
                    .get("navigator.neonlaw.org/runner-job")
                    .and_then(Value::as_str)
                    .is_some_and(|other| other.starts_with("forgejo-job-") && other != name)
                && selector.get("matchExpressions").is_none(),
            "runner namespace has a broad NetworkPolicy; isolation cannot be established"
        );
    }
    Ok(())
}

/// Whether `name` is exactly one invocation's disposable Job name.
pub(in crate::devx) fn is_runner_job_name(name: &str) -> bool {
    name.strip_prefix("forgejo-job-")
        .is_some_and(|suffix| suffix.len() == 32 && uuid::Uuid::parse_str(suffix).is_ok())
}

pub(in crate::devx) fn cleanup(
    kube: &dyn Cluster,
    api: &RunnerApi,
    runtime: &tokio::runtime::Runtime,
    name: &str,
    id: u64,
) -> Result<()> {
    ensure!(
        id > 0 && is_runner_job_name(name),
        "cleanup requires the exact Job name and positive registration ID from one invocation"
    );
    let runner = runtime.block_on(api.remove(id));
    let job = kube.delete_job(name);
    runner.context("remove runner registration; retry explicit recovery cleanup")?;
    job.context("remove disposable runner Job; retry explicit recovery cleanup")?;
    Ok(())
}

/// Keep workflow step output in Forgejo. The runner's process log stays at
/// info because debug mode also copies job output to the local log.
fn runner_config(origin: &str, registration: &Registration) -> Result<String> {
    Ok(serde_yaml::to_string(&json!({
        "log": {"level": "info", "job_level": "info"},
        "runner": {"capacity": 1, "labels": ["self-hosted:host"], "timeout": "20m"},
        "cache": {"enabled": false}, "host": {"workdir_parent": "/data/work"},
        "server": {"connections": {"navigator": {"url": origin, "uuid": registration.uuid, "token": registration.token}}}
    }))?)
}

/// Create the suspended Job, its owned identity, Secret and exact egress
/// policy, then start it and wait for it to finish.
pub(in crate::devx) fn execute(
    kube: &dyn Cluster,
    name: &str,
    repository: &str,
    origin: &str,
    ips: &[Ipv4Addr],
    dns: Ipv4Addr,
    registration: &Registration,
) -> Result<()> {
    let namespace = kube.namespace().to_owned();
    let namespace = namespace.as_str();
    kube.create(&job(name, namespace, name, repository, registration.id))?;
    let observed = kube.job(name)?.context("created Job cannot be read back")?;
    let uid = observed["metadata"]["uid"]
        .as_str()
        .filter(|uid| !uid.is_empty())
        .context("created Job has no UID")?;
    let config = runner_config(origin, registration)?;
    for object in [
        json!({"apiVersion": "v1", "kind": "ServiceAccount", "metadata": {"name": name, "namespace": namespace}, "automountServiceAccountToken": false}),
        json!({"apiVersion": "v1", "kind": "Secret", "metadata": {"name": name, "namespace": namespace}, "type": "Opaque", "stringData": {"config.yml": config}}),
        network_policy(name, namespace, ips, dns),
    ] {
        kube.create(&owned(object, name, uid))?;
    }
    kube.unsuspend(name)?;
    let started = Instant::now();
    let mut consecutive_read_failures = 0;
    loop {
        match kube.job(name) {
            Ok(observed) => {
                consecutive_read_failures = 0;
                let observed = observed.context("runner Job disappeared while running")?;
                if observed["status"]["succeeded"].as_u64().unwrap_or(0) > 0 {
                    return Ok(());
                }
                ensure!(
                    observed["status"]["failed"].as_u64().unwrap_or(0) == 0,
                    "one-job runner failed; inspect the Actions run in Forgejo and the runner Job status"
                );
            }
            Err(error) => {
                consecutive_read_failures += 1;
                if consecutive_read_failures == 3 {
                    return Err(error)
                        .context("read the running Job after three consecutive failures");
                }
                tracing::warn!(
                    target: "forgejo",
                    event = "forgejo.runner.poll_failed",
                    job = name,
                    attempt = consecutive_read_failures,
                    "runner Job status read failed; retrying"
                );
            }
        }
        ensure!(
            started.elapsed().as_secs() < DEADLINE_SECS + 60,
            "one-job runner timed out"
        );
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// A dedicated runner namespace, never Navigator's application namespace or
/// a system one, on an explicit context.
pub(in crate::devx) fn validate_namespace(context: &str, namespace: &str) -> Result<()> {
    ensure!(!context.trim().is_empty(), "Kubernetes context is required");
    ensure!(
        !namespace.trim().is_empty() && namespace != "navigator" && !namespace.starts_with("kube-"),
        "use a dedicated runner namespace, separate from application and system workloads"
    );
    Ok(())
}

/// Parse the `NodeLocal` DNS address a runner may query.
pub(in crate::devx) fn dns_address(address: &str) -> Result<Ipv4Addr> {
    dns_ipv4(address)
}

pub(in crate::devx) fn run(options: &crate::ForgejoRunnerArgs) -> Result<()> {
    validate_namespace(&options.context, &options.runner_namespace)?;
    let ips = egress_destinations(&options.egress_ip, &options.egress_host)?;
    let dns = dns_ipv4(&options.dns_ip)?;
    let api = RunnerApi::new(
        &options.url,
        &options.repository,
        Credential::operator(&options.url),
    )?;
    let kube = Kube::selected(&options.context, &options.runner_namespace);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if let (Some(id), Some(name)) = (options.cleanup_registration, &options.cleanup_job) {
        cleanup(&kube, &api, &runtime, name, id)?;
        println!("The selected runner registration and disposable Job were removed.");
        return Ok(());
    }
    ensure!(
        !ips.is_empty(),
        "explicit public egress destinations are required"
    );
    let name = format!("forgejo-job-{}", uuid::Uuid::new_v4().simple());
    require_isolated(&kube, &name)?;
    let registration = runtime.block_on(api.register(&name))?;
    // The numeric registration ID is recovery metadata, never a credential.
    eprintln!("One-job runner {name}, registration {}", registration.id);
    let result = execute(
        &kube,
        &name,
        &options.repository,
        &options.url,
        &ips,
        dns,
        &registration,
    )
    .and_then(|()| runtime.block_on(api.require_removed(registration.id)));
    let cleanup = cleanup(&kube, &api, &runtime, &name, registration.id);
    if let Err(error) = &result {
        eprintln!("One-job runner did not complete: {error}");
    }
    cleanup?;
    result?;
    println!("One-job runner completed and its registration and pod resources were removed. Inspect the workflow result separately.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn operator_client_refuses_cleartext_transport_before_sending_credentials() {
        let server = MockServer::start().await;
        let api = RunnerApi::new(
            "https://forge.example.test/",
            "example/sample",
            "synthetic-operator-token".into(),
        )
        .unwrap();
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(204))
            .expect(0)
            .mount(&server)
            .await;
        assert!(api
            .client
            .delete(server.uri())
            .bearer_auth(api.token.read().unwrap())
            .send()
            .await
            .is_err());
    }

    fn test_api(server: &MockServer) -> RunnerApi {
        RunnerApi {
            client: reqwest::Client::new(),
            endpoint: format!(
                "{}/api/v1/repos/example/sample/actions/runners",
                server.uri()
            ),
            token: "synthetic-operator-token".into(),
        }
    }

    #[tokio::test]
    async fn registration_is_repository_scoped_ephemeral_and_removed_after_one_job() {
        let server = MockServer::start().await;
        let endpoint = "/api/v1/repos/example/sample/actions/runners";
        Mock::given(method("POST")).and(path(endpoint))
            .and(header("authorization", "Bearer synthetic-operator-token"))
            .and(wiremock::matchers::body_json(json!({"name": "proof", "ephemeral": true})))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b", "token": "synthetic-runner-token"
            }))).expect(1).mount(&server).await;
        Mock::given(method("GET"))
            .and(path(format!("{endpoint}/7")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
                "owner_id": 0, "repo_id": 3, "ephemeral": true
            })))
            .up_to_n_times(1)
            .with_priority(1)
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{endpoint}/7")))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .and(path(format!("{endpoint}/7")))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        let api = test_api(&server);
        let registration = api.register("proof").await.unwrap();
        assert_eq!(registration.id, 7);
        assert_eq!(registration.token, "synthetic-runner-token");
        api.require_removed(registration.id).await.unwrap();
        api.remove(registration.id).await.unwrap();
    }

    #[tokio::test]
    async fn persistent_registration_and_failed_cleanup_cannot_report_success() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&server)
            .await;
        let api = test_api(&server);
        assert!(api.require_removed(7).await.is_err());
        assert!(api.remove(7).await.is_err());
    }

    #[tokio::test]
    async fn registration_is_removed_when_ephemeral_read_back_is_not_confirmed() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b", "token": "synthetic-runner-token"
            }))).expect(1).mount(&server).await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
                "owner_id": 0, "repo_id": 3, "ephemeral": false
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&server)
            .await;
        assert!(test_api(&server).register("proof").await.is_err());
    }

    #[test]
    fn registration_does_not_accept_redirects_or_credentials_in_origins() {
        for origin in [
            "http://forge.example.test",
            "https://user:secret@forge.example.test",
            "https://forge.example.test/path",
            "https://forge.example.test?token=secret",
        ] {
            assert!(RunnerApi::new(origin, "example/sample", "synthetic".into()).is_err());
        }
    }

    #[test]
    fn namespace_policy_unions_cannot_allow_internal_or_metadata_access() {
        let namespace = json!({"metadata": {"labels": {
            "navigator.neonlaw.org/runner-network-policy": "enforced",
            "pod-security.kubernetes.io/enforce": "restricted"
        }}});
        assert!(
            namespace_is_isolated(&namespace, &json!({"items": []}), "forgejo-job-current").is_ok()
        );
        assert!(namespace_is_isolated(
            &namespace,
            &json!({"items": [{"spec": {"podSelector": {}}}]}),
            "forgejo-job-current"
        )
        .is_err());
        assert!(
            namespace_is_isolated(&json!({}), &json!({"items": []}), "forgejo-job-current")
                .is_err()
        );
        assert!(namespace_is_isolated(&namespace, &json!({"items": [{"spec": {"podSelector": {"matchLabels": {"navigator.neonlaw.org/runner-job": "forgejo-job-current"}}}}]}), "forgejo-job-current").is_err());
        let policy = network_policy(
            "forgejo-job-proof",
            "proof",
            &["8.8.8.8".parse().unwrap()],
            GKE_NODE_LOCAL_DNS,
        );
        assert_eq!(policy["spec"]["ingress"], json!([]));
        assert_eq!(
            policy["spec"]["egress"][1]["to"],
            json!([{"ipBlock": {"cidr": "8.8.8.8/32"}}])
        );
        assert_eq!(
            policy["spec"]["egress"][1]["ports"],
            json!([{"protocol": "TCP", "port": 443}])
        );
        assert_eq!(
            policy["spec"]["egress"][0]["to"][0]["podSelector"]["matchLabels"]["k8s-app"],
            "kube-dns"
        );
    }

    #[test]
    fn node_local_dns_is_an_exact_dns_only_exception() {
        let dns = dns_ipv4("169.254.20.10").unwrap();
        let policy = network_policy(
            "forgejo-job-proof",
            "proof",
            &["8.8.8.8".parse().unwrap()],
            dns,
        );
        let rule = &policy["spec"]["egress"][2];
        assert_eq!(
            rule["to"],
            json!([{"ipBlock": {"cidr": "169.254.20.10/32"}}])
        );
        assert_eq!(
            rule["ports"],
            json!([{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}])
        );
        for endpoint in [
            "169.254.169.254",
            "169.254.169.252",
            "0.0.0.0",
            "127.0.0.1",
            "224.0.0.1",
            "169.254.0.0/16",
        ] {
            assert!(dns_ipv4(endpoint).is_err(), "{endpoint}");
        }
        assert_eq!(
            network_policy("proof", "proof", &[], dns)["spec"]["egress"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn default_policy_allows_both_kube_dns_and_gke_node_local_dns() {
        // ENG-1230: GKE pods resolve through 169.254.20.10, which the kube-dns
        // pod selector never matches; the default must still resolve there.
        assert_eq!(dns_ipv4("169.254.20.10").unwrap(), GKE_NODE_LOCAL_DNS);
        let policy = network_policy("proof", "proof", &[], GKE_NODE_LOCAL_DNS);
        let dns_ports = json!([{"protocol": "UDP", "port": 53}, {"protocol": "TCP", "port": 53}]);
        let egress = policy["spec"]["egress"].as_array().unwrap();
        assert!(egress.iter().any(|rule| rule["ports"] == dns_ports
            && rule["to"][0]["podSelector"]["matchLabels"]["k8s-app"] == "kube-dns"));
        assert!(egress.iter().any(|rule| rule["ports"] == dns_ports
            && rule["to"] == json!([{"ipBlock": {"cidr": "169.254.20.10/32"}}])));
    }

    #[test]
    fn all_runner_resources_are_collected_with_the_exact_job() {
        let resource = owned(
            json!({"metadata": {"name": "proof"}}),
            "proof",
            "synthetic-uid",
        );
        assert_eq!(
            resource["metadata"]["ownerReferences"][0]["uid"],
            "synthetic-uid"
        );
        assert_eq!(resource["metadata"]["ownerReferences"][0]["kind"], "Job");
        let pin: serde_yaml::Value = serde_yaml::from_str(include_str!(
            "../../../../k8s/forgejo/runner/kustomization.yaml"
        ))
        .unwrap();
        assert!(RUNNER_IMAGE.ends_with(pin["images"][0]["digest"].as_str().unwrap()));
    }

    #[test]
    fn one_job_has_no_shared_filesystem_or_platform_identity() {
        let job = job("runner-proof", "proof", "runner-proof", "example/sample", 7);
        assert_eq!(job["metadata"]["annotations"][REGISTRATION_ANNOTATION], "7");
        assert_eq!(
            job["metadata"]["annotations"][REPOSITORY_ANNOTATION],
            "example/sample"
        );
        assert_eq!(job["metadata"]["labels"][RUNNER_JOB_LABEL], "true");
        assert_eq!(job["spec"]["backoffLimit"], 0);
        assert_eq!(job["spec"]["activeDeadlineSeconds"], 1800);
        let pod = &job["spec"]["template"]["spec"];
        assert_eq!(pod["automountServiceAccountToken"], false);
        assert_eq!(pod["serviceAccountName"], "runner-proof");
        assert_eq!(pod["restartPolicy"], "Never");
        let runner = &pod["containers"][0];
        assert_eq!(runner["command"][1], "one-job");
        assert_eq!(runner["securityContext"]["allowPrivilegeEscalation"], false);
        assert_eq!(runner["securityContext"]["readOnlyRootFilesystem"], true);
        for volume in pod["volumes"].as_array().unwrap() {
            assert!(volume.get("hostPath").is_none());
            assert!(volume.get("persistentVolumeClaim").is_none());
        }
    }

    #[test]
    fn metadata_private_and_unbounded_egress_are_refused() {
        for address in [
            "169.254.169.254",
            "169.254.169.252",
            "10.0.0.1",
            "172.16.1.1",
            "192.168.1.1",
            "127.0.0.1",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
        ] {
            assert!(public_ipv4(address).is_err(), "{address}");
        }
        assert!(public_ipv4("8.8.8.8").is_ok());
        assert!(public_ipv4("0.0.0.0/0").is_err());
        assert!(public_ipv4("::1").is_err());
    }

    /// ENG-1234: a named host replaces hand-collected GitHub addresses, and a
    /// name that resolves to an internal address is refused, not filtered.
    #[test]
    fn egress_hosts_resolve_to_public_addresses_only() {
        assert_eq!(
            egress_destinations(&["8.8.8.8".into(), "8.8.8.8".into()], &[]).unwrap(),
            vec![Ipv4Addr::new(8, 8, 8, 8)]
        );
        assert!(egress_destinations(&[], &["localhost".into()]).is_err());
        assert!(egress_destinations(&[], &["https://forge.example".into()]).is_err());
    }

    #[test]
    fn repository_scope_cannot_be_global_or_an_organization() {
        for scope in [
            "",
            "example",
            "example/",
            "/sample",
            "a/b/c",
            "../sample",
            "a/b\n",
        ] {
            assert!(repository_scope(scope).is_err(), "{scope:?}");
        }
        assert!(repository_scope("example/sample-litigation").is_ok());
        assert!(repository_scope("example/sample.").is_ok());
        for scope in ["example/.", "example/..", "./sample"] {
            assert!(repository_scope(scope).is_err(), "{scope}");
        }
    }

    #[test]
    fn public_destinations_exclude_documentation_benchmark_and_link_local_space() {
        for address in [
            "192.0.2.1",
            "198.51.100.1",
            "203.0.113.1",
            "192.0.0.1",
            "192.88.99.1",
            "198.18.0.1",
            "169.254.1.1",
            "240.0.0.1",
            "100.127.255.255",
        ] {
            assert!(public_ipv4(address).is_err(), "{address}");
        }
        assert_eq!(
            public_ipv4("100.128.0.1").unwrap(),
            Ipv4Addr::new(100, 128, 0, 1)
        );
        assert!(egress_destinations(&[], &[]).unwrap().is_empty());
        for host in ["", " ", "forge example.test"] {
            let error = egress_destinations(&[], &[host.into()])
                .unwrap_err()
                .to_string();
            assert!(error.contains("egress host must be a DNS name"), "{error}");
        }
        assert_eq!(dns_address("10.1.2.3").unwrap(), Ipv4Addr::new(10, 1, 2, 3));
        assert!(dns_address("0.1.2.3").is_err());
        assert!(dns_address("223.255.255.255").is_ok());
        assert!(dns_address("224.0.0.1").is_err());
    }

    #[test]
    fn a_loopback_origin_is_accepted_only_under_test_and_only_without_a_path() {
        let api = RunnerApi::new(
            "http://127.0.0.1:9/",
            "example/sample",
            "synthetic-operator-token".into(),
        )
        .expect("loopback test origin");
        assert!(api
            .endpoint
            .starts_with("http://127.0.0.1:9/api/v1/repos/example/sample"));
        for origin in [
            "http://forge.example.test/",
            "https://forge.example.test/runners",
            "https://user:secret@forge.example.test/",
            "https://forge.example.test/?queued=1",
            "https://forge.example.test/#fragment",
        ] {
            let error = RunnerApi::new(origin, "example/sample", "synthetic".into())
                .err()
                .expect("expected error")
                .to_string();
            assert!(error.contains("HTTPS origin"), "{origin}: {error}");
        }
    }

    #[test]
    fn a_runner_namespace_is_dedicated_and_a_job_name_is_one_uuid() {
        assert!(validate_namespace("gke", "runners").is_ok());
        for (context, namespace, text) in [
            ("", "runners", "Kubernetes context is required"),
            ("  ", "runners", "Kubernetes context is required"),
            ("gke", "", "dedicated runner namespace"),
            ("gke", "navigator", "dedicated runner namespace"),
            ("gke", "kube-system", "dedicated runner namespace"),
        ] {
            let error = validate_namespace(context, namespace)
                .unwrap_err()
                .to_string();
            assert!(error.contains(text), "{context}/{namespace}: {error}");
        }

        let id = uuid::Uuid::now_v7();
        let name = format!("forgejo-job-{}", id.simple());
        assert!(is_runner_job_name(&name));
        assert!(!is_runner_job_name("forgejo-job-"));
        assert!(!is_runner_job_name(&format!(
            "forgejo-job-{}",
            "g".repeat(32)
        )));
        assert!(!is_runner_job_name(&format!("{name}-extra")));
    }

    #[tokio::test]
    #[allow(clippy::too_many_lines)]
    async fn registration_rejects_an_incomplete_body_and_status_is_active_or_gone() {
        let refused = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403))
            .expect(1)
            .mount(&refused)
            .await;
        let error = test_api(&refused)
            .register("proof")
            .await
            .err()
            .expect("expected error")
            .to_string();
        assert!(error.contains("registration refused (403"), "{error}");

        for body in [
            json!({"id": 0, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b", "token": "synthetic-runner-token"}),
            json!({"id": 7, "uuid": "00000000-0000-0000-0000-000000000000", "token": "synthetic-runner-token"}),
            json!({"id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b", "token": "  "}),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .respond_with(ResponseTemplate::new(201).set_body_json(body))
                .expect(1)
                .mount(&server)
                .await;
            let error = test_api(&server)
                .register("proof")
                .await
                .err()
                .expect("expected error")
                .to_string();
            assert!(error.contains("incomplete runner registration"), "{error}");
        }

        let unread = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b", "token": "synthetic-runner-token"
            })))
            .expect(1)
            .mount(&unread)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&unread)
            .await;
        Mock::given(method("DELETE"))
            .respond_with(ResponseTemplate::new(204))
            .expect(1)
            .mount(&unread)
            .await;
        let error = test_api(&unread)
            .register("proof")
            .await
            .err()
            .expect("expected error")
            .to_string();
        assert!(error.contains("cannot be read back"), "{error}");

        let busy = MockServer::start().await;
        let endpoint = "/api/v1/repos/example/sample/actions/runners/7";
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(404))
            .up_to_n_times(1)
            .with_priority(1)
            .mount(&busy)
            .await;
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
                "owner_id": 0, "repo_id": 3, "ephemeral": true, "status": "active"
            })))
            .up_to_n_times(1)
            .with_priority(2)
            .mount(&busy)
            .await;
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
                "owner_id": 0, "repo_id": 3, "ephemeral": true, "status": "offline"
            })))
            .up_to_n_times(1)
            .with_priority(3)
            .mount(&busy)
            .await;
        Mock::given(method("GET"))
            .and(path(endpoint))
            .respond_with(ResponseTemplate::new(500))
            .with_priority(4)
            .mount(&busy)
            .await;
        let api = test_api(&busy);
        assert_eq!(api.busy(7).await.unwrap(), None);
        assert_eq!(api.busy(7).await.unwrap(), Some(true));
        assert_eq!(api.busy(7).await.unwrap(), Some(false));
        let error = api.busy(7).await.unwrap_err().to_string();
        assert!(
            error.contains("runner status cannot be read (500"),
            "{error}"
        );
    }

    enum JobRead {
        Missing,
        Error(&'static str),
        Object(Value),
    }

    struct RecordingCluster {
        jobs: std::sync::Mutex<std::collections::VecDeque<JobRead>>,
        creates: std::sync::Mutex<Vec<Value>>,
        fail_create: bool,
        unsuspended: std::sync::Mutex<Vec<String>>,
        deleted: std::sync::Mutex<Vec<String>>,
        namespace_object: Value,
        policies: Value,
    }

    impl RecordingCluster {
        fn with_jobs(jobs: Vec<JobRead>) -> Self {
            Self {
                jobs: std::sync::Mutex::new(jobs.into()),
                creates: std::sync::Mutex::new(Vec::new()),
                fail_create: false,
                unsuspended: std::sync::Mutex::new(Vec::new()),
                deleted: std::sync::Mutex::new(Vec::new()),
                namespace_object: json!({}),
                policies: json!({"items": []}),
            }
        }
    }

    impl Cluster for RecordingCluster {
        fn namespace(&self) -> &'static str {
            "runners"
        }
        fn create(&self, object: &Value) -> Result<()> {
            if self.fail_create {
                anyhow::bail!("create refused");
            }
            self.creates.lock().expect("creates").push(object.clone());
            Ok(())
        }
        fn job(&self, _name: &str) -> Result<Option<Value>> {
            match self.jobs.lock().expect("jobs").pop_front() {
                Some(JobRead::Missing) | None => Ok(None),
                Some(JobRead::Error(message)) => anyhow::bail!("{message}"),
                Some(JobRead::Object(value)) => Ok(Some(value)),
            }
        }
        fn unsuspend(&self, name: &str) -> Result<()> {
            self.unsuspended
                .lock()
                .expect("unsuspend")
                .push(name.to_owned());
            Ok(())
        }
        fn delete_job(&self, name: &str) -> Result<()> {
            self.deleted.lock().expect("deleted").push(name.to_owned());
            Ok(())
        }
        fn runner_namespace(&self) -> Result<Value> {
            Ok(self.namespace_object.clone())
        }
        fn network_policies(&self) -> Result<Value> {
            Ok(self.policies.clone())
        }
        fn runner_jobs(&self) -> Result<Vec<Value>> {
            Ok(Vec::new())
        }
    }

    fn registration() -> Registration {
        serde_json::from_value(json!({
            "id": 7,
            "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
            "token": "synthetic-runner-token"
        }))
        .expect("registration")
    }

    fn observed(uid: &str, succeeded: u64, failed: u64) -> JobRead {
        JobRead::Object(json!({
            "metadata": {"uid": uid},
            "status": {"succeeded": succeeded, "failed": failed}
        }))
    }

    #[test]
    #[allow(clippy::too_many_lines)]
    fn one_job_starts_only_after_its_identity_and_stops_on_failure_or_silence() {
        let registration = registration();
        let dns = Ipv4Addr::new(169, 254, 20, 10);
        let ips = [Ipv4Addr::new(8, 8, 8, 8)];
        let name = format!("forgejo-job-{}", uuid::Uuid::now_v7().simple());

        let mut refused = RecordingCluster::with_jobs(vec![]);
        refused.fail_create = true;
        let error = execute(
            &refused,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("create refused"), "{error}");

        let unread = RecordingCluster::with_jobs(vec![JobRead::Missing]);
        let error = execute(
            &unread,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("cannot be read back"), "{error}");

        let no_uid =
            RecordingCluster::with_jobs(vec![JobRead::Object(json!({"metadata": {"uid": ""}}))]);
        let error = execute(
            &no_uid,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("no UID"), "{error}");

        let started =
            RecordingCluster::with_jobs(vec![observed("uid-1", 0, 0), observed("uid-1", 1, 0)]);
        execute(
            &started,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .expect("succeeded job");
        assert_eq!(
            started.unsuspended.lock().expect("unsuspend").clone(),
            vec![name.clone()]
        );
        let created = started.creates.lock().expect("creates").clone();
        assert_eq!(created.len(), 4);
        let config = created
            .iter()
            .find(|object| object["kind"] == "Secret")
            .expect("secret")["stringData"]["config.yml"]
            .as_str()
            .expect("config");
        assert!(
            config.contains("\"level\":\"info\"") || config.contains("level: info"),
            "{config}"
        );
        assert!(config.contains("synthetic-runner-token"), "{config}");
        assert!(!config.contains("debug"), "{config}");

        let failed =
            RecordingCluster::with_jobs(vec![observed("uid-1", 0, 0), observed("uid-1", 0, 1)]);
        let error = execute(
            &failed,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("one-job runner failed"), "{error}");

        let gone = RecordingCluster::with_jobs(vec![observed("uid-1", 0, 0), JobRead::Missing]);
        let error = execute(
            &gone,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("disappeared"), "{error}");

        let polling = RecordingCluster::with_jobs(vec![
            observed("uid-1", 0, 0),
            JobRead::Error("api blip"),
            observed("uid-1", 1, 0),
        ]);
        execute(
            &polling,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .expect("a single read failure is retried");

        let dark = RecordingCluster::with_jobs(vec![
            observed("uid-1", 0, 0),
            JobRead::Error("api blip"),
            JobRead::Error("api blip"),
            JobRead::Error("api blip"),
        ]);
        let error = execute(
            &dark,
            &name,
            "example/sample",
            "https://forge.example.test/",
            &ips,
            dns,
            &registration,
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("three consecutive failures"), "{error}");
    }

    #[test]
    fn isolation_refuses_a_policy_that_matches_more_than_one_other_job() {
        let namespace = json!({"metadata": {"labels": {
            "navigator.neonlaw.org/runner-network-policy": "enforced",
            "pod-security.kubernetes.io/enforce": "restricted"
        }}});
        let current = format!("forgejo-job-{}", uuid::Uuid::now_v7().simple());
        let other = format!("forgejo-job-{}", uuid::Uuid::now_v7().simple());
        let mut cluster = RecordingCluster::with_jobs(vec![]);
        cluster.namespace_object = namespace.clone();
        cluster.policies = json!({"items": [{"spec": {"podSelector": {
            "matchLabels": {"navigator.neonlaw.org/runner-job": other},
            "matchExpressions": [{"key": "app", "operator": "Exists"}]
        }}}]});
        let error = require_isolated(&cluster, &current)
            .unwrap_err()
            .to_string();
        assert!(error.contains("broad NetworkPolicy"), "{error}");

        cluster.policies = json!({"items": [{"spec": {"podSelector": {
            "matchLabels": {"navigator.neonlaw.org/runner-job": other, "extra": "true"}
        }}}]});
        assert!(require_isolated(&cluster, &current).is_err());

        cluster.policies = json!({"items": []});
        require_isolated(&cluster, &current).expect("empty inventory is isolated");
    }

    #[test]
    fn cleanup_removes_the_registration_and_the_job_or_reports_both_failures() {
        let name = format!("forgejo-job-{}", uuid::Uuid::now_v7().simple());
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let cluster = RecordingCluster::with_jobs(vec![]);
        let server = runtime.block_on(MockServer::start());
        let error = cleanup(&cluster, &test_api(&server), &runtime, "not-a-job", 7)
            .unwrap_err()
            .to_string();
        assert!(error.contains("exact Job name"), "{error}");
        assert!(cleanup(&cluster, &test_api(&server), &runtime, &name, 0).is_err());

        runtime.block_on(async {
            Mock::given(method("DELETE"))
                .respond_with(ResponseTemplate::new(204))
                .up_to_n_times(1)
                .with_priority(1)
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .respond_with(ResponseTemplate::new(403))
                .with_priority(2)
                .mount(&server)
                .await;
        });
        cleanup(&cluster, &test_api(&server), &runtime, &name, 7).expect("removed");
        assert_eq!(
            cluster.deleted.lock().expect("deleted").clone(),
            vec![name.clone()]
        );
        let error = cleanup(&cluster, &test_api(&server), &runtime, &name, 7)
            .unwrap_err()
            .to_string();
        assert!(error.contains("remove runner registration"), "{error}");
        assert_eq!(cluster.deleted.lock().expect("deleted").len(), 2);
    }

    static PATH_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// The operator-host cluster speaks `kubectl` on the selected context and
    /// namespace: a fake `kubectl` on `PATH` records each call and answers
    /// the reads, then refuses everything once a `fail` marker exists.
    #[test]
    fn the_operator_cluster_drives_kubectl_in_its_namespace_and_reports_refusals() {
        use std::os::unix::fs::PermissionsExt as _;
        let _lock = PATH_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bin = tempfile::tempdir().unwrap();
        let d = bin.path().display();
        let script = bin.path().join("kubectl");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nd='{d}'\necho \"$*\" >> \"$d/log\"\nshift 4\n\
                 if [ -f \"$d/fail\" ]; then echo denied >&2; exit 1; fi\n\
                 case \"$1 $2\" in\n\
                 'create -f') cat > \"$d/created\" ;;\n\
                 'get job') if [ -f \"$d/job.json\" ]; then cat \"$d/job.json\"; fi ;;\n\
                 'get namespace') echo '{{\"metadata\":{{\"name\":\"example-runners\"}}}}' ;;\n\
                 'get networkpolicies') echo '{{\"items\":[]}}' ;;\n\
                 'get jobs') echo '{{\"items\":[{{\"metadata\":{{\"name\":\"forgejo-job-1\"}}}}]}}' ;;\n\
                 esac\nexit 0\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let previous = std::env::var_os("PATH");
        let inherited = previous
            .as_deref()
            .map(std::ffi::OsStr::to_string_lossy)
            .unwrap_or_default();
        std::env::set_var("PATH", format!("{d}:{inherited}"));

        let kube = Kube::selected("example-context", "example-runners");
        let cluster: &dyn Cluster = &kube;
        assert_eq!(cluster.namespace(), "example-runners");
        cluster.create(&json!({"kind": "Job"})).unwrap();
        assert!(cluster.job("forgejo-job-1").unwrap().is_none());
        std::fs::write(
            bin.path().join("job.json"),
            r#"{"status": {"succeeded": 1}}"#,
        )
        .unwrap();
        assert_eq!(
            cluster.job("forgejo-job-1").unwrap().unwrap()["status"]["succeeded"],
            1
        );
        cluster.unsuspend("forgejo-job-1").unwrap();
        cluster.delete_job("forgejo-job-1").unwrap();
        assert_eq!(
            cluster.runner_namespace().unwrap()["metadata"]["name"],
            "example-runners"
        );
        assert_eq!(cluster.network_policies().unwrap()["items"], json!([]));
        assert_eq!(cluster.runner_jobs().unwrap().len(), 1);

        std::fs::write(bin.path().join("fail"), "").unwrap();
        let refused = cluster.create(&json!({})).unwrap_err().to_string();
        assert!(refused.contains("resource creation failed"), "{refused}");
        assert!(!refused.contains("denied"), "{refused}");
        assert!(cluster.job("forgejo-job-1").is_err());

        match previous {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }
        assert_eq!(
            std::fs::read_to_string(bin.path().join("created")).unwrap(),
            r#"{"kind":"Job"}"#
        );
        let log = std::fs::read_to_string(bin.path().join("log")).unwrap();
        assert!(
            log.lines()
                .all(|line| line
                    .starts_with("--context example-context --namespace example-runners "))
        );
        assert!(
            log.contains("patch job forgejo-job-1 --type=merge"),
            "{log}"
        );
        assert!(
            log.contains("delete job forgejo-job-1 --ignore-not-found --wait=true"),
            "{log}"
        );
        assert!(
            log.contains("get jobs -l navigator.neonlaw.org/forgejo-runner=true -o json"),
            "{log}"
        );
    }

    fn runner_args() -> crate::ForgejoRunnerArgs {
        crate::ForgejoRunnerArgs {
            repository: "example/sample".into(),
            url: "https://forge.example.test/".into(),
            context: "gke".into(),
            runner_namespace: "runners".into(),
            egress_ip: vec!["8.8.8.8".into()],
            egress_host: Vec::new(),
            dns_ip: "169.254.20.10".into(),
            cleanup_registration: None,
            cleanup_job: None,
        }
    }

    /// One whole `runner-once` invocation on an operator host: the operator's
    /// credential comes from `git credential fill`, the cluster is `kubectl`
    /// on `PATH`, and the loopback Forgejo confirms then forgets registration 7.
    #[test]
    #[allow(clippy::too_many_lines)]
    fn one_invocation_registers_runs_and_removes_its_runner_and_recovery_cleans_up() {
        use std::os::unix::fs::PermissionsExt as _;
        let _lock = PATH_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let bin = tempfile::tempdir().unwrap();
        let d = bin.path().display().to_string();
        let kubectl = r#"#!/bin/sh
echo "$*" >> 'DIR/log'
shift 4
case "$1 $2" in
'create -f') cat > /dev/null ;;
'get job') if [ -f 'DIR/failed' ]; then echo '{"metadata":{"uid":"u-1"},"status":{"failed":1}}'; else echo '{"metadata":{"uid":"u-1"},"status":{"succeeded":1}}'; fi ;;
'get namespace') echo '{"metadata":{"labels":{"navigator.neonlaw.org/runner-network-policy":"enforced","pod-security.kubernetes.io/enforce":"restricted"}}}' ;;
'get networkpolicies') echo '{"items":[]}' ;;
esac
exit 0
"#;
        for (name, body) in [
            ("kubectl", kubectl.replace("DIR", &d)),
            (
                "git",
                "#!/bin/sh\ncat\necho password=example-value\n".to_owned(),
            ),
        ] {
            let path = bin.path().join(name);
            std::fs::write(&path, body).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let server_runtime = tokio::runtime::Runtime::new().unwrap();
        let server = server_runtime.block_on(async {
            let server = MockServer::start().await;
            let endpoint = "/api/v1/repos/example/sample/actions/runners";
            Mock::given(method("POST"))
                .and(path(endpoint))
                .respond_with(ResponseTemplate::new(201).set_body_json(json!({
                    "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b", "token": "synthetic-runner-token"
                })))
                .mount(&server)
                .await;
            // Each invocation reads its registration back once; the third
            // read is the completed runner, already gone.
            let reads = std::sync::atomic::AtomicUsize::new(0);
            Mock::given(method("GET"))
                .and(path(format!("{endpoint}/7")))
                .respond_with(move |_: &wiremock::Request| {
                    if reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < 2 {
                        ResponseTemplate::new(200).set_body_json(json!({
                            "id": 7, "uuid": "d012e532-c826-4e1d-adb8-58207c520f1b",
                            "owner_id": 0, "repo_id": 3, "ephemeral": true
                        }))
                    } else {
                        ResponseTemplate::new(404)
                    }
                })
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path(format!("{endpoint}/7")))
                .respond_with(ResponseTemplate::new(204))
                .mount(&server)
                .await;
            server
        });
        let previous = std::env::var_os("PATH");
        std::env::set_var("PATH", format!("{d}:/bin:/usr/bin"));
        let mut options = runner_args();
        options.url = format!("{}/", server.uri());

        std::fs::write(bin.path().join("failed"), "").unwrap();
        let failed = run(&options);
        std::fs::remove_file(bin.path().join("failed")).unwrap();
        let completed = run(&options);
        options.cleanup_registration = Some(7);
        options.cleanup_job = Some(format!("forgejo-job-{}", uuid::Uuid::new_v4().simple()));
        let recovered = run(&options);
        match previous {
            Some(path) => std::env::set_var("PATH", path),
            None => std::env::remove_var("PATH"),
        }

        let failed = failed.unwrap_err().to_string();
        assert!(failed.contains("one-job runner failed"), "{failed}");
        completed.expect("a succeeded Job whose registration is gone");
        recovered.expect("explicit recovery removes the named pair");
        let requests = server_runtime
            .block_on(server.received_requests())
            .unwrap_or_default();
        let count = |verb: &str| {
            requests
                .iter()
                .filter(|request| request.method == verb)
                .count()
        };
        assert_eq!((count("POST"), count("GET"), count("DELETE")), (2, 3, 3));
        let log = std::fs::read_to_string(bin.path().join("log")).unwrap();
        assert!(
            log.lines()
                .all(|line| line.starts_with("--context gke --namespace runners ")),
            "{log}"
        );
        assert_eq!(log.matches(" create -f -").count(), 8, "{log}");
        assert_eq!(log.matches(" patch job forgejo-job-").count(), 2, "{log}");
        assert_eq!(log.matches(" delete job forgejo-job-").count(), 3, "{log}");
        drop(server);
        drop(server_runtime);
    }

    #[test]
    fn run_stops_before_the_cluster_when_the_invocation_is_not_explicit() {
        let mut options = runner_args();
        options.context = " ".into();
        let error = run(&options).unwrap_err().to_string();
        assert!(error.contains("Kubernetes context is required"), "{error}");

        options = runner_args();
        options.egress_ip = vec!["10.0.0.1".into()];
        let error = run(&options).unwrap_err().to_string();
        assert!(error.contains("public IPv4"), "{error}");

        options = runner_args();
        options.dns_ip = "127.0.0.1".into();
        let error = run(&options).unwrap_err().to_string();
        assert!(error.contains("cluster DNS"), "{error}");
    }

    /// Egress opens to each public address once; one private answer, or none
    /// over IPv4, refuses the host.
    #[test]
    fn egress_takes_each_public_answer_once_and_refuses_a_private_one() {
        let answers = |ips: &[&str]| {
            let resolved: Vec<std::net::SocketAddr> = ips
                .iter()
                .map(|ip| std::net::SocketAddr::new(ip.parse().unwrap(), 443))
                .collect();
            public_answers("sample.example.test", &mut resolved.into_iter())
        };
        assert_eq!(
            answers(&["8.8.8.8", "2001:db8::1", "8.8.4.4", "8.8.8.8"]).unwrap(),
            [Ipv4Addr::new(8, 8, 8, 8), Ipv4Addr::new(8, 8, 4, 4)]
        );
        for refused in [&["8.8.8.8", "10.0.0.1"][..], &["2001:db8::1"], &[]] {
            assert!(answers(refused).is_err());
        }
    }
}
