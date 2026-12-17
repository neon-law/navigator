//! Triage open Project pull requests using the contributor's forge session.

use std::collections::HashSet;
use std::path::Path;

use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};

use super::{forge_forgejo::ForgejoForge, lifecycle, workspace};

#[derive(Deserialize, Serialize)]
pub(super) struct Review {
    number: u64,
    title: String,
    draft: bool,
    html_url: String,
    user: Account,
    requested_reviewers: Option<Vec<Account>>,
    #[serde(alias = "requested_reviewers_teams")]
    requested_teams: Option<Vec<Team>>,
}

#[derive(Deserialize, Serialize)]
struct Account {
    login: String,
}

#[derive(Deserialize, Serialize)]
struct Team {
    name: String,
}

pub(super) async fn list(dir: &Path) -> Result<()> {
    let origin = lifecycle::git_text(dir, &["remote", "get-url", "origin"])?;
    workspace::verify_checkout_binding(dir, &origin).await?;
    let forge = ForgejoForge::from_checkout(dir)?;
    let reviews = all_pages(async |page| forge.review_page(page).await).await?;
    println!("{}", serde_json::to_string_pretty(&reviews)?);
    Ok(())
}

async fn all_pages(read: impl AsyncFn(usize) -> Result<Vec<Review>>) -> Result<Vec<Review>> {
    let mut reviews = Vec::new();
    let mut seen = HashSet::new();
    for page in 1.. {
        let batch = read(page).await?;
        if batch.is_empty() {
            break;
        }
        ensure!(
            batch.iter().all(|pr| seen.insert(pr.number)),
            "the open pull request list changed during triage; retry"
        );
        reviews.extend(batch);
    }
    Ok(reviews)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn triage_reads_drafts_and_team_requests_across_pages() -> Result<()> {
        let server = MockServer::start().await;
        for page in 1..=3 {
            let rows = if page == 3 {
                vec![]
            } else {
                vec![serde_json::json!({
                    "number": page, "title": "Update template", "draft": page == 1,
                    "user": {"login": "contributor"}, "html_url": "https://forge.example.test/example/matter",
                    "requested_reviewers_teams": [{"name": "counsel"}], "requested_reviewers": null
                })]
            };
            Mock::given(method("GET"))
                .and(path("/api/v1/repos/example/matter/pulls"))
                .and(query_param("state", "open"))
                .and(query_param("page", page.to_string()))
                .respond_with(ResponseTemplate::new(200).set_body_json(rows))
                .expect(1)
                .mount(&server)
                .await;
        }
        let forge = ForgejoForge::new(&server.uri(), "example/matter", "test".into())?;
        let reviews = all_pages(async |page| forge.review_page(page).await).await?;
        assert_eq!(reviews.len(), 2);
        assert!(reviews[0].draft);
        assert!(!reviews[1].draft);
        assert_eq!(
            reviews[1].requested_teams.as_ref().unwrap()[0].name,
            "counsel"
        );
        Ok(())
    }
}
