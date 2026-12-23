//! Write one deployment's key material into that deployment's own Secret
//! Manager, which the Secret Manager CSI driver then projects into the pod.
//!
//! This is the second half of the chain the repository's `deployments/` tree
//! starts:
//!
//! ```text
//! repo (SOPS) -> ops secrets apply -> Secret Manager -> CSI -> Secret -> pod
//! ```
//!
//! ## Why the value never reaches a log line
//!
//! A payload rides in a JSON request body and nowhere else: not in `argv` (no
//! `gcloud secrets versions add --data-file=-` shell-out), not in an error
//! message (the operation strings below name the secret, never its value), and
//! not in [`super::client::Mode::DryRun`]'s recorder, which serializes the
//! body it was handed. The dry-run of `ops secrets apply` therefore stops
//! before it decrypts rather than routing a real payload through a recording
//! client — see [`super::super::deployments::apply`].
//!
//! ## Idempotency
//!
//! [`ensure_secret`] POSTs unconditionally and treats HTTP 409 Conflict as
//! success, the same convention every other `ensure_*` in this pipeline
//! follows. [`add_version`] converges on a value: when `versions/latest`
//! already holds it nothing is written, and when it adds a version it destroys
//! every live version older than the newest [`RETAINED_VERSIONS`]. Secret
//! Manager bills each enabled or disabled version every month, and a deploy
//! that re-applied every object added one per object per release.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::json;

use super::artifact_registry::EnsureOutcome;
use super::client::{GcpClient, GcpService};
use super::error::{SetupError, SetupResult};

/// Create `secret_id` in `project_id` if it is not already there.
///
/// Automatic replication: the projected Secret is read by workloads in one
/// region, but a user-managed replication policy would pin the secret to a
/// region list this command has no opinion about.
pub async fn ensure_secret(
    client: &GcpClient,
    project_id: &str,
    secret_id: &str,
) -> SetupResult<EnsureOutcome> {
    let response = client
        .post_json(
            GcpService::SecretManager,
            &format!("/v1/projects/{project_id}/secrets?secretId={secret_id}"),
            &json!({ "replication": { "automatic": {} } }),
        )
        .await?;

    match response.status_u16() {
        200..=299 => Ok(EnsureOutcome::Created),
        409 => Ok(EnsureOutcome::AlreadyExists),
        status => Err(SetupError::BadStatus {
            operation: format!("create secret {secret_id} in {project_id}"),
            status,
            body: response.into_text(),
        }),
    }
}

/// Live versions kept after a write: the new `versions/latest` and the one it
/// replaced, so a rollback can still pin the previous value.
pub const RETAINED_VERSIONS: usize = 2;

/// Make `value` `versions/latest` of `secret_id`: skip the write when latest
/// already holds it, otherwise add it and destroy the live versions older than
/// the newest [`RETAINED_VERSIONS`].
///
/// `value` is base64-encoded into the request body because that is the wire
/// format `SecretPayload.data` requires; it is not a confidentiality measure.
pub async fn add_version(
    client: &GcpClient,
    project_id: &str,
    secret_id: &str,
    value: &[u8],
) -> SetupResult<()> {
    if access_version(client, project_id, secret_id, "latest")
        .await?
        .is_some_and(|live| constant_time_eq(&live, value))
    {
        return Ok(());
    }
    let response = client
        .post_json(
            GcpService::SecretManager,
            &format!("/v1/projects/{project_id}/secrets/{secret_id}:addVersion"),
            &json!({ "payload": { "data": STANDARD.encode(value) } }),
        )
        .await?;

    let status = response.status_u16();
    if !(200..=299).contains(&status) {
        return Err(SetupError::BadStatus {
            // The secret is named; the value it carries is not. A non-2xx body
            // from Secret Manager describes the request, never echoes the payload.
            operation: format!("add a version of {secret_id} in {project_id}"),
            status,
            body: response.into_text(),
        });
    }
    prune_versions(client, project_id, secret_id).await
}

/// Destroy every enabled or disabled version of `secret_id` older than the
/// newest [`RETAINED_VERSIONS`]. Secret Manager lists versions newest first.
pub async fn prune_versions(
    client: &GcpClient,
    project_id: &str,
    secret_id: &str,
) -> SetupResult<()> {
    let base = format!("/v1/projects/{project_id}/secrets/{secret_id}/versions");
    let mut live = Vec::new();
    let mut page_token = String::new();
    loop {
        let token = if page_token.is_empty() {
            String::new()
        } else {
            format!("&pageToken={page_token}")
        };
        let url =
            format!("{base}?filter=state%3AENABLED%20OR%20state%3ADISABLED&pageSize=100{token}");
        let response = client.get(GcpService::SecretManager, &url).await?;
        let status = response.status_u16();
        if status == 404 {
            return Ok(());
        }
        if !(200..=299).contains(&status) {
            return Err(SetupError::BadStatus {
                operation: format!("list versions of {secret_id} in {project_id}"),
                status,
                body: response.into_text(),
            });
        }
        let body: serde_json::Value =
            serde_json::from_str(&response.into_text()).map_err(|source| SetupError::Json {
                what: "secret version list",
                source,
            })?;
        live.extend(
            body.get("versions")
                .and_then(serde_json::Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|version| version.get("name")?.as_str())
                .filter_map(|name| name.rsplit('/').next())
                .map(ToOwned::to_owned),
        );
        match body
            .get("nextPageToken")
            .and_then(serde_json::Value::as_str)
        {
            Some(token) if !token.is_empty() => token.clone_into(&mut page_token),
            _ => break,
        }
    }
    for version in live.iter().skip(RETAINED_VERSIONS) {
        let response = client
            .post_json(
                GcpService::SecretManager,
                &format!("{base}/{version}:destroy"),
                &json!({}),
            )
            .await?;
        let status = response.status_u16();
        if !(200..=299).contains(&status) {
            return Err(SetupError::BadStatus {
                operation: format!("destroy {secret_id}/versions/{version} in {project_id}"),
                status,
                body: response.into_text(),
            });
        }
    }
    Ok(())
}

/// Byte equality without an early return on the first differing byte.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The state of one secret version — `ENABLED`, `DISABLED`, or `DESTROYED` —
/// or `None` when neither the secret nor that version exists.
///
/// **Metadata only, never a payload.** `GET …/versions/{v}` returns the
/// version resource: its name, state, and timestamps. Reading the value needs
/// the separate `:access` call, which this module deliberately does not make —
/// the question a preflight asks is whether the CSI driver will find something
/// to mount, and that is answered by the state alone. Asking it with a payload
/// read would put every projected credential through this process for nothing.
///
/// `version` is whatever the `SecretProviderClass` pinned, normally `latest`.
/// Resolving the alias here rather than assuming it is what makes the check
/// true of the reference the driver will actually request.
pub async fn version_state(
    client: &GcpClient,
    project_id: &str,
    secret_id: &str,
    version: &str,
) -> SetupResult<Option<String>> {
    let response = client
        .get(
            GcpService::SecretManager,
            &format!("/v1/projects/{project_id}/secrets/{secret_id}/versions/{version}"),
        )
        .await?;

    let status = response.status_u16();
    if status == 404 {
        return Ok(None);
    }
    if !(200..=299).contains(&status) {
        return Err(SetupError::BadStatus {
            operation: format!("read the state of {secret_id}/versions/{version} in {project_id}"),
            status,
            body: response.into_text(),
        });
    }
    let body: serde_json::Value =
        serde_json::from_str(&response.into_text()).map_err(|source| SetupError::Json {
            what: "secret version",
            source,
        })?;
    Ok(body
        .get("state")
        .and_then(serde_json::Value::as_str)
        .map(ToOwned::to_owned))
}

/// Read `secret_id`'s `version` payload — the one call in this module that
/// touches a value rather than metadata.
///
/// `ops secrets apply --check` compares credential values with decrypted SOPS
/// by constant-time equality. Cloud-backed ships read only their dedicated
/// deployment configuration object, which contains coordinates and key names.
/// `ops call-script --project-id` holds the Twilio credentials in memory for
/// one run.
/// Credential values returned here must never be logged, printed, or included
/// in an error — only the comparison's `match`/`differs` verdict may leave this
/// process. A missing secret or version is `Ok(None)`, matching
/// [`version_state`]'s convention of treating "not there" as an answer, not a
/// transport failure.
pub async fn access_version(
    client: &GcpClient,
    project_id: &str,
    secret_id: &str,
    version: &str,
) -> SetupResult<Option<Vec<u8>>> {
    let response = client
        .get(
            GcpService::SecretManager,
            &format!("/v1/projects/{project_id}/secrets/{secret_id}/versions/{version}:access"),
        )
        .await?;

    let status = response.status_u16();
    if status == 404 {
        return Ok(None);
    }
    if !(200..=299).contains(&status) {
        return Err(SetupError::BadStatus {
            // Named, not valued: a non-2xx here is Secret Manager's error
            // object, which never echoes payload data back.
            operation: format!("access {secret_id}/versions/{version} in {project_id}"),
            status,
            body: response.into_text(),
        });
    }
    let body: serde_json::Value =
        serde_json::from_str(&response.into_text()).map_err(|source| SetupError::Json {
            what: "secret version payload",
            source,
        })?;
    let Some(data) = body
        .get("payload")
        .and_then(|payload| payload.get("data"))
        .and_then(serde_json::Value::as_str)
    else {
        return Ok(None);
    };
    let value = STANDARD
        .decode(data)
        .map_err(|_| SetupError::Malformed("secret version payload was not valid base64"))?;
    Ok(Some(value))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use wiremock::matchers::{body_json, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::super::client::StaticToken;
    use super::*;

    fn client(server: &MockServer) -> GcpClient {
        GcpClient::new(Arc::new(StaticToken("test-token".into())))
            .with_base_url(GcpService::SecretManager, server.uri())
    }

    #[tokio::test]
    async fn every_secret_manager_refusal_names_its_operation_and_status() {
        let server = MockServer::start().await;
        let base = "/v1/projects/example-test/secrets/SESSION_SECRET";
        Mock::given(method("POST"))
            .and(path("/v1/projects/example-test/secrets"))
            .respond_with(ResponseTemplate::new(403).set_body_string("denied"))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/versions")))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(format!("{base}/versions/latest")))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let client = client(&server);
        let refusal = |error: SetupError| match error {
            SetupError::BadStatus {
                operation, status, ..
            } => (operation, status),
            other => panic!("expected a status refusal, got {other}"),
        };
        assert_eq!(
            refusal(
                ensure_secret(&client, "example-test", "SESSION_SECRET")
                    .await
                    .unwrap_err()
            ),
            (
                "create secret SESSION_SECRET in example-test".to_owned(),
                403
            )
        );
        assert_eq!(
            refusal(
                prune_versions(&client, "example-test", "SESSION_SECRET")
                    .await
                    .unwrap_err()
            ),
            (
                "list versions of SESSION_SECRET in example-test".to_owned(),
                500
            )
        );
        assert_eq!(
            refusal(
                version_state(&client, "example-test", "SESSION_SECRET", "latest")
                    .await
                    .unwrap_err()
            )
            .1,
            503
        );
    }

    #[tokio::test]
    async fn pruning_follows_every_page_and_reports_a_refused_destroy() {
        let server = MockServer::start().await;
        let base = "/v1/projects/example-test/secrets/SESSION_SECRET/versions";
        let versions = |names: &[&str]| {
            serde_json::json!({
                "versions": names
                    .iter()
                    .map(|n| serde_json::json!({ "name": format!("projects/1/secrets/SESSION_SECRET/versions/{n}") }))
                    .collect::<Vec<_>>(),
            })
        };
        let mut first = versions(&["5", "4"]);
        first["nextPageToken"] = serde_json::json!("page-2");
        Mock::given(method("GET"))
            .and(path(base))
            .and(query_param("pageToken", "page-2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(versions(&["3"])))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(base))
            .respond_with(ResponseTemplate::new(200).set_body_json(first))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(format!("{base}/3:destroy")))
            .respond_with(ResponseTemplate::new(412))
            .expect(1)
            .mount(&server)
            .await;
        match prune_versions(&client(&server), "example-test", "SESSION_SECRET").await {
            Err(SetupError::BadStatus {
                operation, status, ..
            }) => {
                assert_eq!(
                    operation,
                    "destroy SESSION_SECRET/versions/3 in example-test"
                );
                assert_eq!(status, 412);
            }
            other => panic!("expected a refused destroy, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn creating_an_existing_secret_is_not_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/projects/example-test/secrets"))
            .and(query_param("secretId", "SESSION_SECRET"))
            .respond_with(ResponseTemplate::new(409).set_body_string("ALREADY_EXISTS"))
            .mount(&server)
            .await;

        let outcome = ensure_secret(&client(&server), "example-test", "SESSION_SECRET")
            .await
            .expect("409 converges");
        assert_eq!(outcome, EnsureOutcome::AlreadyExists);
    }

    #[tokio::test]
    async fn a_version_carries_the_value_base64_encoded_in_the_request_body() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(
                "/v1/projects/example-test/secrets/SESSION_SECRET:addVersion",
            ))
            .and(body_json(json!({
                "payload": { "data": STANDARD.encode(b"do-not-leak-this-value") }
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .mount(&server)
            .await;

        add_version(
            &client(&server),
            "example-test",
            "SESSION_SECRET",
            b"do-not-leak-this-value",
        )
        .await
        .expect("the version is added");
    }

    #[tokio::test]
    async fn an_unchanged_value_adds_no_version() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/v1/projects/example-test/secrets/SESSION_SECRET/versions/latest:access",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "payload": { "data": STANDARD.encode(b"same-value") },
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(0)
            .mount(&server)
            .await;

        add_version(
            &client(&server),
            "example-test",
            "SESSION_SECRET",
            b"same-value",
        )
        .await
        .expect("an unchanged value converges");
    }

    #[tokio::test]
    async fn a_new_version_destroys_live_versions_beyond_the_newest_two() {
        let server = MockServer::start().await;
        let versions = "/v1/projects/example-test/secrets/SESSION_SECRET/versions";
        Mock::given(method("GET"))
            .and(path(format!("{versions}/latest:access")))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "payload": { "data": STANDARD.encode(b"old-value") },
            })))
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path(
                "/v1/projects/example-test/secrets/SESSION_SECRET:addVersion",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(versions))
            .and(query_param("filter", "state:ENABLED OR state:DISABLED"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "versions": [
                    { "name": "projects/1/secrets/SESSION_SECRET/versions/4" },
                    { "name": "projects/1/secrets/SESSION_SECRET/versions/3" },
                    { "name": "projects/1/secrets/SESSION_SECRET/versions/2" },
                    { "name": "projects/1/secrets/SESSION_SECRET/versions/1" },
                ],
            })))
            .mount(&server)
            .await;
        for retired in ["1", "2"] {
            Mock::given(method("POST"))
                .and(path(format!("{versions}/{retired}:destroy")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
                .expect(1)
                .mount(&server)
                .await;
        }
        for kept in ["3", "4"] {
            Mock::given(method("POST"))
                .and(path(format!("{versions}/{kept}:destroy")))
                .respond_with(ResponseTemplate::new(200).set_body_json(json!({})))
                .expect(0)
                .mount(&server)
                .await;
        }

        add_version(
            &client(&server),
            "example-test",
            "SESSION_SECRET",
            b"new-value",
        )
        .await
        .expect("the version is added and older ones pruned");
    }

    #[tokio::test]
    async fn a_refused_version_names_the_secret_but_not_its_value() {
        // The failure path is where a value most easily escapes: the obvious
        // implementation interpolates what it was writing into the message.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(403).set_body_string("PERMISSION_DENIED"))
            .mount(&server)
            .await;

        let error = add_version(
            &client(&server),
            "example-test",
            "SESSION_SECRET",
            b"do-not-leak-this-value",
        )
        .await
        .expect_err("403 fails the write");

        let rendered = error.to_string();
        assert!(rendered.contains("SESSION_SECRET"));
        assert!(rendered.contains("403"));
        assert!(!rendered.contains("do-not-leak-this-value"));
        assert!(
            !rendered.contains(&STANDARD.encode(b"do-not-leak-this-value")),
            "not the encoded form either"
        );
    }

    #[tokio::test]
    async fn a_resolvable_version_reports_its_state_from_metadata_alone() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/v1/projects/example-test/secrets/SESSION_SECRET/versions/latest",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "name": "projects/1/secrets/SESSION_SECRET/versions/2",
                "state": "ENABLED",
            })))
            .mount(&server)
            .await;

        let state = version_state(&client(&server), "example-test", "SESSION_SECRET", "latest")
            .await
            .expect("the version resolves");
        assert_eq!(state.as_deref(), Some("ENABLED"));
    }

    #[tokio::test]
    async fn a_missing_object_is_absent_rather_than_an_error() {
        // The case the ship preflight exists for: the manifest references an
        // object nothing ever wrote. That is a finding to report by name, not
        // a transport failure to propagate — so the caller can list every
        // missing object at once instead of aborting on the first.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_string("NOT_FOUND"))
            .mount(&server)
            .await;

        let state = version_state(
            &client(&server),
            "neon-law",
            "NAVIGATOR_GITHUB_WEBHOOK_SECRET",
            "latest",
        )
        .await
        .expect("a 404 is an answer, not a failure");
        assert_eq!(state, None);
    }

    #[tokio::test]
    async fn access_version_decodes_the_payload() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path(
                "/v1/projects/example-test/secrets/SESSION_SECRET/versions/latest:access",
            ))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "name": "projects/1/secrets/SESSION_SECRET/versions/2",
                "payload": { "data": STANDARD.encode(b"the-live-value") },
            })))
            .mount(&server)
            .await;

        let value = access_version(&client(&server), "example-test", "SESSION_SECRET", "latest")
            .await
            .expect("the version resolves");
        assert_eq!(value.as_deref(), Some(b"the-live-value".as_slice()));
    }

    #[tokio::test]
    async fn access_version_of_a_missing_secret_is_none_not_an_error() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(404).set_body_string("NOT_FOUND"))
            .mount(&server)
            .await;

        let value = access_version(&client(&server), "neon-law", "MISSING", "latest")
            .await
            .expect("a 404 is an answer, not a failure");
        assert_eq!(value, None);
    }

    #[tokio::test]
    async fn a_refused_access_names_the_secret_but_not_a_value() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(403).set_body_string("PERMISSION_DENIED"))
            .mount(&server)
            .await;

        let error = access_version(&client(&server), "example-test", "SESSION_SECRET", "latest")
            .await
            .expect_err("403 fails the read");

        let rendered = error.to_string();
        assert!(rendered.contains("SESSION_SECRET"));
        assert!(rendered.contains("403"));
        assert!(!rendered.contains(&STANDARD.encode(b"the-live-value")));
    }

    #[tokio::test]
    async fn a_disabled_version_is_reported_rather_than_read_as_present() {
        // A disabled version still answers the GET, so treating any 2xx as
        // "resolves" would wave through a mount the CSI driver cannot serve.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "state": "DISABLED" })))
            .mount(&server)
            .await;

        let state = version_state(&client(&server), "neon-law", "SESSION_SECRET", "latest")
            .await
            .expect("the version resolves");
        assert_eq!(state.as_deref(), Some("DISABLED"));
    }

    #[tokio::test]
    async fn a_malformed_answer_is_an_error_and_never_an_absent_version() {
        let (_server, client) = super::super::client::answering(200, "<html>").await;
        let (project, secret) = ("example-test", "SESSION_SECRET");
        let state = version_state(&client, project, secret, "latest").await;
        assert!(matches!(
            state,
            Err(SetupError::Json {
                what: "secret version",
                ..
            })
        ));
        let payload = access_version(&client, project, secret, "latest").await;
        assert!(matches!(
            payload,
            Err(SetupError::Json {
                what: "secret version payload",
                ..
            })
        ));
        let pruned = prune_versions(&client, project, secret).await;
        assert!(matches!(
            pruned,
            Err(SetupError::Json {
                what: "secret version list",
                ..
            })
        ));
    }

    /// A version that comes back without its data reads as no value, not as an empty one.
    #[tokio::test]
    async fn a_version_without_payload_data_reads_as_no_value() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "payload": {}
            })))
            .mount(&server)
            .await;
        let read = access_version(&client(&server), "example-proj", "sample", "latest").await;
        assert!(read.unwrap().is_none());
    }
}
