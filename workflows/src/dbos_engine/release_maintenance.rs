//! Queue the next published stable release for a Project whose main refs agree.
use chrono::NaiveDate;
use dbos::{EnqueueOptions, DBOS};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const APP: &str = "navigator-project-maintenance";
pub const RELEASE_QUEUE: &str = "project-release-updates";
pub const REPAIR_QUEUE: &str = "project-release-repairs";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub project: Uuid,
    pub code: String,
    pub primary: String,
    pub mirror: String,
    pub base: String,
    pub release: String,
}
impl Job {
    #[must_use]
    pub fn key(&self, stage: &str) -> String {
        format!("{stage}:{}:{}:{}", self.project, self.release, self.base)
    }
}

pub(super) fn stable_date(tag: &str) -> Option<NaiveDate> {
    let mut parts = tag.split('.');
    let year = parts.next()?;
    if year.len() != 2 {
        return None;
    }
    let date = NaiveDate::from_ymd_opt(
        2000 + year.parse::<i32>().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    )?;
    (parts.next().is_none() && date.format("%y.%-m.%-d").to_string() == tag).then_some(date)
}

/// A candidate may advance to the stable release published for the same day.
pub(super) fn release_baseline(pin: &str) -> Option<NaiveDate> {
    let pin = pin.strip_prefix('v').unwrap_or(pin);
    if let Some((tag, candidate)) = pin.split_once("-rc.") {
        candidate.parse::<u32>().ok()?;
        return stable_date(tag)?.pred_opt();
    }
    stable_date(pin)
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    published_at: Option<String>,
}

pub(super) async fn releases_after(oldest: NaiveDate) -> anyhow::Result<Vec<String>> {
    releases_from("https://api.github.com", oldest).await
}

async fn releases_from(api: &str, oldest: NaiveDate) -> anyhow::Result<Vec<String>> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .user_agent("navigator-project-maintenance")
        .build()?;
    let mut releases = Vec::new();
    for page in 1.. {
        let page_rows = client
            .get(format!("{api}/repos/neon-law/navigator/releases"))
            .query(&[("per_page", 100), ("page", page)])
            .send()
            .await?
            .error_for_status()?
            .json::<Vec<Release>>()
            .await?;
        let exhausted = page_rows.len() < 100;
        for row in page_rows {
            if row.draft || row.prerelease || row.published_at.is_none() {
                continue;
            }
            if let Some(date) = stable_date(&row.tag_name) {
                if date >= oldest {
                    releases.push((date, row.tag_name));
                }
            }
        }
        if exhausted {
            break;
        }
    }
    releases.sort();
    releases.dedup();
    Ok(releases.into_iter().map(|(_, tag)| tag).collect())
}

pub(super) async fn enqueue(dbos: &DBOS, job: &Job) -> dbos::Result<String> {
    let id = job.key("release");
    let options = EnqueueOptions {
        app_name: Some(APP),
        workflow_id: Some(&id),
        ..EnqueueOptions::new(RELEASE_QUEUE)
    };
    dbos.enqueue_with::<_, (), dbos::EngineOnly>("ApplyProjectRelease", job, options)
        .await?;
    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn production_only_accepts_canonical_published_date_tags() {
        assert_eq!(
            stable_date("26.11.24"),
            Some(NaiveDate::from_ymd_opt(2026, 11, 24).unwrap())
        );
        assert_eq!(release_baseline("v26.11.24-rc.1"), stable_date("26.11.23"));
        assert_eq!(release_baseline("26.11.24"), stable_date("26.11.24"));
        assert_eq!(release_baseline("v26.11.4"), stable_date("26.11.4"));
        for tag in [
            "26.11.24-rc.1",
            "26.02.31",
            "latest",
            "26.1.1/other",
            "ab.1.2",
            "26",
            "26.11",
            "26.11.24.1",
            "26.11.04",
            "",
        ] {
            assert!(stable_date(tag).is_none(), "{tag}");
        }
        for pin in ["v26.11.24-rc.", "26.11.24-rc.x", "v26.02.31-rc.1", "latest"] {
            assert!(release_baseline(pin).is_none(), "{pin}");
        }
        let job = Job {
            project: uuid::Uuid::nil(),
            code: "sample".into(),
            primary: "main".into(),
            mirror: "origin".into(),
            base: "abc".into(),
            release: "26.11.24".into(),
        };
        assert_eq!(
            job.key("release"),
            "release:00000000-0000-0000-0000-000000000000:26.11.24:abc"
        );
    }

    #[tokio::test]
    async fn only_published_stable_releases_since_the_baseline_are_listed_across_pages() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let release = |tag: &str, draft: bool, prerelease: bool, published: bool| {
            serde_json::json!({
                "tag_name": tag,
                "draft": draft,
                "prerelease": prerelease,
                "published_at": published.then_some("2026-11-24T00:00:00Z"),
            })
        };
        let mut first = vec![
            release("26.11.24", false, false, true),
            release("26.11.20", true, false, true),
            release("26.11.21-rc.1", false, true, true),
            release("26.11.22", false, false, false),
            release("26.10.1", false, false, true),
        ];
        first.resize(100, release("latest", false, false, true));
        let server = MockServer::start().await;
        let releases = "/repos/neon-law/navigator/releases";
        Mock::given(method("GET"))
            .and(path(releases))
            .and(query_param("page", "1"))
            .respond_with(ResponseTemplate::new(200).set_body_json(first))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path(releases))
            .and(query_param("page", "2"))
            .respond_with(ResponseTemplate::new(200).set_body_json(vec![
                release("26.11.24", false, false, true),
                release("26.11.3", false, false, true),
            ]))
            .mount(&server)
            .await;
        let oldest = NaiveDate::from_ymd_opt(2026, 11, 1).unwrap();
        assert_eq!(
            releases_from(&server.uri(), oldest).await.unwrap(),
            ["26.11.3", "26.11.24"]
        );

        let failing = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&failing)
            .await;
        assert!(releases_from(&failing.uri(), oldest).await.is_err());
    }
}
