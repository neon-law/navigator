//! `navigator project envelope read|void|supersede` (LAW-501, LAW-430,
//! LAW-559): reach any envelope in the caller's Firm `DocuSign` account by its
//! ID or a `DocuSign` notification link, whether or not a Project records it.

use std::process::ExitCode;
use std::time::Duration;

use anyhow::{anyhow, Result};

use crate::remote;

/// Print the envelope's state and signers; read only.
pub async fn read(host: Option<&str>, envelope: &str) -> ExitCode {
    let result = async {
        let id = envelope_id_from(envelope)?;
        let (base, token) = remote::resolve(host)?;
        request(&base, &token, reqwest::Method::GET, &id.to_string(), None).await
    }
    .await;
    finish("read", result, |value| {
        let found = &value["navigator"];
        if let (false, Some(code)) = (found["recorded"] == true, found["project"].as_str()) {
            eprintln!(
                "Not recorded yet. To record it on {code}: navigator project envelope register {} --project {code} --draft <draft>",
                value["envelopeId"].as_str().unwrap_or(envelope)
            );
        }
    })
}

/// Void a sent envelope, or delete a held draft.
pub async fn void(host: Option<&str>, envelope: &str, reason: &str) -> ExitCode {
    let result = async {
        let id = envelope_id_from(envelope)?;
        let (base, token) = remote::resolve(host)?;
        let body = serde_json::json!({ "reason": reason });
        request(
            &base,
            &token,
            reqwest::Method::POST,
            &format!("{id}/void"),
            Some(body),
        )
        .await
    }
    .await;
    finish("void", result, |_| {})
}

/// Supersede a recorded onboarding envelope that was voided, or that
/// completed from a Draft that never collected the client's signature, so
/// `navigator project onboard` opens its replacement.
pub async fn supersede(host: Option<&str>, envelope: &str) -> ExitCode {
    let result = async {
        let id = envelope_id_from(envelope)?;
        let (base, token) = remote::resolve(host)?;
        request(
            &base,
            &token,
            reqwest::Method::POST,
            &format!("{id}/supersede"),
            None,
        )
        .await
    }
    .await;
    finish("supersede", result, |_| {
        eprintln!("Superseded. Reissue it with: navigator project onboard");
    })
}

fn finish(
    verb: &str,
    result: Result<serde_json::Value>,
    after: impl FnOnce(&serde_json::Value),
) -> ExitCode {
    match result {
        Ok(value) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&value).expect("invariant: a report serializes")
            );
            after(&value);
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator project envelope {verb}: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Accept a bare envelope ID or a `DocuSign` link carrying it as `m=` (the
/// "View Completed Document" link) or `envelopeId=`.
fn envelope_id_from(input: &str) -> Result<uuid::Uuid> {
    let input = input.trim();
    if let Ok(id) = uuid::Uuid::parse_str(input) {
        return Ok(id);
    }
    let url = reqwest::Url::parse(input)
        .map_err(|_| anyhow!("{input:?} is neither an envelope ID nor a DocuSign link"))?;
    url.query_pairs()
        .find(|(key, _)| key == "m" || key.eq_ignore_ascii_case("envelopeId"))
        .and_then(|(_, value)| uuid::Uuid::parse_str(&value).ok())
        .ok_or_else(|| anyhow!("the link carries no envelope ID (expected an m= value)"))
}

async fn request(
    base: &str,
    token: &str,
    method: reqwest::Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value> {
    let client = remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(60))
        .build()?;
    let mut request = client
        .request(method, format!("{base}/app/api/envelopes/{path}"))
        .bearer_auth(token);
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = remote::send(request).await?;
    let status = response.status();
    let value: serde_json::Value = response.json().await.unwrap_or_default();
    anyhow::ensure!(
        status.is_success(),
        "{status}: {}",
        value["message"].as_str().unwrap_or("refused")
    );
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{body_json, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[test]
    fn an_envelope_id_comes_from_the_bare_id_or_the_docusign_link() {
        let id = "5f0c7a52-3c8e-4a8e-9b1d-2a6f0e4c9d11";
        let expected = uuid::Uuid::parse_str(id).unwrap();
        for input in [
            id.to_string(),
            id.to_uppercase(),
            format!("https://na4.docusign.net/Member/EmailStart.aspx?a=x&m={id}&er=y"),
            format!("https://app.docusign.com/documents/details?envelopeId={id}"),
        ] {
            assert_eq!(envelope_id_from(&input).unwrap(), expected, "{input}");
        }
        for input in [
            "not-an-id",
            "https://na4.docusign.net/Member/EmailStart.aspx?a=x",
        ] {
            let error = envelope_id_from(input).unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains("neither an envelope ID")
                    || message.contains("carries no envelope ID"),
                "{input}: {message}"
            );
        }
        let missing_query_id =
            "https://na4.docusign.net/Member/EmailStart.aspx?m=not-a-uuid".to_string();
        assert!(envelope_id_from(&missing_query_id)
            .unwrap_err()
            .to_string()
            .contains("carries no envelope ID"));
        assert_eq!(envelope_id_from(&format!("  {id}  ")).unwrap(), expected);
        assert_eq!(
            envelope_id_from(&format!(
                "https://app.docusign.com/documents/details?ENVELOPEID={id}"
            ))
            .unwrap(),
            expected
        );
    }

    #[tokio::test]
    async fn read_and_void_fail_before_login_on_a_bad_id() {
        let error = envelope_id_from("not-an-id").unwrap_err();
        assert!(
            error
                .to_string()
                .contains("neither an envelope ID nor a DocuSign link"),
            "{error}"
        );
        assert_eq!(read(None, "not-an-id").await, ExitCode::FAILURE);
        assert_eq!(
            void(None, "not-an-id", "Withdrawn").await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn read_and_void_print_the_envelope_the_site_returns() {
        let server = MockServer::start().await;
        let envelope = uuid::Uuid::new_v4();
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let recorded = serde_json::json!({
            "envelopeId": envelope,
            "navigator": {"recorded": true, "project": "sample-matter"}
        });
        Mock::given(method("GET"))
            .and(path(format!("/app/api/envelopes/{envelope}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(&recorded))
            .expect(2)
            .mount(&server)
            .await;
        let host = server.uri();
        assert_eq!(
            request(
                &host,
                "test-token",
                reqwest::Method::GET,
                &envelope.to_string(),
                None
            )
            .await
            .unwrap(),
            recorded
        );
        assert_eq!(
            read(Some(&host), &envelope.to_string()).await,
            ExitCode::SUCCESS
        );

        server.reset().await;
        let unrecorded = serde_json::json!({
            "envelopeId": envelope,
            "navigator": {"recorded": false, "project": "sample-matter"}
        });
        Mock::given(method("GET"))
            .and(path(format!("/app/api/envelopes/{envelope}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(&unrecorded))
            .mount(&server)
            .await;
        assert_eq!(
            read(Some(&host), &envelope.to_string()).await,
            ExitCode::SUCCESS
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/envelopes/{envelope}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelopeId": envelope,
                "navigator": {"recorded": false}
            })))
            .mount(&server)
            .await;
        assert_eq!(
            read(Some(&host), &envelope.to_string()).await,
            ExitCode::SUCCESS
        );

        server.reset().await;
        Mock::given(method("GET"))
            .and(path(format!("/app/api/envelopes/{envelope}")))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&server)
            .await;
        assert!(request(
            &host,
            "test-token",
            reqwest::Method::GET,
            &envelope.to_string(),
            None
        )
        .await
        .unwrap()
        .is_null());
    }

    #[tokio::test]
    async fn void_prints_the_result_and_a_bare_refusal() {
        let server = MockServer::start().await;
        let envelope = uuid::Uuid::new_v4();
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let host = server.uri();
        Mock::given(method("POST"))
            .and(path(format!("/app/api/envelopes/{envelope}/void")))
            .and(header("authorization", "Bearer test-token"))
            .and(body_json(serde_json::json!({"reason": "Withdrawn"})))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelopeId": envelope,
                "status": "voided"
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            void(Some(&host), &envelope.to_string(), "Withdrawn").await,
            ExitCode::SUCCESS
        );

        server.reset().await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/envelopes/{envelope}/void")))
            .respond_with(
                ResponseTemplate::new(409).set_body_json(serde_json::json!({"error": "closed"})),
            )
            .mount(&server)
            .await;
        let refused = request(
            &host,
            "test-token",
            reqwest::Method::POST,
            &format!("{envelope}/void"),
            Some(serde_json::json!({"reason": "Withdrawn"})),
        )
        .await
        .unwrap_err();
        let message = refused.to_string();
        assert!(
            message.contains("409") && message.contains("refused"),
            "{message}"
        );

        let insecure = request(
            "http://example.test",
            "test-token",
            reqwest::Method::GET,
            &envelope.to_string(),
            None,
        )
        .await
        .unwrap_err();
        assert!(
            insecure
                .to_string()
                .contains("authenticated transfers require HTTPS"),
            "{insecure}"
        );
    }

    #[tokio::test]
    async fn supersede_posts_to_the_envelope_and_reports_a_refusal() {
        let server = MockServer::start().await;
        let envelope = uuid::Uuid::new_v4();
        let _login = crate::projects::test_login::signed_in(&server.uri()).await;
        let host = server.uri();
        assert_eq!(supersede(Some(&host), "not-an-id").await, ExitCode::FAILURE);
        Mock::given(method("POST"))
            .and(path(format!("/app/api/envelopes/{envelope}/supersede")))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "envelopeId": envelope,
                "superseded_at": "2026-12-07T00:00:00Z"
            })))
            .expect(1)
            .mount(&server)
            .await;
        let link = format!("https://app.docusign.com/documents/details?m={envelope}");
        assert_eq!(supersede(Some(&host), &link).await, ExitCode::SUCCESS);

        server.reset().await;
        Mock::given(method("POST"))
            .and(path(format!("/app/api/envelopes/{envelope}/supersede")))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "error": "client_signed",
                "message": "The client signed this engagement; a signed onboarding is not superseded",
            })))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            supersede(Some(&host), &envelope.to_string()).await,
            ExitCode::FAILURE
        );
    }

    #[tokio::test]
    async fn a_refusal_carries_the_servers_reason() {
        let server = MockServer::start().await;
        let envelope = uuid::Uuid::new_v4();
        Mock::given(method("POST"))
            .and(path(format!("/app/api/envelopes/{envelope}/void")))
            .and(header("authorization", "Bearer test-token"))
            .and(body_json(serde_json::json!({"reason": "Declined"})))
            .respond_with(ResponseTemplate::new(409).set_body_json(serde_json::json!({
                "error": "envelope_closed",
                "message": "Envelope is completed; only a draft or an envelope out for signature can be voided",
            })))
            .expect(1)
            .mount(&server)
            .await;
        let error = request(
            &server.uri(),
            "test-token",
            reqwest::Method::POST,
            &format!("{envelope}/void"),
            Some(serde_json::json!({"reason": "Declined"})),
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("409"), "{error}");
        assert!(error.to_string().contains("is completed"), "{error}");
    }
}
