//! The runner controller's Kubernetes client: the in-cluster API with the
//! pod's own service-account token, limited to the one runner namespace.
//!
//! The CLI image is a static binary with no `kubectl`, so the controller
//! speaks the REST API directly. Its Role (`k8s/forgejo/runner-controller/`)
//! grants Jobs, Secrets, `ServiceAccounts`, `NetworkPolicies` and pod logs in the
//! runner namespace only; nothing here can reach another namespace.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use reqwest::{Method, StatusCode};
use serde_json::Value;

use super::runner::{Cluster, RunnerFleet, RUNNER_JOB_LABEL};

const SERVICE_ACCOUNT: &str = "/var/run/secrets/kubernetes.io/serviceaccount";

pub(in crate::devx) struct InCluster {
    client: reqwest::Client,
    base: String,
    token: String,
    namespace: String,
    runtime: tokio::runtime::Runtime,
}

/// The cluster this process runs in, under its own pod identity.
pub(in crate::devx) fn pod_cluster(namespace: &str) -> Result<Arc<dyn RunnerFleet>> {
    mounted_cluster(namespace, Path::new(SERVICE_ACCOUNT), &crate::process_env)
}

/// The cluster `env` names, under the service-account token and CA in `mount`.
fn mounted_cluster(
    namespace: &str,
    mount: &Path,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Arc<dyn RunnerFleet>> {
    let cluster = InCluster::from_mount(namespace, mount, env)?;
    Ok(Arc::new(cluster))
}

impl InCluster {
    fn from_mount(
        namespace: &str,
        mount: &Path,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> Result<Self> {
        let host = env("KUBERNETES_SERVICE_HOST")
            .context("KUBERNETES_SERVICE_HOST is unset; run in-cluster or pass --context")?;
        let port = env("KUBERNETES_SERVICE_PORT").unwrap_or_else(|| "443".into());
        let token = std::fs::read_to_string(mount.join("token"))
            .context("read the service-account token")?;
        let ca = std::fs::read(mount.join("ca.crt")).context("read the cluster CA")?;
        let host = if host.contains(':') {
            format!("[{host}]")
        } else {
            host
        };
        Self::new(
            &format!("https://{host}:{port}"),
            token.trim().to_owned(),
            namespace,
            Some(reqwest::Certificate::from_pem(&ca)?),
        )
    }

    fn new(
        base: &str,
        token: String,
        namespace: &str,
        ca: Option<reqwest::Certificate>,
    ) -> Result<Self> {
        let mut builder = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none());
        if let Some(ca) = ca {
            builder = builder.add_root_certificate(ca);
        }
        Ok(Self {
            client: builder.build()?,
            base: base.trim_end_matches('/').to_owned(),
            token,
            namespace: namespace.to_owned(),
            runtime: tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .enable_all()
                .build()?,
        })
    }

    fn namespaced(&self, group: &str, resource: &str) -> String {
        format!(
            "{}/{group}/namespaces/{}/{resource}",
            self.base, self.namespace
        )
    }

    fn send(
        &self,
        method: Method,
        url: &str,
        body: Option<(&str, Vec<u8>)>,
    ) -> Result<(StatusCode, String)> {
        self.runtime.block_on(async {
            let mut request = self.client.request(method, url).bearer_auth(&self.token);
            if let Some((content_type, bytes)) = body {
                request = request
                    .header(reqwest::header::CONTENT_TYPE, content_type)
                    .body(bytes);
            }
            let response = request.send().await.context("reach the Kubernetes API")?;
            let status = response.status();
            Ok((status, response.text().await.unwrap_or_default()))
        })
    }

    fn get_json(&self, url: &str) -> Result<Option<Value>> {
        let (status, body) = self.send(Method::GET, url, None)?;
        if status == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        ensure!(
            status.is_success(),
            "Kubernetes API read refused ({status})"
        );
        Ok(Some(serde_json::from_str(&body)?))
    }

    /// The collection URL for one object this controller may create.
    fn collection(&self, object: &Value) -> Result<String> {
        Ok(match object["kind"].as_str().unwrap_or_default() {
            "Job" => self.namespaced("apis/batch/v1", "jobs"),
            "Secret" => self.namespaced("api/v1", "secrets"),
            "ServiceAccount" => self.namespaced("api/v1", "serviceaccounts"),
            "NetworkPolicy" => self.namespaced("apis/networking.k8s.io/v1", "networkpolicies"),
            other => bail!("the runner controller does not create {other}"),
        })
    }
}

impl Cluster for InCluster {
    fn namespace(&self) -> &str {
        &self.namespace
    }

    fn create(&self, object: &Value) -> Result<()> {
        ensure!(
            object["metadata"]["namespace"].as_str() == Some(self.namespace.as_str()),
            "a runner object must live in the runner namespace"
        );
        let url = self.collection(object)?;
        let (status, _) = self.send(
            Method::POST,
            &url,
            Some(("application/json", serde_json::to_vec(object)?)),
        )?;
        ensure!(
            status == StatusCode::CREATED,
            "Kubernetes resource creation failed ({status}); inspect the controller Role"
        );
        Ok(())
    }

    fn job(&self, name: &str) -> Result<Option<Value>> {
        self.get_json(&format!(
            "{}/{name}",
            self.namespaced("apis/batch/v1", "jobs")
        ))
    }

    fn unsuspend(&self, name: &str) -> Result<()> {
        let (status, _) = self.send(
            Method::PATCH,
            &format!("{}/{name}", self.namespaced("apis/batch/v1", "jobs")),
            Some((
                "application/merge-patch+json",
                br#"{"spec":{"suspend":false}}"#.to_vec(),
            )),
        )?;
        ensure!(
            status.is_success(),
            "starting the runner Job was refused ({status})"
        );
        Ok(())
    }

    fn delete_job(&self, name: &str) -> Result<()> {
        let (status, _) = self.send(
            Method::DELETE,
            &format!("{}/{name}", self.namespaced("apis/batch/v1", "jobs")),
            Some((
                "application/json",
                br#"{"propagationPolicy":"Foreground"}"#.to_vec(),
            )),
        )?;
        ensure!(
            status.is_success() || status == StatusCode::NOT_FOUND,
            "deleting the runner Job was refused ({status})"
        );
        Ok(())
    }

    fn runner_namespace(&self) -> Result<Value> {
        self.get_json(&format!(
            "{}/api/v1/namespaces/{}",
            self.base, self.namespace
        ))?
        .context("the runner namespace does not exist")
    }

    fn network_policies(&self) -> Result<Value> {
        self.get_json(&self.namespaced("apis/networking.k8s.io/v1", "networkpolicies"))?
            .context("NetworkPolicy inventory is unavailable")
    }
}

impl RunnerFleet for InCluster {
    fn runner_jobs(&self) -> Result<Vec<Value>> {
        let listed = self
            .get_json(&format!(
                "{}?labelSelector={RUNNER_JOB_LABEL}%3Dtrue",
                self.namespaced("apis/batch/v1", "jobs")
            ))?
            .context("runner Job inventory is unavailable")?;
        Ok(listed["items"].as_array().cloned().unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use wiremock::matchers::{body_json, header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A throwaway self-signed certificate for `example.test`; its key was discarded.
    const SAMPLE_CA: &str = "-----BEGIN CERTIFICATE-----\n\
        MIICEzCCAboCCQCYyheMrbhCwjAKBggqhkjOPQQDAjAXMRUwEwYDVQQDDAxleGFt\n\
        cGxlLnRlc3QwIBcNMjYxMjIzMTUzNTI5WhgPMjEyNjExMjkxNTM1MjlaMBcxFTAT\n\
        BgNVBAMMDGV4YW1wbGUudGVzdDCCAUswggEDBgcqhkjOPQIBMIH3AgEBMCwGByqG\n\
        SM49AQECIQD/////AAAAAQAAAAAAAAAAAAAAAP///////////////zBbBCD/////\n\
        AAAAAQAAAAAAAAAAAAAAAP///////////////AQgWsY12Ko6k+ez671VdpiGvGUd\n\
        BrDMU7D2O848PifSYEsDFQDEnTYIhucEk2pmeOETnSa3gZ9+kARBBGsX0fLhLEJH\n\
        +Lzm5WOkQPJ3A32BLeszoPShOUXYmMKWT+NC4v4af5uO5+tKfA+eFivOM1drMV7O\n\
        y7ZAaDe/UfUCIQD/////AAAAAP//////////vOb6racXnoTzucrC/GMlUQIBAQNC\n\
        AASNrP+/cVS9CiwH+rALoQf7te1R2wGDbxLWWAcX9RsiU2VcCq1PIGpTDNIXKoEW\n\
        L2f46gnQMdpHnJfo4tmM0m5gMAoGCCqGSM49BAMCA0cAMEQCIH8YLND5GziB5z4+\n\
        twMIj8YrQxGzeDA+AxFvAJy2L9ciAiAuxnATii4YBDAKK1H2IWjVaa2hbanrniWK\n\
        /PwZ48ELTA==\n\
        -----END CERTIFICATE-----\n";

    fn cluster(server: &MockServer) -> InCluster {
        InCluster::new(&server.uri(), "sa-token".into(), "runners", None).unwrap()
    }

    #[test]
    fn only_runner_objects_in_the_runner_namespace_are_created() {
        // Every refusal happens before a request, so no server is needed.
        let api = InCluster::new("http://127.0.0.1:9", "sa-token".into(), "runners", None).unwrap();
        for object in [
            json!({"kind": "Job", "metadata": {"namespace": "navigator"}}),
            json!({"kind": "Role", "metadata": {"namespace": "runners"}}),
            json!({"kind": "Pod", "metadata": {"namespace": "runners"}}),
        ] {
            assert!(api.create(&object).is_err(), "{object}");
        }
    }

    #[test]
    fn jobs_are_created_started_and_listed_through_the_namespaced_api() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/apis/batch/v1/namespaces/runners/jobs"))
                .and(header("authorization", "Bearer sa-token"))
                .respond_with(ResponseTemplate::new(201))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("PATCH"))
                .and(path("/apis/batch/v1/namespaces/runners/jobs/forgejo-job-x"))
                .and(header("content-type", "application/merge-patch+json"))
                .and(body_json(json!({"spec": {"suspend": false}})))
                .respond_with(ResponseTemplate::new(200))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/apis/batch/v1/namespaces/runners/jobs"))
                .and(query_param(
                    "labelSelector",
                    "navigator.neonlaw.org/forgejo-runner=true",
                ))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"items": [{"metadata": {"name": "forgejo-job-x"}}]})),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path("/apis/batch/v1/namespaces/runners/jobs/missing"))
                .respond_with(ResponseTemplate::new(404))
                .mount(&server)
                .await;
            server
        });
        let api = cluster(&server);
        api.create(&json!({"kind": "Job", "metadata": {"namespace": "runners"}}))
            .unwrap();
        api.unsuspend("forgejo-job-x").unwrap();
        assert_eq!(api.runner_jobs().unwrap().len(), 1);
        assert!(api.job("missing").unwrap().is_none());
        drop(runtime);
    }

    #[test]
    fn identities_policies_and_deletes_stay_in_the_runner_namespace() {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(async {
            let server = MockServer::start().await;
            for collection in [
                "/api/v1/namespaces/runners/secrets",
                "/api/v1/namespaces/runners/serviceaccounts",
                "/apis/networking.k8s.io/v1/namespaces/runners/networkpolicies",
            ] {
                Mock::given(method("POST"))
                    .and(path(collection))
                    .respond_with(ResponseTemplate::new(201))
                    .expect(1)
                    .mount(&server)
                    .await;
            }
            Mock::given(method("GET"))
                .and(path("/api/v1/namespaces/runners"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_json(json!({"metadata": {"name": "runners"}})),
                )
                .mount(&server)
                .await;
            Mock::given(method("GET"))
                .and(path(
                    "/apis/networking.k8s.io/v1/namespaces/runners/networkpolicies",
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({"items": []})))
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path("/apis/batch/v1/namespaces/runners/jobs/forgejo-job-x"))
                .respond_with(ResponseTemplate::new(404))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("DELETE"))
                .and(path("/apis/batch/v1/namespaces/runners/jobs/forgejo-job-y"))
                .respond_with(ResponseTemplate::new(403))
                .mount(&server)
                .await;
            server
        });
        let api = cluster(&server);
        assert_eq!(api.namespace(), "runners");
        for kind in ["Secret", "ServiceAccount", "NetworkPolicy"] {
            api.create(&json!({"kind": kind, "metadata": {"namespace": "runners"}}))
                .unwrap();
        }
        assert_eq!(
            api.runner_namespace().unwrap()["metadata"]["name"],
            "runners"
        );
        assert_eq!(api.network_policies().unwrap(), json!({"items": []}));
        api.delete_job("forgejo-job-x").unwrap();
        assert!(api.delete_job("forgejo-job-y").is_err());
        drop(runtime);
    }

    #[test]
    fn the_pod_identity_is_required_outside_a_cluster() {
        let keys = ["KUBERNETES_SERVICE_HOST", "KUBERNETES_SERVICE_PORT"];
        let previous = crate::test_env::RestoreEnv::of(keys);
        std::env::remove_var(keys[0]);
        let outside = pod_cluster("runners").err().map(|e| e.to_string());
        std::env::set_var(keys[0], "127.0.0.1");
        std::env::set_var(keys[1], "1");
        let unmounted = pod_cluster("runners").err().map(|e| e.to_string());
        drop(previous);
        assert!(outside.is_some_and(|message| message.contains("pass --context")));
        assert_eq!(unmounted.as_deref(), Some("read the service-account token"));
    }

    /// A write the API server never answered is an error, not a started or
    /// deleted Job.
    #[test]
    fn a_write_that_reaches_no_api_server_fails() {
        let api = InCluster::new("http://127.0.0.1:9", "sa-token".into(), "runners", None).unwrap();
        let job = json!({"kind": "Job", "metadata": {"namespace": "runners"}});
        for outcome in [
            api.create(&job),
            api.unsuspend("forgejo-job-x"),
            api.delete_job("forgejo-job-x"),
        ] {
            assert_eq!(outcome.unwrap_err().to_string(), "reach the Kubernetes API");
        }
    }

    /// The mounted identity is trimmed, the cluster CA is required and must
    /// parse, and an IPv6 API address is bracketed.
    #[test]
    fn a_mounted_pod_identity_needs_a_readable_cluster_ca() {
        let mount = tempfile::tempdir().unwrap();
        let build = |host: &'static str| {
            InCluster::from_mount("runners", mount.path(), &move |key| {
                (key == "KUBERNETES_SERVICE_HOST").then(|| host.to_owned())
            })
        };
        std::fs::write(mount.path().join("token"), "sa-token\n").unwrap();
        let missing = build("127.0.0.1").err().map(|e| e.to_string());
        assert_eq!(missing.as_deref(), Some("read the cluster CA"));
        std::fs::write(
            mount.path().join("ca.crt"),
            "-----BEGIN CERTIFICATE-----\n!\n-----END CERTIFICATE-----\n",
        )
        .unwrap();
        assert!(build("127.0.0.1").is_err());

        std::fs::write(mount.path().join("ca.crt"), SAMPLE_CA).unwrap();
        for (host, base) in [
            ("127.0.0.1", "https://127.0.0.1:443"),
            ("::1", "https://[::1]:443"),
        ] {
            let api = build(host).unwrap();
            assert_eq!(api.base, base);
            assert_eq!(api.token, "sa-token");
            assert_eq!(api.namespace(), "runners");
        }
        let env = |key: &str| (key == "KUBERNETES_SERVICE_HOST").then(|| "127.0.0.1".to_owned());
        let fleet = mounted_cluster("runners", mount.path(), &env).unwrap();
        assert_eq!(fleet.namespace(), "runners");
    }
}
