//! Navigator's product page and public source repository.

/// The product page linked by the platform name in every footer.
pub const NAVIGATOR_HREF: &str = "https://www.neonlaw.com";
/// The host label shown next to the product link.
pub const NAVIGATOR_HOST_LABEL: &str = "neonlaw.com";
/// The public source repository named in the footer.
pub const SOURCE_REPO: &str = "neon-law/navigator";
/// The public source repository's web address.
pub const SOURCE_HREF: &str = "https://github.com/neon-law/navigator";

#[cfg(feature = "server")]
mod cache {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};

    pub(super) const DEFAULT_MAX_AGE: Duration = Duration::from_secs(3600);
    pub(super) const PRESENTATION_MAX_AGE: Duration = Duration::from_secs(90);
    const FAILURE_BACKOFF: Duration = Duration::from_secs(3600);

    #[derive(Default)]
    pub(super) struct StarCache {
        pub(super) count: Option<u64>,
        checked_at: Option<Instant>,
        last_refresh_failed: bool,
        refreshing: bool,
    }

    impl StarCache {
        fn fresh(&self, now: Instant, max_age: Duration) -> bool {
            let max_age = if self.last_refresh_failed {
                FAILURE_BACKOFF
            } else {
                max_age
            };
            self.checked_at
                .is_some_and(|checked| now.duration_since(checked) < max_age)
        }

        fn begin_refresh(&mut self, now: Instant, max_age: Duration) -> bool {
            if self.refreshing || self.fresh(now, max_age) {
                return false;
            }
            self.refreshing = true;
            true
        }

        fn record(&mut self, count: Option<u64>, now: Instant) {
            if count.is_some() {
                self.count = count;
            }
            self.checked_at = Some(now);
            self.last_refresh_failed = count.is_none();
            self.refreshing = false;
        }
    }

    #[derive(serde::Deserialize)]
    struct Repository {
        stargazers_count: u64,
    }

    async fn fetch(url: &str) -> reqwest::Result<Repository> {
        reqwest::Client::new()
            .get(url)
            .header(reqwest::header::USER_AGENT, "neon-law-navigator")
            .header(reqwest::header::ACCEPT, "application/vnd.github+json")
            .send()
            .await?
            .error_for_status()?
            .json()
            .await
    }

    static CACHE: OnceLock<tokio::sync::Mutex<StarCache>> = OnceLock::new();

    pub(super) fn known_stars() -> Option<u64> {
        CACHE.get()?.try_lock().ok()?.count
    }

    pub(super) async fn stars(max_age: Duration) -> Option<u64> {
        let cache = CACHE.get_or_init(|| tokio::sync::Mutex::new(StarCache::default()));
        let (count, refresh) = {
            let mut cache = cache.lock().await;
            let refresh = cache.begin_refresh(Instant::now(), max_age);
            (cache.count, refresh)
        };
        if refresh {
            // The process-wide cache owns this bounded refresh. Runtime shutdown
            // cancels it; page cancellation leaves it available to later requests.
            tokio::spawn(async move {
                // Anonymous access uses no deployment credential. Bound the complete
                // request and body read so a stalled refresh releases its in-flight slot.
                let url = "https://api.github.com/repos/neon-law/navigator";
                let result = tokio::time::timeout(Duration::from_secs(2), fetch(url)).await;
                let count = result
                    .ok()
                    .and_then(Result::ok)
                    .map(|repo| repo.stargazers_count);
                // A failed refresh retains the last known count and backs off for
                // an hour, including during anonymous API rate limiting.
                cache.lock().await.record(count, Instant::now());
            });
        }
        count
    }

    /// Record a just-checked count, so a test's page read starts no refresh.
    #[cfg(test)]
    pub(super) fn settle(count: u64) {
        CACHE
            .get_or_init(|| tokio::sync::Mutex::new(StarCache::default()))
            .try_lock()
            .expect("an uncontended star cache")
            .record(Some(count), Instant::now());
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn github_response_requires_a_numeric_star_count() {
            let repository = serde_json::from_str::<Repository>(r#"{"stargazers_count":0}"#)
                .expect("GitHub's numeric count is valid");
            assert_eq!(repository.stargazers_count, 0);
            assert!(serde_json::from_str::<Repository>(r#"{"message":"rate limited"}"#).is_err());
            assert!(
                serde_json::from_str::<Repository>(r#"{"stargazers_count":"unknown"}"#).is_err()
            );
        }

        #[tokio::test]
        async fn a_repository_read_takes_the_count_and_reports_a_refusal() {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let count = axum::routing::get(|| async { r#"{"stargazers_count":7}"# });
            let app = axum::Router::new().route("/repository", count);
            tokio::spawn(async move { axum::serve(listener, app).await });
            let read = fetch(&format!("{base}/repository")).await.unwrap();
            assert_eq!(read.stargazers_count, 7);
            assert!(fetch(&format!("{base}/missing")).await.is_err());
        }

        #[test]
        fn cold_and_stale_reads_keep_the_snapshot_while_one_refresh_runs() {
            let now = Instant::now();
            let mut cache = StarCache::default();
            assert!(cache.begin_refresh(now, DEFAULT_MAX_AGE));
            assert_eq!(cache.count, None);
            assert!(!cache.begin_refresh(now, DEFAULT_MAX_AGE));
            cache.record(Some(1234), now);
            assert!(!cache.begin_refresh(now, DEFAULT_MAX_AGE));
            let expired = now + Duration::from_secs(3600);
            assert!(cache.begin_refresh(expired, DEFAULT_MAX_AGE));
            assert_eq!(cache.count, Some(1234));
            assert!(!cache.begin_refresh(expired, DEFAULT_MAX_AGE));
            cache.record(None, expired);
            assert_eq!(cache.count, Some(1234));
            assert!(!cache.begin_refresh(expired, DEFAULT_MAX_AGE));
            assert!(cache.begin_refresh(expired + FAILURE_BACKOFF, DEFAULT_MAX_AGE));
        }

        #[test]
        fn presentation_refresh_is_faster_and_preserves_failure_backoff() {
            let now = Instant::now();
            let mut cache = StarCache::default();
            cache.record(Some(12), now);
            assert!(!cache.begin_refresh(now + Duration::from_secs(15), PRESENTATION_MAX_AGE));

            let expired = now + PRESENTATION_MAX_AGE;
            assert!(!cache.begin_refresh(expired, DEFAULT_MAX_AGE));
            assert!(cache.begin_refresh(expired, PRESENTATION_MAX_AGE));
            assert!(!cache.begin_refresh(expired, PRESENTATION_MAX_AGE));
            cache.record(None, expired);

            assert_eq!(cache.count, Some(12));
            assert!(!cache.begin_refresh(expired + PRESENTATION_MAX_AGE, PRESENTATION_MAX_AGE));
            assert!(cache.begin_refresh(expired + FAILURE_BACKOFF, PRESENTATION_MAX_AGE));
        }

        #[tokio::test]
        async fn a_just_recorded_count_answers_every_reader_without_a_refresh() {
            settle(41);
            assert_eq!(crate::source_repository::stars().await, Some(41));
            assert_eq!(
                crate::source_repository::presentation_stars().await,
                Some(41)
            );
            assert_eq!(crate::source_repository::known_stars(), Some(41));
        }

        #[test]
        fn refresh_retains_known_counts_and_backs_off_after_failure() {
            let now = Instant::now();
            let mut cache = StarCache::default();
            assert!(!cache.fresh(now, DEFAULT_MAX_AGE));
            cache.record(None, now);
            assert_eq!(cache.count, None);
            assert!(cache.fresh(now, DEFAULT_MAX_AGE));
            cache.record(Some(0), now);
            assert_eq!(cache.count, Some(0));
            cache.record(Some(1234), now);
            let expired = now + Duration::from_secs(3600);
            assert!(!cache.fresh(expired, DEFAULT_MAX_AGE));
            cache.record(None, expired);
            assert_eq!(cache.count, Some(1234));
            assert!(cache.fresh(expired, DEFAULT_MAX_AGE));
            assert!(!cache.fresh(expired + FAILURE_BACKOFF, DEFAULT_MAX_AGE));
        }
    }
}

/// Return the last count immediately, starting at most one background refresh per hour.
#[cfg(feature = "server")]
pub async fn stars() -> Option<u64> {
    cache::stars(cache::DEFAULT_MAX_AGE).await
}

/// Test seam: a freshly recorded count, so page reads under test never fetch.
#[cfg(all(test, feature = "server"))]
pub(crate) fn settle_stars_for_test(count: u64) {
    cache::settle(count);
}

/// Allow the presentation to refresh the shared count during a talk.
#[cfg(feature = "server")]
pub async fn presentation_stars() -> Option<u64> {
    cache::stars(cache::PRESENTATION_MAX_AGE).await
}

/// Read the last known count without initiating a network request.
#[cfg(feature = "server")]
#[must_use]
pub fn known_stars() -> Option<u64> {
    cache::known_stars()
}
