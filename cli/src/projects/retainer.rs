//! `navigator notation retainer`: the Firm's versioned retainer revisions,
//! the open Projects pinned to each, and the one-step re-pin of an unsigned
//! onboarding draft.

use std::fmt::Write as _;
use std::path::Path;
use std::process::ExitCode;

use anyhow::{anyhow, bail, Context as _, Result};

async fn read(host: Option<&str>) -> Result<serde_json::Value> {
    let (base, token) = crate::remote::resolve(host)?;
    let mut url = reqwest::Url::parse(&base)?;
    url.path_segments_mut()
        .map_err(|()| anyhow!("cannot build the retainer URL"))?
        .pop_if_empty()
        .extend(["app", "api", "retainers"]);
    Ok(crate::remote::authenticated_client_builder(&base)?
        .build()?
        .get(url)
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?)
}

/// One line per revision with its effective date and flat fee, followed by
/// the open Projects pinned to it.
fn table(report: &serde_json::Value) -> String {
    let mut out = String::new();
    let revisions = report["revisions"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if revisions.is_empty() {
        out.push_str("No retainer revisions are published or pinned.\n");
    }
    for revision in revisions {
        let text = |key: &str| revision[key].as_str().unwrap_or("-").to_string();
        let fee = revision["flat_fee_usd"]
            .as_u64()
            .map_or_else(|| "-".into(), |fee| format!("${fee}"));
        let status = if revision["retired"].as_bool() == Some(true) {
            "  retired"
        } else if revision["current"].as_bool() == Some(true) {
            "  current"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "{}  effective {}  {fee}{status}",
            text("source"),
            text("effective")
        );
        for pin in revision["projects"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
        {
            let _ = writeln!(
                out,
                "  {}  {}  notation {}",
                pin["project"].as_str().unwrap_or("-"),
                pin["pin"].as_str().unwrap_or("-"),
                pin["notation"].as_str().unwrap_or("-"),
            );
        }
    }
    out
}

/// List retainer revisions and the open Projects on each.
pub async fn list(host: Option<&str>, json: bool) -> ExitCode {
    match read(host).await.and_then(|report| {
        Ok(if json {
            serde_json::to_string_pretty(&report)? + "\n"
        } else {
            table(&report)
        })
    }) {
        Ok(text) => {
            print!("{text}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator notation retainer list: {error:#}");
            ExitCode::FAILURE
        }
    }
}

/// Re-pin an unsigned onboarding draft to its retainer's current revision.
fn repin_draft(draft: &Path) -> Result<Option<String>> {
    let path = draft
        .canonicalize()
        .with_context(|| format!("read {}", draft.display()))?;
    let project = path
        .ancestors()
        .skip(1)
        .find(|dir| dir.join(super::manifest::FILE).is_file())
        .ok_or_else(|| anyhow!("{} is not inside a Project checkout", draft.display()))?;
    if let Some(signed) = super::repository::executed_onboarding(project) {
        bail!(
            "the onboarding is executed (`{}` is its signed copy); the client signed the revision \
             it pins, so it is not re-pinned",
            signed.display()
        );
    }
    let contents = std::fs::read_to_string(&path)?;
    let library = super::firm_workspace::project_clauses(project)?;
    let Some((to, repinned)) =
        rules::retainers::repin(&contents, &library).map_err(anyhow::Error::msg)?
    else {
        return Ok(None);
    };
    std::fs::write(&path, repinned).with_context(|| format!("write {}", path.display()))?;
    Ok(Some(to))
}

/// `navigator notation retainer repin <draft>`.
#[must_use]
pub fn repin(draft: &Path) -> ExitCode {
    match repin_draft(draft) {
        Ok(Some(to)) => {
            println!("{} now pins {to}", draft.display());
            ExitCode::SUCCESS
        }
        Ok(None) => {
            println!("{} already pins the current revision", draft.display());
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("navigator notation retainer repin: {error:#}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{list, read, repin, repin_draft, table};
    use serde_json::json;
    use std::process::ExitCode;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn lists_revisions_with_effective_dates_and_their_open_projects() {
        let server = MockServer::start().await;
        let base = server.uri();
        let _login = crate::projects::test_login::signed_in(&base).await;
        let report = json!({"revisions": [
            {"source": "sample_divorce_retainer@1", "effective": "2026-01-01", "flat_fee_usd": 1500,
             "current": false, "retired": false, "projects": []},
            {"source": "sample_divorce_retainer@2", "effective": "2026-06-01", "flat_fee_usd": 2500,
             "current": true, "retired": false,
             "projects": [{"project": "sample-matter", "notation": "n-1", "pin": "sample_divorce_retainer@2"}]}
        ]});
        Mock::given(method("GET"))
            .and(path("/app/api/retainers"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&report))
            .expect(1)
            .mount(&server)
            .await;
        let read = read(Some(&base)).await.unwrap();
        assert_eq!(
            table(&read),
            "sample_divorce_retainer@1  effective 2026-01-01  $1500\n\
             sample_divorce_retainer@2  effective 2026-06-01  $2500  current\n  \
             sample-matter  sample_divorce_retainer@2  notation n-1\n"
        );
        assert_eq!(
            table(&json!({"revisions": []})),
            "No retainer revisions are published or pinned.\n"
        );
        assert_eq!(
            table(&json!({"revisions": [{"source": "a_b_retainer@1", "retired": true}]})),
            "a_b_retainer@1  effective -  -  retired\n"
        );
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/retainers"))
            .respond_with(ResponseTemplate::new(200).set_body_json(&report))
            .expect(2)
            .mount(&server)
            .await;
        assert_eq!(list(Some(&base), false).await, ExitCode::SUCCESS);
        assert_eq!(list(Some(&base), true).await, ExitCode::SUCCESS);
        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/app/api/retainers"))
            .respond_with(ResponseTemplate::new(403))
            .mount(&server)
            .await;
        assert_eq!(list(Some(&base), false).await, ExitCode::FAILURE);
    }

    #[test]
    fn repin_refuses_a_draft_outside_a_project_and_an_executed_engagement() {
        let dir = tempfile::tempdir().unwrap();
        let draft = dir.path().join("onboarding.md");
        std::fs::write(
            &draft,
            "---\nkind: onboarding\nretainer: a_b_retainer@1\n---\n",
        )
        .unwrap();
        assert!(repin_draft(&draft)
            .unwrap_err()
            .to_string()
            .contains("not inside a Project"));
        assert_eq!(repin(&draft), ExitCode::FAILURE);
        assert_eq!(repin(&dir.path().join("missing.md")), ExitCode::FAILURE);

        std::fs::write(
            dir.path().join(super::super::manifest::FILE),
            "code: sample\n",
        )
        .unwrap();
        let blobs = dir.path().join("blobs/onboarding");
        std::fs::create_dir_all(&blobs).unwrap();
        std::fs::write(
            blobs.join("2026.06.02_engagement-letter_signed.pdf.yaml"),
            format!(
                "kind: onboarding\nvisibility: client\ndocusign_envelope_id: 0199b9e4-14b7-7ad0-87a5-71ef24a46d41\nretainer: a_b_retainer@1\ncurrent_version:\n  version: 1\n  created_at: '2026-06-02T00:00:00Z'\n  sha256: {}\n  size_bytes: 1\n  asset_id: 00000000-0000-0000-0000-000000000001\n",
                "a".repeat(64)
            ),
        )
        .unwrap();
        let refused = repin_draft(&draft).unwrap_err().to_string();
        assert!(refused.contains("executed"), "{refused}");
        assert!(std::fs::read_to_string(&draft)
            .unwrap()
            .contains("a_b_retainer@1"));
    }
}
