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
    credential: &str,
    projects: &[String],
    sections: &[(String, String)],
    public_brand_assets: bool,
) -> Result<(BTreeSet<(usize, usize)>, usize)> {
    let client = crate::remote::authenticated_client_builder(base)?
        .timeout(Duration::from_secs(60))
        .build()?;
    let mut credential = reqwest::header::HeaderValue::from_str(credential)
        .map_err(|_| anyhow!("invalid GitHub screening credential"))?;
    credential.set_sensitive(true);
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
            .header("x-navigator-screening-github-token", credential.clone())
            .json(&request)
            .send()
            .await
            .map_err(|_| anyhow!("could not reach the private-term screening service"))?;
        ensure!(
            response.status().is_success(),
            "private-term screening refused ({})",
            response.status()
        );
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
