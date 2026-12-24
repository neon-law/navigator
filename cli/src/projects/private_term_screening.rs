//! Local candidate construction and the blinded publication-check request.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::LazyLock,
    time::Duration,
};

use anyhow::{anyhow, ensure, Result};
use model::private_term_screening::{self as screening, Batch, Response};

/// Retain the literal scanner's Unicode word boundaries and punctuation.
fn candidates(line: &str) -> impl Iterator<Item = &str> {
    static CHUNKS: LazyLock<regex::Regex> =
        LazyLock::new(|| regex::Regex::new(r"\w+|[^\w]").expect("invariant: valid boundary regex"));
    let chunks: Vec<_> = CHUNKS.find_iter(line).collect();
    let (mut start, mut end) = (0, 0);
    std::iter::from_fn(move || {
        while let Some(head) = chunks.get(start) {
            if end == chunks.len() || head.as_str().trim_start().is_empty() {
                start += 1;
                end = start;
                continue;
            }
            let tail = chunks[end];
            end += 1;
            if !tail.as_str().trim_end().is_empty() {
                return Some(&line[head.start()..tail.end()]);
            }
        }
        None
    })
}

pub(super) async fn scan(
    base: &str,
    token: &str,
    projects: &[String],
    sections: &[(String, String)],
    public_brand_assets: bool,
) -> Result<(BTreeSet<(usize, usize)>, usize)> {
    let client = crate::remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(60))
        .build()?;
    let mut positions = BTreeMap::<[u8; 32], BTreeSet<_>>::new();
    let mut candidate_bytes = 0usize;
    let slug = views::brand::BrandKey::GuiebShook.as_str();
    for (section, (label, text)) in sections.iter().enumerate() {
        for (line_index, line) in text.lines().enumerate() {
            let public = public_brand_assets
                && super::feedback_check::is_public_brand_reference(label, line, slug);
            for candidate in candidates(line) {
                candidate_bytes = candidate_bytes.saturating_add(candidate.len());
                ensure!(
                    candidate_bytes <= 64 * 1024 * 1024,
                    "screening input exceeds the text budget"
                );
                if !public || !candidate.eq_ignore_ascii_case(slug) {
                    positions
                        .entry(screening::fingerprint(candidate)?)
                        .or_default()
                        .insert((section, line_index + 1));
                }
                ensure!(
                    positions.len() <= screening::MAX_CHECK_CANDIDATES,
                    "screening input exceeds the candidate budget",
                );
            }
        }
    }
    // Even an empty draft must complete the authorized server-side coverage check.
    if positions.is_empty() {
        positions
            .entry(screening::fingerprint(" \0 ")?)
            .or_default();
    }
    let inputs: Vec<_> = positions.keys().copied().collect();
    let mut findings = BTreeSet::new();
    let mut unresolved = 0;
    for chunk in inputs.chunks(screening::BATCH_SIZE) {
        let (batch, request) = Batch::blind(chunk, projects.to_vec())?;
        let response = client
            .post(format!("{base}/app/api/private-term-screening"))
            .bearer_auth(token)
            .json(&request)
            .send()
            .await
            .map_err(|_| anyhow!("could not reach the private-term screening service"))?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(screening_refusal(status, &body));
        }
        let response: Response = response
            .json()
            .await
            .map_err(|_| anyhow!("invalid private-term screening response"))?;
        unresolved = unresolved.max(response.unresolved_projects);
        for index in batch.matches(&response)? {
            findings.extend(&positions[&chunk[index]]);
        }
    }
    Ok((findings, unresolved))
}

/// Name the screening route and, when the host says so, the scope that refused
/// the session. The draft stays out of the error.
fn screening_refusal(status: reqwest::StatusCode, body: &str) -> anyhow::Error {
    const ROUTE: &str = "/app/api/private-term-screening";
    let parsed = serde_json::from_str::<serde_json::Value>(body).ok();
    let error = parsed
        .as_ref()
        .and_then(|value| value.get("error"))
        .and_then(serde_json::Value::as_str);
    let detail = parsed
        .as_ref()
        .and_then(|value| value.get("message"))
        .and_then(serde_json::Value::as_str);
    match (error, detail) {
        (Some(error), Some(message)) => anyhow!(
            "private-term screening refused ({status}) on POST {ROUTE}: {message} ({error})"
        ),
        (Some(error), None) => {
            anyhow!("private-term screening refused ({status}) on POST {ROUTE}: {error}")
        }
        _ => anyhow!("private-term screening refused ({status}) on POST {ROUTE}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_scope_refusal_names_the_scope_and_the_screening_route() {
        use wiremock::{
            matchers::{method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/app/api/private-term-screening"))
            .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
                "error": "scope_violation",
                "message": "this CI session is not authorized for this route",
            })))
            .mount(&server)
            .await;

        let error = scan(
            &server.uri(),
            "a-token",
            &[],
            &[("draft".into(), "Ordinary text.\n".into())],
            false,
        )
        .await
        .expect_err("a scoped session must not complete screening");
        let message = format!("{error:#}");
        assert!(
            message.contains("/app/api/private-term-screening"),
            "{message}"
        );
        assert!(message.contains("scope_violation"), "{message}");
        assert!(
            message.contains("this CI session is not authorized for this route"),
            "{message}"
        );
        assert!(!message.contains("Ordinary text"), "{message}");
    }

    #[test]
    fn candidates_match_literal_scanner_boundaries_and_case() {
        let fixtures = [
            "Inc. (GLOAM, LLC) and d’Åvila’s test-file",
            "wordglOam and d’åvila",
            "KELVIN σ (x) and _Gloam",
            "a.gloam+case@example.test",
        ];
        let kelvin_sign = '\u{212a}';
        let kelvin = format!("{kelvin_sign}elvin");
        for term in [
            "Gloam",
            "gloam, LLC",
            "D’ÅVILA",
            kelvin.as_str(),
            "ς",
            "(x)",
            "case@example.test",
            "test-file",
            "inc.",
            ".+",
        ] {
            let folded = screening::fingerprint(term).unwrap();
            for line in fixtures {
                let original = crate::feedback_scan::Scanner::new(&[term.into()]).scan(line, false);
                let matched =
                    candidates(line).any(|value| screening::fingerprint(value).unwrap() == folded);
                assert_eq!(matched, !original.is_empty(), "{term:?} against {line:?}");
            }
        }
    }

    #[tokio::test]
    async fn an_incomplete_screening_never_reads_as_clean() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};
        let sections = [("draft".to_string(), "Gloam".to_string())];
        let server = MockServer::start().await;
        let base = server.uri();
        let screen = |sections| scan(&base, "synthetic", &[], sections, false);
        let error = screen(&sections[..]).await.unwrap_err().to_string();
        assert!(error.contains("screening refused (404"), "{error}");
        Mock::given(path("/app/api/private-term-screening"))
            .respond_with(ResponseTemplate::new(200).set_body_string("not json"))
            .mount(&server)
            .await;
        let error = screen(&sections[..]).await.unwrap_err().to_string();
        assert!(
            error.contains("invalid private-term screening response"),
            "{error}"
        );
        let error = screen(&[]).await.unwrap_err().to_string();
        assert!(
            error.contains("invalid private-term screening response"),
            "{error}"
        );
        let error = scan("http://127.0.0.1:1", "synthetic", &[], &sections, false).await;
        let error = error.unwrap_err().to_string();
        assert!(error.contains("could not reach"), "{error}");
        // The public square logo's branch name is no candidate when the
        // caller allows public Brand assets.
        let slug = views::brand::BrandKey::GuiebShook.as_str();
        let branch = [(
            "branch name".to_string(),
            format!("claude/{slug}-square-logo"),
        )];
        for allowed in [true, false] {
            let error = scan(&base, "synthetic", &[], &branch, allowed).await;
            assert!(error.is_err());
        }
        let sent = server.received_requests().await.unwrap();
        let [public, all] = sent.last_chunk().expect("two screenings");
        assert!(public.body.len() < all.body.len());
    }

    #[tokio::test]
    async fn a_draft_past_the_screening_budget_is_refused_before_any_request() {
        let base = "http://127.0.0.1:1";
        let words = (0..=screening::MAX_CHECK_CANDIDATES)
            .map(|word| format!("w{word}"))
            .collect::<Vec<_>>()
            .join("\n");
        let many = [("draft".to_string(), words)];
        let error = scan(base, "synthetic", &[], &many, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("candidate budget"), "{error}");
        let long = [("draft".to_string(), "x-".repeat(6000))];
        let error = scan(base, "synthetic", &[], &long, false)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("budget"), "{error}");
    }

    #[test]
    fn a_refusal_without_a_message_still_names_its_error() {
        let status = reqwest::StatusCode::FORBIDDEN;
        let coded = screening_refusal(status, r#"{"error": "scope_violation"}"#).to_string();
        assert!(coded.ends_with(": scope_violation"), "{coded}");
        let bare = screening_refusal(status, "not json").to_string();
        assert!(bare.ends_with("/app/api/private-term-screening"), "{bare}");
    }
}
