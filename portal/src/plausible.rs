//! Plausible page analytics — a per-brand injection into the public page
//! shell, off unless a production deployment opts in with
//! [`PLAUSIBLE_ENABLED`]`=true`.
//!
//! Each brand face is its own Plausible site with its own script, so the
//! script id is compiled in per [`BrandKey`] by [`script_id`].
//!
//! The ids are the firm's, so the gate is the deployment: [`enabled_from`]
//! admits only an explicit `NAVIGATOR_ENVIRONMENT=production` whose matters
//! are not simulated and that sets [`PLAUSIBLE_ENABLED`]`=true`. The opt-in
//! keeps anyone else running this code from reporting to those sites, and it
//! keeps local runs, tests, KIND, and the staging ring
//! (a production profile carrying simulated matters) from counting visits
//! against the live dashboards. An unset `NAVIGATOR_ENVIRONMENT` resolves to
//! the production profile elsewhere, but not here: a bare `cargo run` is not
//! the firm's website.
//!
//! The snippet Plausible publishes is an async vendor script plus an inline
//! stub that queues calls and runs `plausible.init()`. The stub is served
//! instead as the first-party [`PLAUSIBLE_LOADER_HREF`], so it needs no nonce;
//! see [`PlausibleSite::script_tags`] for the ordering that makes that work.
//!
//! [`ConversionReporter`] is the second half: confirmed lead-generating
//! actions (a contact form, a client's "start" click) reported as Plausible
//! custom events over its server-side Events API, gated by the same
//! [`enabled_from`]. This exists because the browser-side snippet above only
//! ever fires page views, and at least one success path (the contact form)
//! redirects success and rejection to the same URL — no page view can stand
//! in for "this submission succeeded." The handler that saw the write commit
//! reports it directly, once, with no personal data in the event payload.

use std::net::IpAddr;
use std::time::Duration;

use views::brand::BrandKey;

/// The opt-in: `true` turns page views and conversion events on.
pub const PLAUSIBLE_ENABLED: &str = "PLAUSIBLE_ENABLED";

/// Plausible Cloud, which serves the script and receives the events.
pub const PLAUSIBLE_ORIGIN: &str = "https://plausible.io";

/// The first-party stub that queues calls until the vendor script arrives.
pub const PLAUSIBLE_LOADER_HREF: &str = "/public/js/plausible.js";

/// The goals the browser reports, as each site's Goals panel must name them:
/// a `tel:` click, a booking-link click (both fired by the loader),
/// Plausible's own outbound-link and form-submission events, which the
/// loader's `init()` turns on, and the [`MARKUP_GOALS`].
pub const BROWSER_GOALS: [&str; 7] = [
    "Phone: Clicked",
    "Booking: Clicked",
    "Outbound Link: Click",
    "Form: Submission",
    MARKUP_GOALS[0],
    MARKUP_GOALS[1],
    MARKUP_GOALS[2],
];

/// The funnel steps declared in page markup with `data-funnel-event`, which
/// the loader reports on click.
pub const MARKUP_GOALS: [&str; 3] = [
    webapp::notation_preview::FORM_VIEWED_GOAL,
    webapp::notation_preview::EDIT_CLICKED_GOAL,
    webapp::notation_preview::RUN_CLICKED_GOAL,
];

/// The Plausible script id (the `pa-…` stem of the snippet's script URL) for
/// `key`'s public site.
///
/// Not a secret: it ships in the HTML every visitor receives.
#[must_use]
pub const fn script_id(key: BrandKey) -> Option<&'static str> {
    match key {
        BrandKey::GuiebShook => Some("pa-CjqS6UQxwrqmMRdiG44m3"),
        BrandKey::Neon => Some("pa-dktgfAn-5R5ufpXARu6zb"),
        BrandKey::Vesta => Some("pa-0NXcwgtQALjMsqFs8YbfN"),
        BrandKey::DeleteYourData => Some("pa-h5nRTkQB8L0g9LJDlCctG"),
        BrandKey::Abhaya => Some("pa-VFh7XqWwYjyX-p1k26flH"),
        BrandKey::Daybridge => Some("pa-j2JWmqoBTNJPRb64xIZ2o"),
        BrandKey::Navigator | BrandKey::Signals | BrandKey::Cinch => None,
    }
}

/// Whether this deployment counts visits: an explicit production profile with
/// real (not simulated) matters that opted in. `get` reads the environment, so every shape
/// is unit-testable without mutating process state.
pub fn enabled_from<F: Fn(&str) -> Option<String>>(get: F) -> bool {
    let explicit_production =
        get(store::config::NAVIGATOR_ENVIRONMENT).as_deref() == Some("production");
    explicit_production
        && get(PLAUSIBLE_ENABLED).as_deref() == Some("true")
        && store::sample_matters_from(store::DeploymentEnvironment::Production, get) == Ok(false)
}

/// One brand's Plausible site, named by its script id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlausibleSite {
    script_id: Option<&'static str>,
}

impl PlausibleSite {
    /// `key`'s compiled site.
    #[must_use]
    pub const fn for_brand(key: BrandKey) -> Self {
        Self {
            script_id: script_id(key),
        }
    }

    /// A site with `script_id`, for tests that inject one on the request.
    #[must_use]
    pub const fn new(script_id: &'static str) -> Self {
        Self {
            script_id: Some(script_id),
        }
    }

    /// The two `<script>` elements that start analytics, for injection at the
    /// end of a public page's `<body>`: the first-party stub, then the vendor
    /// script. The stub carries the request's booking link as `data-booking`,
    /// so it can tell a booking click from any other outbound one.
    ///
    /// Both carry `defer`, and the order is load-bearing. Deferred classic
    /// scripts execute in document order, so the stub has defined
    /// `window.plausible` and queued `init()` before the vendor script runs
    /// and drains that queue — the guarantee Plausible's own snippet gets from
    /// an inline block after an `async` tag.
    #[must_use]
    pub fn script_tags(&self) -> String {
        let Some(script_id) = self.script_id else {
            return String::new();
        };
        format!(
            "<script src=\"{PLAUSIBLE_LOADER_HREF}\" data-booking=\"{booking}\" defer></script>\
             <script src=\"{PLAUSIBLE_ORIGIN}/js/{id}.js\" defer></script>",
            booking = webapp::html_escape::escape_attr(views::brand::consultation_url()),
            id = webapp::html_escape::escape_attr(script_id),
        )
    }
}

/// A confirmed lead-generating action worth a Plausible goal — named for
/// the string that appears in the dashboard's Goals panel.
///
/// Fired once, from the server, at the moment success is confirmed —
/// never from a page view. The contact flow redirects success and
/// rejection to the same `/contact/sent` URL, so a page view there cannot
/// stand in for "this submission succeeded"; only the handler that saw the
/// write commit knows that.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionGoal {
    ContactSubmitted,
    IntakeStarted,
}

impl ConversionGoal {
    /// The event name Plausible's Goals panel matches on.
    #[must_use]
    pub const fn event_name(self) -> &'static str {
        match self {
            Self::ContactSubmitted => webapp::lead_sources::CONTACT_GOAL,
            Self::IntakeStarted => webapp::lead_sources::INTAKE_GOAL,
        }
    }
}

/// Whether `key` has a real Plausible site behind it — the same
/// "unconfigured campaign" exclusion [`PlausibleSite::script_tags`] applies
/// to page views. A conversion for a brand with no page-view tracking would
/// be a goal with no dashboard to appear on.
fn has_configured_site(key: BrandKey) -> bool {
    !PlausibleSite::for_brand(key).script_tags().is_empty()
}

/// `key`'s fixed Plausible-registered domain: the property tied to its
/// [`script_id`], independent of whatever branding this request happens to
/// render under. A white-labeled deployment still reports Neon's own
/// script to Neon's own `neonlaw.com` dashboard, exactly as the compiled
/// script id table already does.
fn conversion_domain(key: BrandKey) -> &'static str {
    key.resolve_branding(&views::brand::DEFAULT_BRANDING)
        .primary_domain
}

/// Plausible's Events API rejects a request with no `User-Agent`. A
/// server-side beacon has no real browser behind it when the inbound
/// request somehow omitted one; this keeps the goal counting rather than
/// silently dropping.
const FALLBACK_USER_AGENT: &str = "Navigator/conversion-beacon";

/// A thin client over Plausible's server-side Events API
/// (`POST {origin}/api/event`) — the only way to record a conversion whose
/// success a page view cannot distinguish from failure. Cloned cheaply
/// (an `Arc`-backed [`reqwest::Client`] plus two small fields), so it lives
/// on [`crate::AppState`] and is shared across requests.
#[derive(Debug, Clone)]
pub struct ConversionReporter {
    origin: String,
    http: reqwest::Client,
    enabled: bool,
}

impl ConversionReporter {
    /// The reporter this deployment actually runs: pointed at Plausible
    /// Cloud, gated the same way page views are ([`enabled_from`]) so
    /// local runs, tests, KIND, and staging never post to the live
    /// dashboards.
    #[must_use]
    pub fn live() -> Self {
        Self::new(
            PLAUSIBLE_ORIGIN,
            enabled_from(|key| std::env::var(key).ok()),
        )
    }

    /// Build a reporter pointed at `origin` — a `wiremock` server in
    /// tests — firing whenever `enabled`, independent of the deployment
    /// environment.
    #[must_use]
    pub fn new(origin: impl Into<String>, enabled: bool) -> Self {
        Self {
            origin: origin.into(),
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .expect("reqwest client with a timeout builds"),
            enabled,
        }
    }

    /// Report `goal` for `key` at `path`, attributed to `ip`/`user_agent` so
    /// Plausible counts it against the same visit its page views did.
    ///
    /// A no-op when disabled or when `key` has no configured site — the
    /// brand-attribution and "unconfigured campaign" gates a caller would
    /// otherwise have to duplicate. Errors are logged, never surfaced: a
    /// conversion beacon must not fail the request that earned it.
    pub async fn record(
        &self,
        key: BrandKey,
        goal: ConversionGoal,
        path: &str,
        ip: IpAddr,
        user_agent: Option<&str>,
    ) {
        if !self.enabled || !has_configured_site(key) {
            return;
        }
        let domain = conversion_domain(key);
        let url = format!("https://{domain}{path}");
        let body = serde_json::json!({
            "name": goal.event_name(),
            "url": url,
            "domain": domain,
        });
        let sent = self
            .http
            .post(format!("{}/api/event", self.origin))
            .header("User-Agent", user_agent.unwrap_or(FALLBACK_USER_AGENT))
            .header("X-Forwarded-For", ip.to_string())
            .json(&body)
            .send()
            .await;
        match sent {
            Ok(response) if !response.status().is_success() => {
                tracing::warn!(
                    status = %response.status(),
                    domain,
                    event = goal.event_name(),
                    "plausible conversion beacon rejected"
                );
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    error = %error,
                    domain,
                    event = goal.event_name(),
                    "plausible conversion beacon failed"
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        conversion_domain, enabled_from, script_id, ConversionGoal, ConversionReporter,
        PlausibleSite, BROWSER_GOALS, MARKUP_GOALS, PLAUSIBLE_LOADER_HREF,
    };
    use views::brand::BrandKey;

    /// `enabled_from` end to end, over every shape the deployment environment
    /// can take. One injected lookup per row, rather than one test per case.
    #[test]
    fn only_an_opted_in_production_without_simulated_matters_is_enabled() {
        let env = "NAVIGATOR_ENVIRONMENT";
        let sim = "NAVIGATOR_SIMULATED_MATTERS";
        let on = "PLAUSIBLE_ENABLED";
        let cases: &[(&[(&str, &str)], bool)] = &[
            (&[(env, "production"), (sim, "false"), (on, "true")], true),
            (&[(env, "production"), (on, "true")], true),
            // Production alone is not consent: a fork's deployment stays dark.
            (&[(env, "production")], false),
            (&[(env, "production"), (on, "false")], false),
            (&[(env, "production"), (on, "1")], false),
            // Staging: the production profile over simulated matters.
            (&[(env, "production"), (sim, "true"), (on, "true")], false),
            (&[(env, "dev"), (on, "true")], false),
            // Unset is the local default and the test process, not the website.
            (&[(on, "true")], false),
            (&[], false),
            (&[(env, "production"), (sim, "yes"), (on, "true")], false),
        ];
        for (pairs, want) in cases {
            let got = enabled_from(|key| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_string())
            });
            assert_eq!(got, *want, "{pairs:?}");
        }
    }

    /// Every brand resolves a distinct, well-shaped script id — the one thing
    /// worth asserting about a table of compiled constants.
    #[test]
    fn every_brand_resolves_a_distinct_plausible_script_id() {
        let ids: Vec<_> = BrandKey::ALL
            .iter()
            .filter_map(|key| script_id(*key))
            .collect();
        for id in &ids {
            assert!(id.starts_with("pa-"), "{id}");
            assert!(
                id.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                "{id}"
            );
        }
        let unique: std::collections::HashSet<_> = ids.iter().collect();
        assert_eq!(ids.len(), unique.len(), "{ids:?}");
    }

    /// Stub first, vendor second, both deferred, neither inline.
    #[test]
    fn the_script_tags_are_the_stub_then_the_vendor_script() {
        let tags = PlausibleSite::new("pa-dktgfAn-5R5ufpXARu6zb").script_tags();
        assert!(
            tags.ends_with(
                " defer></script>\
                 <script src=\"https://plausible.io/js/pa-dktgfAn-5R5ufpXARu6zb.js\" defer></script>"
            ),
            "{tags}"
        );
        assert!(tags.find(PLAUSIBLE_LOADER_HREF).unwrap() < tags.find("plausible.io/js").unwrap());
    }

    /// The loader carries the request's booking link, so a click on it can
    /// be told from any other outbound link.
    #[test]
    fn the_loader_tag_carries_the_booking_url() {
        let tags = PlausibleSite::new("pa-test").script_tags();
        let booking = webapp::html_escape::escape_attr(views::brand::consultation_url());
        assert!(
            tags.starts_with(&format!(
                "<script src=\"{PLAUSIBLE_LOADER_HREF}\" data-booking=\"{booking}\" defer>"
            )),
            "{tags}"
        );
    }

    /// Every browser goal the dashboard is told to create is one the loader
    /// actually fires.
    #[test]
    fn the_loader_fires_every_browser_goal() {
        let loader = include_str!("../../server/public/js/plausible.js");
        for goal in BROWSER_GOALS
            .iter()
            .filter(|goal| !MARKUP_GOALS.contains(goal))
        {
            assert!(loader.contains(&format!("\"{goal}\"")), "{goal}");
        }
        assert!(
            loader.contains("dataset.funnelEvent"),
            "the markup goals' hook"
        );
        assert!(loader.contains("outboundLinks: true, formSubmissions: true"));
    }

    #[test]
    fn goal_names_match_the_dashboard_strings() {
        assert_eq!(
            ConversionGoal::ContactSubmitted.event_name(),
            "Contact: Submitted"
        );
        assert_eq!(
            ConversionGoal::IntakeStarted.event_name(),
            "Intake: Started"
        );
    }

    /// Every live brand reports to its own fixed, Plausible-registered
    /// domain — the property tied to its compiled script id — regardless
    /// of whatever branding a request happens to render under.
    #[test]
    fn each_brand_reports_its_own_fixed_registered_domain() {
        for (key, domain) in [
            (BrandKey::Navigator, "navigator.law"),
            (BrandKey::Neon, "neonlaw.com"),
            (BrandKey::DeleteYourData, "deleteyourdata.com"),
            (BrandKey::Vesta, "vestaestateplanning.com"),
            (BrandKey::Abhaya, "abhayaimmigration.com"),
            (BrandKey::GuiebShook, "guiebshook.com"),
            (BrandKey::Daybridge, "daybridgedivorce.com"),
            (BrandKey::Cinch, "cinchcompliance.com"),
            (BrandKey::Signals, "signals.law"),
        ] {
            assert_eq!(conversion_domain(key), domain, "{key:?}");
        }
    }

    #[tokio::test]
    async fn a_confirmed_conversion_posts_the_domain_event_and_no_personal_data() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/event"))
            .respond_with(ResponseTemplate::new(202))
            .expect(1)
            .mount(&server)
            .await;

        let reporter = ConversionReporter::new(server.uri(), true);
        reporter
            .record(
                BrandKey::Neon,
                ConversionGoal::ContactSubmitted,
                "/contact",
                "203.0.113.9".parse().unwrap(),
                Some("Mozilla/5.0 test-agent"),
            )
            .await;

        let requests = server
            .received_requests()
            .await
            .expect("request recording is on by default");
        let request = &requests[0];
        let body: serde_json::Value = serde_json::from_slice(&request.body).expect("json body");
        assert_eq!(body["name"], "Contact: Submitted");
        assert_eq!(body["domain"], "neonlaw.com");
        assert_eq!(body["url"], "https://neonlaw.com/contact");
        assert_eq!(
            body.as_object().unwrap().len(),
            3,
            "no field beyond name/url/domain: {body}"
        );
        assert_eq!(
            request.headers.get("x-forwarded-for").unwrap(),
            "203.0.113.9"
        );
        assert_eq!(
            request.headers.get("user-agent").unwrap(),
            "Mozilla/5.0 test-agent"
        );
    }

    /// A beacon Plausible rejects, or one that cannot be delivered, is logged
    /// and never fails the request that earned it.
    #[tokio::test]
    async fn a_rejected_or_undeliverable_beacon_is_swallowed() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/event"))
            .respond_with(ResponseTemplate::new(400))
            .expect(1)
            .mount(&server)
            .await;
        let ip = "203.0.113.9".parse().unwrap();
        let logs = crate::test_tracing::capture_text();
        ConversionReporter::new(server.uri(), true)
            .record(
                BrandKey::Neon,
                ConversionGoal::ContactSubmitted,
                "/contact",
                ip,
                None,
            )
            .await;
        // A closed loopback port: the send fails without leaving the host.
        ConversionReporter::new("http://127.0.0.1:9", true)
            .record(
                BrandKey::Neon,
                ConversionGoal::ContactSubmitted,
                "/contact",
                ip,
                None,
            )
            .await;
        let logged = logs.text();
        assert!(
            logged.contains("plausible conversion beacon rejected"),
            "{logged}"
        );
        assert!(logged.contains("400 Bad Request"), "{logged}");
        assert!(
            logged.contains("plausible conversion beacon failed"),
            "{logged}"
        );
        assert!(!logged.contains("203.0.113.9"));
    }

    #[tokio::test]
    async fn a_disabled_reporter_sends_nothing() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/event"))
            .respond_with(ResponseTemplate::new(202))
            .expect(0)
            .mount(&server)
            .await;

        let reporter = ConversionReporter::new(server.uri(), false);
        reporter
            .record(
                BrandKey::Neon,
                ConversionGoal::ContactSubmitted,
                "/contact",
                "203.0.113.9".parse().unwrap(),
                None,
            )
            .await;
    }

    #[test]
    fn a_site_without_a_script_adds_nothing_to_the_page() {
        let site = PlausibleSite { script_id: None };
        assert_eq!(site.script_tags(), "");
    }
}
