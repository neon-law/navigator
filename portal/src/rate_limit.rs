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
    buckets: Mutex<HashMap<IpAddr, Bucket>>,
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

    fn from_var(name: &str, default: u32) -> Self {
        match std::env::var(name) {
            Ok(raw) => match raw.trim().parse::<u32>() {
                Ok(0) | Err(_) => Self::disabled(),
                Ok(max) => Self::new(max, Duration::from_mins(1)),
            },
            Err(_) => Self::new(default, Duration::from_mins(1)),
        }
    }

    /// Record a request from `ip` at `now` and report whether it is within
    /// budget. Taking `now` explicitly keeps the window logic unit-testable
    /// without sleeping.
    fn check(&self, ip: IpAddr, now: Instant) -> bool {
        if !self.0.enabled {
            return true;
        }
        let mut buckets = self.0.buckets.lock().expect("rate-limit mutex poisoned");
        if buckets.len() >= SWEEP_AT {
            let window = self.0.window;
            buckets.retain(|_, b| now.duration_since(b.window_start) < window);
        }
        let bucket = buckets.entry(ip).or_insert(Bucket {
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
    if let Some(xff) = headers.get("x-forwarded-for").and_then(|v| v.to_str().ok()) {
        if let Some(first) = xff.split(',').next() {
            if let Ok(ip) = first.trim().parse::<IpAddr>() {
                return ip;
            }
        }
    }
    IpAddr::from([0, 0, 0, 0])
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

/// Paths [`enforce_pages`] counts: everything but the signed-in
/// application, the endpoints [`enforce`] already guards, static files, and
/// health probes (the load balancer and kubelet must always get through).
fn is_public_page(path: &str) -> bool {
    const EXEMPT: &[&str] = &["/app", "/auth", "/mcp", "/assets", "/wasm", "/public"];
    let under = |prefix: &str| {
        path == prefix
            || path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    };
    !EXEMPT.iter().any(|prefix| under(prefix)) && !matches!(path, "/health" | "/readyz")
}

/// Axum middleware for the whole router: [`enforce`] on public pages only,
/// with the page budget.
pub async fn enforce_pages(
    State(rl): State<RateLimit>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if is_public_page(req.uri().path()) {
        enforce(State(rl), req, next).await
    } else {
        Ok(next.run(req).await)
    }
}

/// Axum middleware: 429 once an IP exceeds its budget in the current
/// window. A pass-through when the limiter is disabled.
pub async fn enforce(
    State(rl): State<RateLimit>,
    req: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    if !rl.0.enabled {
        return Ok(next.run(req).await);
    }
    let ip = client_ip(&req);
    if rl.check(ip, Instant::now()) {
        return Ok(next.run(req).await);
    }
    tracing::warn!(
        target: "audit",
        event = "rate_limit.exceeded",
        ip = %ip,
        "rate limit: per-IP budget exceeded; returning 429",
    );
    let mut resp = Response::new(axum::body::Body::empty());
    *resp.status_mut() = StatusCode::TOO_MANY_REQUESTS;
    resp.headers_mut()
        .insert(header::RETRY_AFTER, header::HeaderValue::from_static("60"));
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::{client_ip, is_public_page, RateLimit, SWEEP_AT};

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
    use axum::http::{Request, StatusCode};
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
        ] {
            assert!(!is_public_page(exempt), "{exempt}");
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

    #[tokio::test]
    async fn a_scraper_gets_429_on_pages_while_the_application_still_answers() {
        let rl = RateLimit::new(2, Duration::from_mins(1));
        let app = Router::new()
            .route("/notations", get(|| async { "page" }))
            .route("/app/health", get(|| async { "ok" }))
            .layer(axum::middleware::from_fn_with_state(
                rl,
                super::enforce_pages,
            ));
        let request = |path: &str| {
            Request::get(path)
                .header("x-forwarded-for", "203.0.113.9")
                .body(Body::empty())
                .unwrap()
        };
        let mut statuses = Vec::new();
        for _ in 0..3 {
            statuses.push(
                app.clone()
                    .oneshot(request("/notations"))
                    .await
                    .unwrap()
                    .status(),
            );
        }
        assert_eq!(
            statuses,
            [
                StatusCode::OK,
                StatusCode::OK,
                StatusCode::TOO_MANY_REQUESTS
            ]
        );
        let health = app.oneshot(request("/app/health")).await.unwrap();
        assert_eq!(health.status(), StatusCode::OK);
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
