//! Navigator's own source repository on GitHub.
//!
//! `navigator workspace skill move --to release` proposes an Agent Skill to
//! Navigator's source repository as a draft pull request. Project
//! repositories are on the Firm's Forgejo and never reach this client.

use anyhow::{bail, Context, Result};
use reqwest::header::{ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::Deserialize;
use serde_json::json;

use super::forge::{ReviewRef, ReviewRequest};

pub struct NavigatorGitHub {
    http: reqwest::Client,
    api_base: String,
    owner: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct Pull {
    number: u64,
    html_url: String,
    head: PullHead,
    base: PullBase,
}

#[derive(Debug, Deserialize)]
struct PullHead {
    #[serde(rename = "ref")]
    branch: Option<String>,
    repo: Option<HeadRepo>,
    sha: String,
}

#[derive(Debug, Deserialize)]
struct HeadRepo {
    full_name: String,
}

#[derive(Debug, Deserialize)]
struct PullBase {
    #[serde(rename = "ref")]
    git_ref: String,
}

impl NavigatorGitHub {
    pub fn new(api_base: &str, owner: &str, name: &str, token: &str) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert(
            ACCEPT,
            "application/vnd.github+json"
                .parse()
                .expect("invariant: a literal header value parses"),
        );
        headers.insert(
            AUTHORIZATION,
            format!("Bearer {token}")
                .parse()
                .context("encode GitHub authorization header")?,
        );
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .timeout(std::time::Duration::from_secs(30))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .build()
            .context("build GitHub HTTP client")?;
        Ok(Self {
            http,
            api_base: api_base.trim_end_matches('/').to_string(),
            owner: owner.to_string(),
            name: name.to_string(),
        })
    }

    /// Open a draft pull request, or return the one already open for the
    /// head branch, after checking it names this repository and branches.
    pub async fn open_draft(&self, request: ReviewRequest) -> Result<ReviewRef> {
        let pulls = format!("{}/repos/{}/{}/pulls", self.api_base, self.owner, self.name);
        let existing: Vec<Pull> = self
            .http
            .get(&pulls)
            .query(&[
                ("head", format!("{}:{}", self.owner, request.head_branch)),
                ("state", "open".into()),
            ])
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(reqwest::Error::without_url)
            .context("list open pull requests")?
            .json()
            .await
            .context("decode open pull requests")?;
        let pull = if let Some(pull) = existing.into_iter().next() {
            pull
        } else {
            self.http
                .post(&pulls)
                .json(&json!({
                    "title": request.title,
                    "head": request.head_branch,
                    "base": request.base_branch,
                    "body": request.body,
                    "draft": true,
                }))
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(reqwest::Error::without_url)
                .context("open the pull request")?
                .json()
                .await
                .context("decode the pull request")?
        };
        if pull.base.git_ref != request.base_branch {
            bail!(
                "an open pull request for {} targets {} instead of {}",
                request.head_branch,
                pull.base.git_ref,
                request.base_branch
            );
        }
        anyhow::ensure!(
            pull.head.branch.as_ref() == Some(&request.head_branch)
                && pull.head.repo.as_ref().is_some_and(|repo| repo
                    .full_name
                    .eq_ignore_ascii_case(&format!("{}/{}", self.owner, self.name))),
            "pull request differs from the requested repository or branches"
        );
        Ok(ReviewRef {
            number: pull.number,
            head_sha: pull.head.sha,
            url: pull.html_url,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::NavigatorGitHub;
    use crate::projects::forge::ReviewRequest;
    use serde_json::json;
    use wiremock::matchers::{body_partial_json, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn request() -> ReviewRequest {
        ReviewRequest {
            head_branch: "skill-move".into(),
            base_branch: "main".into(),
            title: "Add a skill".into(),
            body: String::new(),
        }
    }

    fn pull(base: &str) -> serde_json::Value {
        json!({
            "number": 7,
            "html_url": "https://github.com/acme/nav/pull/7",
            "head": {"ref": "skill-move", "sha": "abc123", "repo": {"full_name": "acme/nav"}},
            "base": {"ref": base},
        })
    }

    #[tokio::test]
    async fn opens_a_draft_or_reuses_the_open_one_for_the_branch() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls"))
            .and(query_param("head", "acme:skill-move"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
            .up_to_n_times(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/repos/acme/nav/pulls"))
            .and(body_partial_json(
                json!({"draft": true, "head": "skill-move"}),
            ))
            .respond_with(ResponseTemplate::new(201).set_body_json(pull("main")))
            .expect(1)
            .mount(&server)
            .await;
        let github = NavigatorGitHub::new(&server.uri(), "acme", "nav", "t").unwrap();
        assert_eq!(github.open_draft(request()).await.unwrap().number, 7);

        Mock::given(method("GET"))
            .and(path("/repos/acme/nav/pulls"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([pull("release")])))
            .mount(&server)
            .await;
        let error = github.open_draft(request()).await.unwrap_err();
        assert!(error.to_string().contains("targets release"), "{error:#}");
    }
}
