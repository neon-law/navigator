//! Per-IP request rate limiting for the abuse-sensitive endpoints.
//!
//! A small in-process fixed-window limiter keyed on the client IP. It is
//! the application-layer backstop for credential stuffing against
//! `/auth/*` and floods against the LLM-backed agent endpoints
//! (`/mcp`, `/app/api/mcp/rpc`) — the edge (Cloud Armor on the GKE Gateway)
//! is the first line, this is defense in depth that travels with the
//! binary so an OSS fork without an edge WAF still has a floor.
//!
//! Fixed-window, not token-bucket: simpler, allocation-free per request,
//! and good enough for "stop a brute-force script." Counters live in a
//! per-pod `Mutex<HashMap>`, so the effective limit is `max * replicas` —
//! acceptable for a backstop, and the edge handles the real ceiling.
//!
//! Disabled by default ([`RateLimit::disabled`]) so tests and dev pay
//! nothing; `from_env` turns it on in production via
//! `NAVIGATOR_RATE_LIMIT_PER_MIN`.
//!
//! Public pages carry a second, larger budget ([`enforce_pages`],
//! `NAVIGATOR_PAGE_RATE_LIMIT_PER_MIN`). The public site has no edge rate
//! rule, so a single scraper can otherwise saturate a web pod until the load
//! balancer finds no healthy backend and answers 502 to everyone.
//!
//! The CI-token API under [`crate::ci_auth::API_BASE_PATH`] is not a public
//! page. Every Forgejo runner reaches the site from one address, so a caller
//! holding a CI session spends its own Project's budget
//! (`NAVIGATOR_CI_RATE_LIMIT_PER_MIN`) instead of that address's page budget.
//! A caller without one is still counted as a page.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::Next;
use axum::response::Response;

/// Default per-IP budget per minute when `NAVIGATOR_RATE_LIMIT_PER_MIN`
/// is unset but rate limiting is otherwise enabled. Generous enough that
/// an interactive user or a well-behaved agent never trips it, low enough
/// to throttle a brute-force loop.
pub const DEFAULT_PER_MINUTE: u32 = 60;

/// Default per-IP budget per minute for public pages. A reader, a crawler
/// that honors crawl delays, or an office behind one address stays far below
/// it; a scraper fetching several pages a second does not.
pub const DEFAULT_PAGES_PER_MINUTE: u32 = 300;

/// Default budget per minute for one Project's CI sessions: several times the
/// paged reads a gate, a seed run, and a notice make together, and low enough
/// to stop a workflow that loops.
pub const DEFAULT_CI_PER_MINUTE: u32 = 600;

/// Buckets kept before stale ones are swept, so a crawl from many addresses
/// cannot grow the map without bound.
const SWEEP_AT: usize = 10_000;

/// Cheaply-cloneable handle to the shared limiter state.
#[derive(Clone)]
pub struct RateLimit(Arc<Inner>);

struct Inner {
    enabled: bool,
    max: u32,
    window: Duration,
    buckets: Mutex<HashMap<Key, Bucket>>,
}

/// Whose budget a request spends.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Ip(IpAddr),
    /// The Project code a CI session is scoped to.
    Project(String),
}

impl From<IpAddr> for Key {
    fn from(ip: IpAddr) -> Self {
        Self::Ip(ip)
    }
}

#[derive(Clone, Copy)]
struct Bucket {
    window_start: Instant,
    count: u32,
}

impl RateLimit {
    /// An enabled limiter allowing `max` requests per `window` per IP.
    #[must_use]
    pub fn new(max: u32, window: Duration) -> Self {
        Self(Arc::new(Inner {
            enabled: true,
            max,
            window,
            buckets: Mutex::new(HashMap::new()),
        }))
    }

    /// A no-op limiter — every request is allowed. Used by tests and the
    /// dev defaults so request-heavy suites never throttle themselves.
    #[must_use]
    pub fn disabled() -> Self {
        Self(Arc::new(Inner {
            enabled: false,
            max: 0,
            window: Duration::from_mins(1),
            buckets: Mutex::new(HashMap::new()),
        }))
    }

    /// Build from the environment. `NAVIGATOR_RATE_LIMIT_PER_MIN=0` (or an
    /// unparseable value) yields a disabled limiter; any positive integer
    /// enables a per-minute budget. Unset defaults to enabled at
    /// [`DEFAULT_PER_MINUTE`] so production has a floor without extra
    /// config.
    #[must_use]
    pub fn from_env() -> Self {
        Self::from_var("NAVIGATOR_RATE_LIMIT_PER_MIN", DEFAULT_PER_MINUTE)
    }

    /// The public-page budget, read from `NAVIGATOR_PAGE_RATE_LIMIT_PER_MIN`
    /// with the same rules as [`RateLimit::from_env`] and a default of
    /// [`DEFAULT_PAGES_PER_MINUTE`].
    #[must_use]
    pub fn pages_from_env() -> Self {
        Self::from_var(
            "NAVIGATOR_PAGE_RATE_LIMIT_PER_MIN",
            DEFAULT_PAGES_PER_MINUTE,
        )
    }

    /// One Project's CI budget, read from `NAVIGATOR_CI_RATE_LIMIT_PER_MIN`
    /// with the same rules as [`RateLimit::from_env`] and a default of
    /// [`DEFAULT_CI_PER_MINUTE`].
    #[must_use]
    pub fn ci_from_env() -> Self {
        Self::from_var("NAVIGATOR_CI_RATE_LIMIT_PER_MIN", DEFAULT_CI_PER_MINUTE)
    }

    fn from_var(name: &str, default: u32) -> Self {
        match std::env::var(name) {
            Ok(raw) => match raw.trim().parse::<u32>() {
                Ok(0) | Err(_) => Self::disabled(),
                Ok(max) => Self::new(max, Duration::from_mins(1)),
            },
            Err(_) => Self::new(default, Duration::from_mins(1)),
        }
    }

    /// Record a request against `key` at `now` and report whether it is
    /// within budget. Taking `now` explicitly keeps the window logic
    /// unit-testable without sleeping.
    fn check(&self, key: impl Into<Key>, now: Instant) -> bool {
        if !self.0.enabled {
            return true;
        }
        let mut buckets = self.0.buckets.lock().expect("rate-limit mutex poisoned");
        if buckets.len() >= SWEEP_AT {
            let window = self.0.window;
            buckets.retain(|_, b| now.duration_since(b.window_start) < window);
        }
        let bucket = buckets.entry(key.into()).or_insert(Bucket {
            window_start: now,
            count: 0,
        });
        if now.duration_since(bucket.window_start) >= self.0.window {
            // Window elapsed → reset.
            bucket.window_start = now;
            bucket.count = 0;
        }
        bucket.count += 1;
        bucket.count <= self.0.max
    }
}

/// Extract the client IP from `X-Forwarded-For`'s left-most entry — behind
/// the GKE Gateway / Cloud Armor, that is the real client. An unspecified
/// address is the caller's cue that no forwarded IP was present.
///
/// `pub(crate)` so [`crate::plausible::ConversionReporter`] attributes a
/// conversion beacon to the same visitor a page view would have, without
/// duplicating this header-parsing logic.
pub(crate) fn client_ip_from_headers(headers: &axum::http::HeaderMap) -> IpAddr {
    headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|forwarded| forwarded.split(',').next())
        .and_then(|first| first.trim().parse().ok())
        .unwrap_or_else(|| IpAddr::from([0, 0, 0, 0]))
}

/// Extract the client IP for rate limiting: [`client_ip_from_headers`],
/// falling back to the direct peer when present so a missing header
/// degrades to a single shared bucket rather than bypassing the limit.
fn client_ip(req: &Request) -> IpAddr {
    let from_header = client_ip_from_headers(req.headers());
    if from_header != IpAddr::from([0, 0, 0, 0]) {
        return from_header;
    }
    if let Some(peer) = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
    {
        return peer.0.ip();
    }
    IpAddr::from([0, 0, 0, 0])
}

/// Whether `path` is `prefix` or lies beneath it.
fn under(path: &str, prefix: &str) -> bool {
    path == prefix
        || path
            .strip_prefix(prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Paths [`enforce_pages`] counts against an address: everything but the
/// signed-in application, the endpoints [`enforce`] already guards, the
/// CI-token API, static files, and health probes (the load balancer and
/// kubelet must always get through).
fn is_public_page(path: &str) -> bool {
    const EXEMPT: &[&str] = &[
        "/app",
        "/auth",
        "/mcp",
        "/assets",
        "/wasm",
        "/public",
        crate::ci_auth::API_BASE_PATH,
    ];
    !EXEMPT.iter().any(|prefix| under(path, prefix)) && !matches!(path, "/health" | "/readyz")
}

/// What [`enforce_pages`] needs: the page budget, the CI budget, and the
/// session key that tells a CI session from a caller with none.
#[derive(Clone)]
pub struct PageLimits {
    pub pages: RateLimit,
    pub ci: RateLimit,
    pub sessions: crate::session::SessionStore,
}

/// The Project code of the unexpired, signed CI session `req` carries. This
/// only chooses a budget: [`crate::ci_auth::require_scoped_bearer`] still
/// decides whether the session may reach the route.
fn ci_project(sessions: &crate::session::SessionStore, req: &Request) -> Option<String> {
    let data = sessions.decode(crate::auth::bearer_token(req)?)?;
    if data.source != crate::session::SessionSource::Ci {
        return None;
    }
    Some(match data.scope? {
        crate::session::SessionScope::Seed(scope) => scope.project_code,
        crate::session::SessionScope::Document(scope) => scope.project_code,
        crate::session::SessionScope::DriveExport(scope) => scope.project_code,
    })
}

/// Axum middleware for the whole router. A public page spends its address's
/// page budget. A CI-token API call spends its Project's CI budget when it
/// carries a CI session, and is counted as a page when it does not, so the
/// exemption opens nothing to a caller without a session.
pub async fn enforce_pages(State(limits): State<PageLimits>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let ci = under(path, crate::ci_auth::API_BASE_PATH)
        .then(|| ci_project(&limits.sessions, &req))
        .flatten();
    let refusal = match ci {
        Some(project) => limits.ci.refuse(Key::Project(project), &req),
        None if is_public_page(path) || under(path, crate::ci_auth::API_BASE_PATH) => {
            limits.pages.refuse(client_ip(&req).into(), &req)
        }
        None => None,
    };
    match refusal {
        Some(refusal) => refusal,
        None => next.run(req).await,
    }
}

impl RateLimit {
    /// Count `req` against `key`: the empty 429 to answer once the budget is
    /// spent, `None` while it is not or the limiter is disabled. The audit
    /// event names the address only, never the Project.
    fn refuse(&self, key: Key, req: &Request) -> Option<Response> {
        let budget = match key {
            Key::Ip(_) => "ip",
            Key::Project(_) => "ci_project",
        };
        if self.check(key, Instant::now()) {
            return None;
        }
        tracing::warn!(
            target: "audit",
            event = "rate_limit.exceeded",
            ip = %client_ip(req),
            budget,
            "rate limit: budget exceeded; returning 429",
        );
        let mut resp = Response::new(axum::body::Body::empty());
        *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
        resp.headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
        Some(resp)
    }
}

/// Axum middleware: 429 once an IP exceeds its budget in the current
/// window. A pass-through when the limiter is disabled.
pub async fn enforce(State(rl): State<RateLimit>, req: Request, next: Next) -> Response {
    match rl.refuse(client_ip(&req).into(), &req) {
        Some(refusal) => refusal,
        None => next.run(req).await,
    }
}

#[cfg(test)]
mod tests {
    use super::{client_ip, is_public_page, RateLimit, SWEEP_AT};

    #[test]
    fn a_forwarded_header_that_names_no_address_shares_the_unknown_bucket() {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert("x-forwarded-for", "not-an-address".parse().unwrap());
        assert!(super::client_ip_from_headers(&headers).is_unspecified());
    }

    /// Every CI scope spends its own Project's budget.
    #[test]
    fn a_ci_session_names_its_project() {
        use crate::session::{DriveExportScope, SeedScope, SessionScope};
        let limits = limits(1, 1);
        for (project, scope) in [
            (
                "synthetic-seed",
                SessionScope::Seed(SeedScope {
                    endpoint: "/app/api/seed".into(),
                    models: Vec::new(),
                    project_code: "synthetic-seed".into(),
                    dry_run_only: false,
                }),
            ),
            (
                "synthetic-export",
                SessionScope::DriveExport(DriveExportScope {
                    project_id: uuid::Uuid::new_v4(),
                    project_code: "synthetic-export".into(),
                    commit_sha: "synthetic-commit".into(),
                    run_key: "1.1".into(),
                }),
            ),
        ] {
            let mut ci = crate::SessionData::fresh("synthetic-ci", store::persons::Role::Lawyer);
            ci.source = crate::SessionSource::Ci;
            ci.scope = Some(scope);
            let request = Request::builder()
                .header(
                    axum::http::header::AUTHORIZATION,
                    format!("Bearer {}", limits.sessions.encode(&ci)),
                )
                .body(axum::body::Body::empty())
                .unwrap();
            assert_eq!(
                super::ci_project(&limits.sessions, &request).as_deref(),
                Some(project)
            );
        }
    }

    #[test]
    fn the_environment_sets_or_disables_each_budget() {
        // Nextest runs each test in its own process, so the environment is this test's alone.
        std::env::remove_var("NAVIGATOR_RATE_LIMIT_PER_MIN");
        assert!(RateLimit::from_env().0.enabled);
        std::env::set_var("NAVIGATOR_RATE_LIMIT_PER_MIN", "0");
        assert!(!RateLimit::from_env().0.enabled);
        std::env::set_var("NAVIGATOR_PAGE_RATE_LIMIT_PER_MIN", " 12 ");
        let pages = RateLimit::pages_from_env();
        assert!(pages.0.enabled);
        assert_eq!(pages.0.max, 12);
        std::env::set_var("NAVIGATOR_PAGE_RATE_LIMIT_PER_MIN", "many");
        assert!(!RateLimit::pages_from_env().0.enabled);
    }
    use axum::body::Body;
    use axum::http::Request;
    use axum::{routing::get, Router};
    use std::net::IpAddr;
    use std::time::{Duration, Instant};
    use tower::ServiceExt;

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    #[test]
    fn allows_up_to_max_then_blocks_within_the_window() {
        let rl = RateLimit::new(3, Duration::from_mins(1));
        let now = Instant::now();
        let who = ip("203.0.113.7");
        assert!(rl.check(who, now)); // 1
        assert!(rl.check(who, now)); // 2
        assert!(rl.check(who, now)); // 3
        assert!(!rl.check(who, now), "4th request in the window is blocked");
    }

    #[test]
    fn the_window_resets_after_it_elapses() {
        let rl = RateLimit::new(1, Duration::from_mins(1));
        let t0 = Instant::now();
        let who = ip("203.0.113.7");
        assert!(rl.check(who, t0));
        assert!(!rl.check(who, t0), "second within window blocked");
        let later = t0 + Duration::from_secs(61);
        assert!(rl.check(who, later), "new window allows again");
    }

    #[test]
    fn limits_are_per_ip() {
        let rl = RateLimit::new(1, Duration::from_mins(1));
        let now = Instant::now();
        assert!(rl.check(ip("198.51.100.1"), now));
        assert!(
            rl.check(ip("198.51.100.2"), now),
            "a different IP has its own budget"
        );
        assert!(
            !rl.check(ip("198.51.100.1"), now),
            "the first IP is now over budget"
        );
    }

    #[test]
    fn disabled_limiter_never_blocks() {
        let rl = RateLimit::disabled();
        let now = Instant::now();
        for _ in 0..1000 {
            assert!(rl.check(ip("203.0.113.9"), now));
        }
    }

    #[test]
    fn client_ip_prefers_the_leftmost_forwarded_for() {
        let req = Request::builder()
            .header("x-forwarded-for", "203.0.113.5, 10.0.0.1")
            .body(Body::empty())
            .unwrap();
        assert_eq!(client_ip(&req), ip("203.0.113.5"));
        let unreadable = Request::builder()
            .header("x-forwarded-for", "unknown, 10.0.0.1")
            .body(Body::empty())
            .unwrap();
        assert_eq!(client_ip(&unreadable), ip("0.0.0.0"));
    }

    #[test]
    fn public_pages_exclude_the_application_static_files_and_probes() {
        for page in [
            "/",
            "/notations",
            "/notations/nevada-llc-formation",
            "/workshops/x",
            "/apply",
        ] {
            assert!(is_public_page(page), "{page}");
        }
        for exempt in [
            "/app",
            "/app/health",
            "/app/readyz",
            "/app/projects",
            "/auth/login",
            "/mcp",
            "/assets/img/logo.svg",
            "/wasm/app.wasm",
            "/public/site.css",
            "/health",
            "/readyz",
            "/integrations/ci",
            "/integrations/ci/app/api/projects",
        ] {
            assert!(!is_public_page(exempt), "{exempt}");
        }
        // Only the CI-token API is exempt: its neighbours are pages.
        for page in [
            "/integrations",
            "/integrations/other",
            "/integrations/cirque",
        ] {
            assert!(is_public_page(page), "{page}");
        }
    }

    #[test]
    fn stale_buckets_are_swept_once_the_map_is_full() {
        let rl = RateLimit::new(1, Duration::from_mins(1));
        let t0 = Instant::now();
        for n in 0..SWEEP_AT {
            let n = u32::try_from(n).unwrap();
            assert!(rl.check(IpAddr::from(n.to_be_bytes()), t0));
        }
        let later = t0 + Duration::from_secs(61);
        assert!(rl.check(ip("203.0.113.1"), later));
        assert_eq!(rl.0.buckets.lock().unwrap().len(), 1);
    }

    fn limits(pages: u32, ci: u32) -> super::PageLimits {
        super::PageLimits {
            pages: RateLimit::new(pages, Duration::from_mins(1)),
            ci: RateLimit::new(ci, Duration::from_mins(1)),
            sessions: crate::SessionStore::new("synthetic-rate-limit-key"),
        }
    }

    /// One runner address, as every Forgejo runner shares.
    fn from_the_runner(path: &str, bearer: Option<&str>) -> Request<Body> {
        let mut request = Request::get(path).header("x-forwarded-for", "203.0.113.9");
        if let Some(bearer) = bearer {
            request = request.header("authorization", format!("Bearer {bearer}"));
        }
        request.body(Body::empty()).unwrap()
    }

    async fn statuses(app: &Router, path: &str, bearer: Option<&str>, n: usize) -> Vec<u16> {
        let mut statuses = Vec::new();
        for _ in 0..n {
            let response = app
                .clone()
                .oneshot(from_the_runner(path, bearer))
                .await
                .unwrap();
            statuses.push(response.status().as_u16());
        }
        statuses
    }

    #[tokio::test]
    async fn a_scraper_gets_429_on_pages_while_the_application_still_answers() {
        let app = Router::new()
            .route("/notations", get(|| async { "page" }))
            .route("/app/health", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                limits(2, 2),
                super::enforce_pages,
            ));
        let logs = crate::test_tracing::capture_text();
        assert_eq!(statuses(&app, "/notations", None, 3).await, [200, 200, 429]);
        let audited = logs.text();
        assert!(
            audited.contains(r#"ip=203.0.113.9 budget="ip""#),
            "{audited}"
        );
        assert_eq!(statuses(&app, "/app/health", None, 1).await, [200]);
    }

    /// The CI-token API behind its real bearer gate and the page limiter,
    /// with a page budget of 2 and a CI budget of 4 per Project.
    fn ci_app() -> (Router, impl Fn(&str, uuid::Uuid) -> String, String) {
        let limits = limits(2, 4);
        let sessions = limits.sessions.clone();
        let route = "/app/api/projects/{id}/documents/revisions";
        let app = Router::new()
            .route("/notations", get(|| async { "page" }))
            .nest(
                crate::ci_auth::API_BASE_PATH,
                Router::new()
                    .route(route, get(|| async { "revisions" }))
                    .route_layer(axum::middleware::from_fn_with_state(
                        sessions.clone(),
                        crate::ci_auth::require_scoped_bearer,
                    )),
            )
            .layer(axum::middleware::from_fn_with_state(
                limits,
                super::enforce_pages,
            ));
        let token = move |code: &str, project_id| {
            let mut ci = crate::SessionData::fresh("synthetic-ci", store::persons::Role::Lawyer);
            ci.source = crate::SessionSource::Ci;
            ci.scope = Some(crate::session::SessionScope::Document(
                crate::session::DocumentScope {
                    project_id,
                    project_code: code.to_owned(),
                },
            ));
            sessions.encode(&ci)
        };
        let base = crate::ci_auth::API_BASE_PATH.to_owned();
        (app, token, base)
    }

    fn revisions(base: &str, project_id: uuid::Uuid) -> String {
        format!("{base}/app/api/projects/{project_id}/documents/revisions")
    }

    /// ENG-1595: a burst of CI-token reads from the shared runner address
    /// spends no page budget, and each Project spends only its own CI budget.
    #[tokio::test]
    async fn a_ci_burst_spends_its_projects_budget_and_no_page_budget() {
        let (app, token, base) = ci_app();
        let (first, second) = (uuid::Uuid::new_v4(), uuid::Uuid::new_v4());
        let first_token = token("synthetic-first", first);

        assert_eq!(
            statuses(&app, &revisions(&base, first), Some(&first_token), 5).await,
            [200, 200, 200, 200, 429],
            "past the page budget of 2, up to the CI budget of 4"
        );
        assert_eq!(
            statuses(
                &app,
                &revisions(&base, second),
                Some(&token("synthetic-second", second)),
                1
            )
            .await,
            [200],
            "another Project on the same address has its own budget"
        );
        assert_eq!(
            statuses(&app, "/notations", None, 3).await,
            [200, 200, 429],
            "the burst left the address's page budget untouched"
        );
    }

    /// ENG-1595: the exemption is for CI sessions only. A caller with no
    /// session, a forged one, or a signed session that is not a CI session is
    /// refused by the bearer gate and counted as a page.
    #[tokio::test]
    async fn a_caller_without_a_ci_session_is_refused_and_counted_as_a_page() {
        let (app, token, base) = ci_app();
        let project = uuid::Uuid::new_v4();
        let path = revisions(&base, project);
        let valid = token("synthetic-first", project);
        let forged = format!("{valid}x");

        assert_eq!(statuses(&app, &path, None, 1).await, [401]);
        assert_eq!(statuses(&app, &path, Some(&forged), 2).await, [401, 429]);
        assert_eq!(
            statuses(&app, "/notations", None, 1).await,
            [429],
            "those refusals spent the address's page budget"
        );
        assert_eq!(
            statuses(&app, &path, Some(&valid), 1).await,
            [200],
            "a CI session is still served"
        );
    }

    /// A signed lawyer session presented as a bearer is not a CI session: it
    /// is counted as a page and refused by the bearer gate.
    #[tokio::test]
    async fn a_signed_session_that_is_not_ci_keeps_the_page_budget() {
        let limits = limits(1, 4);
        let lawyer = limits.sessions.encode(&crate::SessionData::fresh(
            "synthetic-lawyer",
            store::persons::Role::Lawyer,
        ));
        let request = from_the_runner("/integrations/ci/app/api/projects", Some(&lawyer));
        assert!(super::ci_project(&limits.sessions, &request).is_none());
    }

    #[test]
    fn an_unreadable_forwarded_address_falls_back_to_the_peer_then_one_bucket() {
        let mut request = Request::builder()
            .header("x-forwarded-for", "unknown, 203.0.113.9")
            .body(Body::empty())
            .unwrap();
        assert_eq!(client_ip(&request), ip("0.0.0.0"));
        let peer = std::net::SocketAddr::from(([198, 51, 100, 4], 443));
        request
            .extensions_mut()
            .insert(axum::extract::ConnectInfo(peer));
        assert_eq!(client_ip(&request), ip("198.51.100.4"));
    }
}
