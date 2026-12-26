//! Brand-host resolution and canonical-host enforcement middleware.
//!
//! Every request's `Host:` header resolves to a [`views::brand::BrandKey`]
//! through the compiled registry's *launch gate*
//! ([`views::brand::admitted_brand_key`]). A host the gate admits passes
//! through with its resolved Brand when it is on the configured release tier.
//!
//! Registered is not admitted. A brand is compiled here — copy, mailbox,
//! hosts and all — long before its launch is approved, and
//! [`views::brand::BrandKey::LIVE`] is what separates the two. A host this
//! registry names for a brand that has not launched is answered `404` and is
//! never branded, never redirected, and never becomes the crawler base: see
//! [`views::brand::held_out_host`]. That refusal is what keeps this
//! admission set and the deploy render's (`cli::devx::ship`, which builds
//! certificates and Ingress rules from the same gate) from coming apart
//! again.
//!
//! The deployment's own configured host — `CANONICAL_HOST`, whatever
//! literal value that deployment names — also passes through as the default
//! brand even when it is not itself a registry entry, which is what keeps an
//! arbitrary test host or a not-yet-registered deployment host working.
//! Every other host is permanently redirected to the same path on the
//! configured host, except `/health`: kubelet and load-balancer probes
//! address a backend rather than its public hostname. When `CANONICAL_HOST`
//! is unset (the default), enforcement is a pass-through and every host still
//! resolves to its admitted brand (or the default brand for an unregistered
//! one) — useful for local development and integration tests. The launch
//! gate is *not* part of that pass-through: a held-out host is refused
//! whether or not `CANONICAL_HOST` is configured, because the gate is about
//! what this build may publish rather than about which host it prefers.
//!
//! When browser OAuth is configured, the callback origin is the firm's host:
//! the only host that serves the workspace (`/app`) and the CLI's sign-in
//! (`/auth/cli/…`). Every other host answers both `404`. Among registered Brand
//! hosts only [`model::brand_hosts::APP`] can be that origin. A brand host keeps
//! its client pages (`/portal`), session, and branded `/auth/login` page;
//! only its provider redirect (`/auth/login/{provider}`) detours through the
//! callback origin and is handed back (see [`crate::host_handoff`]). Any other
//! host's `/portal` and sign-in entry points redirect to the callback origin
//! before any authentication cookie is issued. That configured origin is also
//! admitted so canonical-host enforcement cannot bounce it back to a different
//! public host. Health probes remain exempt.
//!
//! Locally there is no DNS standing in for a second brand's real hostname, so
//! [`CanonicalHost`] also carries a *local port map*: a `BrandKey` a
//! developer reached by binding one of its own local ports (see
//! [`views::brand::BrandKey::local_port_env_var`]) resolves straight from the
//! `Host:` header's port, ahead of the ordinary hostname match. A browser or
//! `curl` sends the port it actually connected to in `Host:` whenever that
//! port is not the scheme default, so `localhost:<port>` alone is enough —
//! nothing here reads which socket accepted the connection.

use std::collections::BTreeMap;

use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Redirect, Response};

use views::brand::{admitted_brand_key, held_out_host, BrandKey};

#[derive(Clone)]
pub struct CanonicalHost {
    canonical: Option<String>,
    local_ports: BTreeMap<u16, BrandKey>,
    sign_in_origin: Option<url::Url>,
    slack_callback_host: Option<String>,
}

impl CanonicalHost {
    /// Build from `CANONICAL_HOST` and every registered key's local-port env
    /// var. Empty / unset `CANONICAL_HOST` disables redirect enforcement;
    /// an unset local-port var means that key has no local override.
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(
            std::env::var("CANONICAL_HOST")
                .ok()
                .filter(|s| !s.is_empty()),
        )
        .with_local_ports(local_brand_ports_from_lookup(|k| std::env::var(k).ok()))
        .with_slack_callback_host(std::env::var("NAVIGATOR_SLACK_CALLBACK_HOST").ok())
    }

    #[must_use]
    pub fn new(host: Option<String>) -> Self {
        Self {
            canonical: host.filter(|s| !s.is_empty()),
            local_ports: BTreeMap::new(),
            sign_in_origin: None,
            slack_callback_host: None,
        }
    }

    /// Attach the local port → brand overrides this deployment resolved.
    /// Chainable so [`Self::from_env`] composes cleanly and a test can build
    /// one directly from a literal map.
    #[must_use]
    pub fn with_local_ports(mut self, local_ports: BTreeMap<u16, BrandKey>) -> Self {
        self.local_ports = local_ports;
        self
    }

    fn with_slack_callback_host(mut self, host: Option<String>) -> Self {
        self.slack_callback_host = host.filter(|value| !value.is_empty());
        self
    }

    /// Browser sessions belong to the configured callback origin. Resolve it
    /// once when composing the router, independently of public brand hosts.
    #[must_use]
    pub(crate) fn with_sign_in_origin(mut self, callback: Option<&str>) -> Self {
        self.sign_in_origin = callback.and_then(|value| url::Url::parse(value).ok());
        self
    }

    pub(crate) fn is_sign_in_host(&self, host: &str) -> bool {
        let Some(origin) = &self.sign_in_origin else {
            return false;
        };
        let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
            return false;
        };
        origin
            .host_str()
            .is_some_and(|primary| primary.eq_ignore_ascii_case(authority.host()))
            && authority.port_u16().or(match origin.scheme() {
                "https" => Some(443),
                "http" => Some(80),
                _ => None,
            }) == origin.port_or_known_default()
    }

    /// Whether a sign-in may be handed back to `host` (a `Host:` value, port
    /// included): a live brand host on its default port, or one of this
    /// deployment's local brand listeners. Never the callback origin itself.
    #[must_use]
    pub fn is_handoff_host(&self, host: &str) -> bool {
        if self.is_sign_in_host(host) {
            return false;
        }
        if self.resolve_local_port(host).is_some() {
            return crate::host_handoff::is_loopback(host);
        }
        !host.contains(':')
            && !self.is_other_hosted_tier(host)
            && admitted_brand_key(host).is_some()
    }

    fn is_other_hosted_tier(&self, host: &str) -> bool {
        self.canonical()
            .and_then(model::brand_hosts::staging)
            .zip(model::brand_hosts::staging(host))
            .is_some_and(|(deployment, requested)| deployment != requested)
    }

    #[must_use]
    pub fn is_enforced(&self) -> bool {
        self.canonical.is_some()
    }

    /// The configured canonical hostname, if any. Public so other
    /// modules (e.g. the A2A agent card) can build absolute URLs that
    /// match the host the middleware redirects to.
    #[must_use]
    pub fn host(&self) -> Option<&str> {
        self.canonical.as_deref()
    }

    /// Every local port this deployment binds beyond the primary
    /// `PORT`, and the brand each one forces — what
    /// [`portal::hosting::run`](crate::hosting::run) binds additional
    /// listeners for.
    pub fn local_ports(&self) -> impl Iterator<Item = u16> + '_ {
        self.local_ports.keys().copied()
    }

    fn canonical(&self) -> Option<&str> {
        self.canonical.as_deref()
    }

    /// Resolve a brand straight from the `Host:` header's port, when that
    /// port is one of this deployment's local overrides. `None` when the
    /// header carries no port, or a port no override claims.
    fn resolve_local_port(&self, host_header: &str) -> Option<BrandKey> {
        let (_, port) = host_header.rsplit_once(':')?;
        let port: u16 = port.parse().ok()?;
        self.local_ports.get(&port).copied()
    }
}

/// Build the local port → brand map from any `key -> Option<value>` lookup.
/// The testable seam behind [`CanonicalHost::from_env`]: every registered
/// key without a set env var (including `Neon`, which has none) is simply
/// absent from the map.
fn local_brand_ports_from_lookup<F: Fn(&str) -> Option<String>>(get: F) -> BTreeMap<u16, BrandKey> {
    BrandKey::ALL
        .iter()
        .copied()
        .filter_map(|key| {
            let var = key.local_port_env_var()?;
            let port: u16 = get(var)?.parse().ok()?;
            Some((port, key))
        })
        .collect()
}

/// Whether `path` is the firm workspace (`/app` or beneath) or the CLI's
/// sign-in (`/auth/cli/…`): surfaces served only on the firm's host.
fn is_firm_host_only(path: &str) -> bool {
    crate::is_app_path(path) || path.starts_with("/auth/cli/")
}

/// Where a sign-in entry, `/app`, or the CLI's sign-in goes instead of being
/// served here. `None` serves the request.
fn sign_in_detour(cfg: &CanonicalHost, host: &str, uri: &axum::http::Uri) -> Option<Response> {
    // Configuration cannot move the workspace onto another Brand's domain.
    if is_firm_host_only(uri.path()) && model::brand_hosts::refuses_app(strip_port(host)) {
        return Some((StatusCode::NOT_FOUND, webapp::error_pages::not_found()).into_response());
    }
    let origin = cfg.sign_in_origin.as_ref()?;
    if cfg.is_sign_in_host(host) {
        return None;
    }
    let path = uri.path();
    // The workspace and `navigator site login` have one address: the firm's
    // host. A brand host such as `www.daybridgedivorce.com` is a client's
    // door, so its `/app` and `/auth/cli` say nothing rather than redirect.
    if is_firm_host_only(path) {
        return Some((StatusCode::NOT_FOUND, webapp::error_pages::not_found()).into_response());
    }
    let provider_entry = path.starts_with("/auth/login/");
    let login_entry = path == "/auth/login" || provider_entry;
    let workspace_entry = crate::is_workspace_path(path);
    let path_and_query = uri
        .path_and_query()
        .map_or("/", axum::http::uri::PathAndQuery::as_str);
    // A brand host keeps its client pages (`/portal`), its own session, and
    // its own sign-in page: a client of Vesta signs in on Vesta's host under
    // Vesta's name. Only the provider redirect detours through the callback
    // origin, the one redirect URI every provider knows, and is handed back
    // afterwards.
    if cfg.is_handoff_host(host) {
        return provider_entry
            .then(|| crate::host_handoff::brand_host_login_redirect(origin, host, path_and_query));
    }
    // Any other host signs in on the callback origin itself.
    if login_entry || workspace_entry {
        // Concatenate an origin with the existing absolute path. URL joining
        // would interpret a leading `//` as a new, untrusted authority.
        let target = format!("{}{path_and_query}", origin.origin().ascii_serialization());
        return Some(Redirect::to(&target).into_response());
    }
    None
}

fn domain_sale_response(cfg: &CanonicalHost, req: &Request) -> Response {
    if cfg.is_other_hosted_tier(views::brand::DOMAIN_SALE_HOST)
        || req.uri().path() != "/"
        || !matches!(*req.method(), Method::GET | Method::HEAD)
    {
        return StatusCode::NOT_FOUND.into_response();
    }
    let page = include_str!("../../neon/locales/en/domain-sale.html");
    axum::response::Html(if req.method() == Method::HEAD {
        ""
    } else {
        page
    })
    .into_response()
}

/// Axum middleware. Resolves the request's brand from its `Host:` header and
/// stashes it as a [`BrandKey`] request extension for `scope_branding` to
/// read; redirects an unregistered, non-canonical host when enforcement is
/// configured.
pub async fn resolve_brand_and_enforce_host(
    State(cfg): State<CanonicalHost>,
    mut req: Request,
    next: Next,
) -> Response {
    let raw_host = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok());
    // The sale host has no application routes, sessions or site chrome.
    if raw_host.is_some_and(|host| {
        let host = strip_port(host).trim_end_matches('.');
        let (apex, www) = model::brand_hosts::DELETE_YOUR_DEBT;
        host.eq_ignore_ascii_case(www) || host.eq_ignore_ascii_case(apex)
    }) {
        return domain_sale_response(&cfg, &req);
    }
    if let Some(callback_host) = cfg.slack_callback_host.as_deref() {
        let on_callback_host =
            raw_host.is_some_and(|host| host.eq_ignore_ascii_case(callback_host));
        let callback_path = req.uri().path() == crate::slack_interactivity::PATH;
        if on_callback_host && callback_path && req.method() == Method::POST {
            return next.run(req).await;
        }
        if on_callback_host || callback_path {
            return StatusCode::NOT_FOUND.into_response();
        }
    }
    // Health probes reach a pod or backend IP and therefore cannot promise
    // the public Host header. Redirecting them would mark every backend
    // unhealthy as soon as canonical-host enforcement is enabled. These are
    // the paths `k8s/base/web/web.yaml` dials.
    if matches!(req.uri().path(), "/app/health" | "/app/readyz") {
        return next.run(req).await;
    }
    // A registered host whose brand has not launched is refused here, before
    // anything downstream can brand the request, redirect it, or read its
    // `Host:` as an absolute base.
    //
    // `404` rather than a redirect to the default brand. A 301 from
    // `www.vestaestateplanning.com` publishes the association — it confirms
    // the unlaunched domain is the firm's, hands crawlers a permanent
    // redirect they cache and that has to be undone on launch day, and for
    // a not-yet-admitted practice, pointing its domain at the firm's site
    // is itself a form of holding out. A `404`
    // says nothing, which is the correct amount to say about a site that
    // does not exist yet.
    //
    // The local port map is checked first and wins: binding
    // `NAVIGATOR_LOCAL_VESTA_PORT` is a developer deliberately opening the
    // held-out brand on a port this process had to be told to listen on, and
    // it is the one door that is not public host admission. An operator who
    // sets that variable in a deployment has published the brand on purpose.
    if raw_host.is_some_and(|host| {
        let host_name = strip_port(host);
        cfg.resolve_local_port(host).is_none()
            && (held_out_host(host_name) || cfg.is_other_hosted_tier(host_name))
    }) {
        return (StatusCode::NOT_FOUND, webapp::error_pages::not_found()).into_response();
    }
    if let Some(detour) = raw_host.and_then(|host| sign_in_detour(&cfg, host, req.uri())) {
        return detour;
    }
    // The local port map takes the full authority — a bound local port
    // forces its brand regardless of hostname, since `localhost` (or any
    // other host a developer's resolver happens to answer for) claims no
    // entry in the compiled registry. Every other match strips the port:
    // the registry and `CANONICAL_HOST` both name real hostnames, which
    // never carry a port of their own.
    let resolved = raw_host.and_then(|host| {
        cfg.resolve_local_port(host).or_else(|| {
            let stripped = strip_port(host);
            admitted_brand_key(stripped).or_else(|| {
                (cfg.canonical() == Some(stripped) || cfg.is_sign_in_host(host))
                    .then_some(BrandKey::default())
            })
        })
    });
    // A live brand's naked domain 301s to that brand's own `www`, before the
    // deployment-wide canonical fallback below can claim it. A held-out
    // brand's apex never reaches here: it was refused above. That ordering is
    // the point: `CANONICAL_HOST` names one host for the whole deployment, so
    // letting it answer here would send `vestaestateplanning.com` to the
    // firm's site instead of Vesta's.
    //
    // GKE does not route the live apex here: DNS keeps it on the provider's
    // URL redirect service and certificate. Retaining the middleware branch
    // keeps direct and local requests canonical without putting the apex on
    // the deployment's Ingress or ManagedCertificate.
    if resolved.is_none() {
        if let Some(key) = raw_host
            .map(strip_port)
            .and_then(views::brand::admitted_brand_key_for_apex)
        {
            let path_and_query = req
                .uri()
                .path_and_query()
                .map_or_else(|| "/".to_string(), ToString::to_string);
            let target = format!("https://{}{path_and_query}", key.canonical_host());
            return match Uri::try_from(&target) {
                // 301 rather than 308: a naked marketing domain is a moved
                // address, not a promise about request methods, and 301 is
                // what the crawlers and link checkers reading it handle best.
                Ok(_) => {
                    (StatusCode::MOVED_PERMANENTLY, [(header::LOCATION, target)]).into_response()
                }
                Err(_) => (StatusCode::BAD_REQUEST, "invalid apex redirect").into_response(),
            };
        }
    }

    match (resolved, cfg.canonical()) {
        (Some(key), _) => {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            serve_brand(key, key.is_guieb_shook(), branding, req, next).await
        }
        (None, None) => {
            req.extensions_mut().insert(BrandKey::default());
            next.run(req).await
        }
        (None, Some(canonical)) => {
            let path_and_query = req
                .uri()
                .path_and_query()
                .map_or_else(|| "/".to_string(), ToString::to_string);
            let target = format!("https://{canonical}{path_and_query}");
            // Build a permanent redirect so caches learn.
            match Uri::try_from(&target) {
                Ok(_) => Redirect::permanent(&target).into_response(),
                Err(_) => (StatusCode::BAD_REQUEST, "invalid host redirect").into_response(),
            }
        }
    }
}

/// Answer a request on `key`'s own host as that brand. `own` says Guieb & Shook P.C. is the firm behind it.
///
/// `/privacy` and `/terms` publish Guieb & Shook P.C.'s own policy and terms.
/// Another firm's brand sends a reader to that firm's published page, or
/// answers 404 where it publishes none, rather than presenting Guieb &
/// Shook's documents as its own.
async fn serve_brand(
    key: BrandKey,
    own: bool,
    branding: &views::brand::Branding,
    mut req: Request,
    next: Next,
) -> Response {
    if !own {
        if let Some(response) = other_firm_legal_page(branding, req.uri().path()) {
            return response;
        }
    }
    req.extensions_mut().insert(key);
    next.run(req).await
}

/// The response for `/privacy` or `/terms` on a brand of another firm: a 302
/// to that firm's own published page, 404 when it publishes none, or `None`
/// (the in-app page) when the brand keeps the local path.
fn other_firm_legal_page(branding: &views::brand::Branding, path: &str) -> Option<Response> {
    let target = match path.trim_end_matches('/') {
        "/privacy" => branding.privacy_url,
        "/terms" => branding.terms_url,
        _ => return None,
    };
    // A brand that keeps the in-app page renders it as it is.
    if target == path.trim_end_matches('/') {
        return None;
    }
    Some(if target.starts_with("https://") {
        Redirect::to(target).into_response()
    } else {
        (StatusCode::NOT_FOUND, webapp::error_pages::not_found()).into_response()
    })
}

fn strip_port(host_header: &str) -> &str {
    host_header.split(':').next().unwrap_or(host_header)
}

#[cfg(test)]
mod tests {
    use super::{local_brand_ports_from_lookup, strip_port, CanonicalHost};
    use views::brand::BrandKey;

    /// The environment names the canonical host; an empty value disables it.
    /// Nextest runs each test in its own process, so the environment is this
    /// test's alone.
    #[test]
    fn from_env_reads_the_canonical_host_and_treats_empty_as_unset() {
        std::env::set_var("CANONICAL_HOST", "www.example.test");
        std::env::set_var("NAVIGATOR_SLACK_CALLBACK_HOST", "slack.example.test");
        let configured = CanonicalHost::from_env();
        assert_eq!(configured.host(), Some("www.example.test"));
        assert!(configured.is_enforced());
        std::env::set_var("CANONICAL_HOST", "");
        assert_eq!(CanonicalHost::from_env().host(), None);
    }

    #[test]
    fn the_sign_in_host_matches_the_callback_host_on_its_default_port() {
        let http = CanonicalHost::new(None)
            .with_sign_in_origin(Some("http://sign-in.example.test/auth/callback"));
        assert!(http.is_sign_in_host("sign-in.example.test"));
        assert!(http.is_sign_in_host("SIGN-IN.example.test:80"));
        assert!(!http.is_sign_in_host("sign-in.example.test:443"));
        assert!(!http.is_sign_in_host("not a host"));
        let unknown_scheme =
            CanonicalHost::new(None).with_sign_in_origin(Some("ftp://sign-in.example.test/"));
        assert!(!unknown_scheme.is_sign_in_host("sign-in.example.test"));
        assert!(!CanonicalHost::new(None).is_sign_in_host("sign-in.example.test"));
    }

    #[tokio::test]
    async fn domain_for_sale_serves_only_the_plain_offer() {
        use axum::body::{to_bytes, Body};
        use axum::http::{header, Method, Request, StatusCode};
        use axum::{middleware, Router};
        use tower::ServiceExt as _;

        let config = CanonicalHost::new(Some("www.example.test".into()))
            .with_sign_in_origin(Some("https://www.example.test/auth/callback"));
        assert!(!config.is_handoff_host("www.deleteyourdebt.com"));
        let app =
            Router::new()
                .fallback(StatusCode::NO_CONTENT)
                .layer(middleware::from_fn_with_state(
                    config,
                    super::resolve_brand_and_enforce_host,
                ));
        for (host, method, path, expected) in [
            ("www.deleteyourdebt.com", Method::GET, "/", StatusCode::OK),
            ("DELETEYOURDEBT.COM:443", Method::GET, "/", StatusCode::OK),
            ("www.deleteyourdebt.com", Method::HEAD, "/", StatusCode::OK),
            (
                "www.deleteyourdebt.com",
                Method::GET,
                "/auth/login",
                StatusCode::NOT_FOUND,
            ),
            (
                "www.deleteyourdebt.com",
                Method::GET,
                "/services",
                StatusCode::NOT_FOUND,
            ),
            (
                "www.deleteyourdebt.com",
                Method::POST,
                "/",
                StatusCode::NOT_FOUND,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method.clone())
                        .uri(path)
                        .header(header::HOST, host)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{host}{path}");
            let body = to_bytes(response.into_body(), 4096).await.unwrap();
            if method == Method::GET && expected == StatusCode::OK {
                let html = std::str::from_utf8(&body).unwrap();
                assert!(html.contains("deleteyourdebt.com is for sale for $2,000 USD"));
                assert!(html.contains(r#"href="mailto:nick@neonlaw.com">nick@neonlaw.com</a>"#));
                for tag in ["<link", "<style", "<script", "<img"] {
                    assert!(!html.contains(tag));
                }
            } else {
                assert!(body.is_empty());
            }
        }
    }

    #[tokio::test]
    async fn dedicated_slack_host_serves_only_the_callback_without_redirecting() {
        use axum::body::Body;
        use axum::http::{header, Method, Request, StatusCode};
        use axum::{middleware, Router};
        use tower::ServiceExt as _;

        let callback_host = "slack.example.test";
        let callback = crate::slack_interactivity::PATH;
        let config = CanonicalHost::new(Some("www.example.test".into()))
            .with_sign_in_origin(Some("https://www.example.test/auth/callback"))
            .with_slack_callback_host(Some(callback_host.into()));
        let app = Router::new()
            .fallback(|| async { StatusCode::NO_CONTENT })
            .layer(middleware::from_fn_with_state(
                config,
                super::resolve_brand_and_enforce_host,
            ));

        for (host, method, path, expected) in [
            (
                callback_host,
                Method::POST,
                callback,
                StatusCode::NO_CONTENT,
            ),
            (callback_host, Method::GET, callback, StatusCode::NOT_FOUND),
            (
                callback_host,
                Method::POST,
                "/integrations/slack/interactivity/other",
                StatusCode::NOT_FOUND,
            ),
            (callback_host, Method::GET, "/", StatusCode::NOT_FOUND),
            ("www.example.test", Method::GET, "/", StatusCode::NO_CONTENT),
            (
                "www.example.test",
                Method::POST,
                callback,
                StatusCode::NOT_FOUND,
            ),
            (
                "other.example.test",
                Method::POST,
                callback,
                StatusCode::NOT_FOUND,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(path)
                        .header(header::HOST, host)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{host}{path}");
        }
    }

    /// The workspace and the CLI's sign-in answer only on the firm's host.
    /// A brand host keeps its client pages and sign-in page, and every
    /// other host answers `/app` and `/auth/cli` with the same 404.
    #[tokio::test]
    async fn only_the_firm_host_serves_the_workspace_and_cli_sign_in() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use axum::{middleware, Router};
        use tower::ServiceExt as _;

        let firm = "www.example.test";
        let config = CanonicalHost::new(Some(firm.into()))
            .with_local_ports([(20_630, BrandKey::DeleteYourData)].into())
            .with_sign_in_origin(Some("https://www.example.test/auth/callback"));
        let app = Router::new()
            .fallback(|| async { StatusCode::NO_CONTENT })
            .layer(middleware::from_fn_with_state(
                config,
                super::resolve_brand_and_enforce_host,
            ));
        let brand = "localhost:20630";
        for (host, path, expected) in [
            (firm, "/app", StatusCode::NO_CONTENT),
            (firm, "/app/projects", StatusCode::NO_CONTENT),
            (firm, "/auth/cli/start", StatusCode::NO_CONTENT),
            (brand, "/app", StatusCode::NOT_FOUND),
            (brand, "/app/projects/example", StatusCode::NOT_FOUND),
            (brand, "/auth/cli/start", StatusCode::NOT_FOUND),
            (brand, "/auth/cli/whoami", StatusCode::NOT_FOUND),
            (brand, "/portal/projects", StatusCode::NO_CONTENT),
            (brand, "/auth/login", StatusCode::NO_CONTENT),
            (brand, "/app/health", StatusCode::NO_CONTENT),
            ("other.example.test", "/app/projects", StatusCode::NOT_FOUND),
            (
                "other.example.test",
                "/auth/cli/start",
                StatusCode::NOT_FOUND,
            ),
            // No sign-in detour applies, so the canonical host redirect answers.
            (
                "other.example.test",
                "/about",
                StatusCode::PERMANENT_REDIRECT,
            ),
        ] {
            let response = app
                .clone()
                .oneshot(
                    Request::get(path)
                        .header(header::HOST, host)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), expected, "{host}{path}");
        }
        // The redirect keeps the page the reader asked for.
        let moved = Request::get("/about?from=card")
            .header(header::HOST, "other.example.test")
            .body(Body::empty())
            .unwrap();
        let moved = app.oneshot(moved).await.unwrap();
        assert_eq!(
            moved.headers()[header::LOCATION],
            "https://www.example.test/about?from=card"
        );
    }

    /// Production: the workspace and CLI sign-in answer on the canonical
    /// host alone, and each production Brand keeps its portal pages.
    #[tokio::test]
    async fn production_serves_the_workspace_on_the_firm_host_and_portals_on_every_brand() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use axum::{middleware, Router};
        use tower::ServiceExt as _;

        let firm = "www.guiebshook.com";
        let config = CanonicalHost::new(Some(firm.into()))
            .with_sign_in_origin(Some(&format!("https://{firm}/auth/callback")));
        let app = Router::new()
            .fallback(|| async { StatusCode::NO_CONTENT })
            .layer(middleware::from_fn_with_state(
                config,
                super::resolve_brand_and_enforce_host,
            ));
        let call = |host: &'static str, path: &'static str| {
            let app = app.clone();
            async move {
                app.oneshot(
                    Request::get(path)
                        .header(header::HOST, host)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
            }
        };
        for path in ["/app/lawyer", "/auth/cli/start", "/portal/projects"] {
            assert_eq!(call(firm, path).await, StatusCode::NO_CONTENT, "{path}");
        }
        for (_, host) in views::brand::live_brand_hosts() {
            if host == firm {
                continue;
            }
            let portal = if views::brand::is_staging_host(host) {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::NO_CONTENT
            };
            assert_eq!(call(host, "/portal/projects").await, portal, "{host}");
            for path in ["/app/lawyer", "/auth/cli/start", "/auth/cli/whoami"] {
                assert_eq!(
                    call(host, path).await,
                    StatusCode::NOT_FOUND,
                    "{host}{path}"
                );
            }
        }
    }

    /// The workspace runs on a staging host or the production host. A callback set to
    /// another Brand's domain, or none at all, does not open another.
    #[tokio::test]
    async fn no_configuration_serves_the_workspace_on_a_practice_brand_host() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use axum::{middleware, Router};
        use tower::ServiceExt as _;

        for (key, host) in views::brand::live_brand_hosts() {
            let expected = if model::brand_hosts::APP.contains(&host) {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::NOT_FOUND
            };
            let callback = format!("https://{host}/auth/callback");
            for callback in [Some(callback.as_str()), None] {
                let config = CanonicalHost::new(Some(host.into())).with_sign_in_origin(callback);
                let app = Router::new()
                    .fallback(|| async { StatusCode::NO_CONTENT })
                    .layer(middleware::from_fn_with_state(
                        config,
                        super::resolve_brand_and_enforce_host,
                    ));
                let request = Request::get("/app/lawyer")
                    .header(header::HOST, host)
                    .body(Body::empty())
                    .unwrap();
                let status = app.oneshot(request).await.unwrap().status();
                assert_eq!(status, expected, "{} {callback:?}", key.as_str());
            }
        }
    }

    /// Staging serves both of its Brands, whichever its public host is. The
    /// workspace stays on that one host.
    #[tokio::test]
    async fn staging_serves_both_brands_and_one_workspace_from_either_host() {
        use axum::http::StatusCode;

        let hosts = [model::brand_hosts::NAVIGATOR.1, model::brand_hosts::NEON.1];
        for public in hosts {
            for host in hosts {
                let config = || {
                    CanonicalHost::new(Some(public.into()))
                        .with_sign_in_origin(Some(&format!("https://{public}/auth/callback")))
                };
                let home = route(config(), Some(host), "/").await.status();
                assert_eq!(home, StatusCode::NO_CONTENT, "{host} on {public}");
                let app = route(config(), Some(host), "/app/lawyer").await.status();
                assert_eq!(
                    app == StatusCode::NOT_FOUND,
                    host != public,
                    "{host} on {public}"
                );
            }
        }
    }

    #[tokio::test]
    async fn the_neon_public_pages_reach_the_router_without_sign_in() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use axum::{middleware, Router};
        use tower::ServiceExt as _;

        let host = views::brand::STAGING_HOST;
        let config = CanonicalHost::new(Some(host.into()))
            .with_sign_in_origin(Some(&format!("https://{host}/auth/callback")));
        let app = Router::new().fallback(|| async { StatusCode::OK }).layer(
            middleware::from_fn_with_state(config, super::resolve_brand_and_enforce_host),
        );
        for path in ["/", "/notations", "/lawyers"] {
            let response = app
                .clone()
                .oneshot(
                    Request::get(path)
                        .header(header::HOST, host)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{path}");
            assert!(!response.headers().contains_key(header::LOCATION), "{path}");
        }
    }

    // --- The apex redirect ------------------------------------------------

    /// Every brand's naked domain resolves to that brand, and to no other.
    ///
    /// The failure this guards is the one a single deployment-wide
    /// `CANONICAL_HOST` produces: `vestaestateplanning.com` sending a reader
    /// to the firm's site rather than Vesta's. A registry that mapped two
    /// brands to one apex, or a brand to another brand's apex, would do the
    /// same thing more quietly.
    #[test]
    fn each_apex_resolves_to_its_own_brand() {
        for (key, apex) in apexes() {
            let (name, host) = (key.as_str(), key.canonical_host());
            assert_eq!(
                views::brand::brand_key_for_apex(apex),
                Some(key),
                "{name} owns its apex {apex}"
            );
            assert!(
                host.ends_with(apex),
                "{name}'s canonical host {host} must sit under its own apex {apex}"
            );
        }
    }

    /// Every key with a naked domain of its own, and that domain. Brands on
    /// `neonlaw.com` subdomains have none.
    fn apexes() -> impl Iterator<Item = (BrandKey, &'static str)> {
        BrandKey::ALL
            .iter()
            .filter_map(|key| key.apex().map(|apex| (*key, apex)))
    }

    /// An apex is never also a served host.
    ///
    /// If it were, the same page would answer at two addresses — the
    /// duplicate-content problem that made "just add the apex to `hosts()`"
    /// the wrong fix.
    #[test]
    fn an_apex_is_never_a_served_host() {
        for (key, apex) in apexes() {
            let name = key.as_str();
            assert!(
                views::brand::registered_brand_key(apex).is_none(),
                "{name} serves its apex {apex} instead of redirecting it"
            );
            for host in key.hosts() {
                assert_ne!(
                    *host, apex,
                    "{name} lists its apex among the hosts it serves"
                );
            }
        }
    }

    /// Apexes are distinct across the registry, so no two brands can claim
    /// the same naked domain.
    #[test]
    fn no_two_brands_share_an_apex() {
        let mut seen: Vec<&str> = Vec::new();
        for (key, apex) in apexes() {
            let name = key.as_str();
            assert!(
                !seen.contains(&apex),
                "{name} repeats an apex already claimed: {apex}"
            );
            seen.push(apex);
        }
    }

    /// Case folding: a `Host:` header is not case-sensitive, and a crawler
    /// that sends one in mixed case must still be redirected rather than
    /// falling through to the deployment-wide canonical host.
    #[test]
    fn apex_lookup_ignores_host_case() {
        assert_eq!(
            views::brand::brand_key_for_apex("VestaEstatePlanning.com"),
            Some(BrandKey::Vesta)
        );
    }

    #[test]
    fn from_env_disabled_when_var_unset_or_empty() {
        assert!(!CanonicalHost::new(None).is_enforced());
        assert!(!CanonicalHost::new(Some(String::new())).is_enforced());
    }

    #[test]
    fn enabled_when_set() {
        assert!(CanonicalHost::new(Some("example.org".into())).is_enforced());
    }

    #[test]
    fn strip_port_removes_port_when_present() {
        assert_eq!(strip_port("example.org"), "example.org");
        assert_eq!(strip_port("example.org:443"), "example.org");
        assert_eq!(strip_port("localhost:3001"), "localhost");
    }

    /// A registered key whose local-port var is set contributes its
    /// port; `Neon`, which has no such var, never appears in the map
    /// however the lookup answers.
    #[test]
    fn local_brand_ports_from_lookup_reads_every_registered_var() {
        let map = local_brand_ports_from_lookup(|k| {
            (k == "NAVIGATOR_LOCAL_DELETE_YOUR_DATA_PORT").then(|| "20630".to_string())
        });
        assert_eq!(map.get(&20_630), Some(&BrandKey::DeleteYourData));
        assert_eq!(map.len(), 1, "Neon must not appear: {map:?}");
    }

    /// An unset, empty, or non-numeric value leaves that key out of the
    /// map entirely rather than panicking or defaulting to port 0.
    #[test]
    fn local_brand_ports_from_lookup_ignores_unset_or_unparsable_values() {
        assert!(local_brand_ports_from_lookup(|_| None).is_empty());
        assert!(local_brand_ports_from_lookup(|_| Some(String::new())).is_empty());
        assert!(local_brand_ports_from_lookup(|_| Some("not-a-port".into())).is_empty());
    }

    /// The full authority (with port) resolves through the local port map
    /// even though the bare host resolves through neither the registry nor
    /// `CANONICAL_HOST`; a port absent from the map falls through instead
    /// of matching by accident.
    #[test]
    fn resolve_local_port_matches_only_a_registered_port() {
        let cfg = CanonicalHost::new(None)
            .with_local_ports([(20_630, BrandKey::DeleteYourData)].into_iter().collect());
        assert_eq!(
            cfg.resolve_local_port("localhost:20630"),
            Some(BrandKey::DeleteYourData)
        );
        assert_eq!(cfg.resolve_local_port("localhost:20600"), None);
        assert_eq!(cfg.resolve_local_port("localhost"), None);
    }

    /// [`CanonicalHost::local_ports`] is what `hosting::run` binds beyond
    /// the primary port — every key in the map, and nothing else.
    #[test]
    fn local_ports_lists_every_configured_local_port() {
        let cfg = CanonicalHost::new(None)
            .with_local_ports([(20_630, BrandKey::DeleteYourData)].into_iter().collect());
        assert_eq!(cfg.local_ports().collect::<Vec<_>>(), vec![20_630]);
        assert!(CanonicalHost::new(None).local_ports().next().is_none());
    }

    #[test]
    fn another_brands_legal_page_redirects_off_site_or_is_absent() {
        use axum::http::{header, StatusCode};
        // Every registered brand keeps the in-app pages.
        for key in BrandKey::ALL {
            let branding = key.resolve_branding(&views::brand::DEFAULT_BRANDING);
            for path in ["/contact", "/privacy/", "/terms"] {
                let answer = super::other_firm_legal_page(branding, path);
                assert!(answer.is_none(), "{key:?} {path}");
            }
        }
        let elsewhere = views::brand::Branding {
            privacy_url: "https://firm.example.test/privacy",
            terms_url: "",
            ..views::brand::DEFAULT_BRANDING
        };
        let published = super::other_firm_legal_page(&elsewhere, "/privacy/").unwrap();
        assert_eq!(published.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            published.headers()[header::LOCATION],
            "https://firm.example.test/privacy"
        );
        let absent = super::other_firm_legal_page(&elsewhere, "/terms").unwrap();
        assert_eq!(absent.status(), StatusCode::NOT_FOUND);
    }

    /// Another firm's brand never serves Guieb & Shook's own policy: its reader goes to that firm's page.
    #[tokio::test]
    async fn another_firms_brand_never_serves_the_firms_own_policy() {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use axum::{middleware, routing::get, Router};
        use tower::ServiceExt as _;
        let other = views::brand::Branding {
            privacy_url: "https://firm.example.test/privacy",
            ..views::brand::DEFAULT_BRANDING
        };
        for (own, path, status) in [
            (false, "/privacy", StatusCode::SEE_OTHER),
            (false, "/about", StatusCode::OK),
            (true, "/privacy", StatusCode::OK),
        ] {
            let app = Router::new()
                .route(path, get(|| async { "in-app page" }))
                .layer(middleware::from_fn(move |req, next| async move {
                    super::serve_brand(BrandKey::GuiebShook, own, &other, req, next).await
                }));
            let asked = Request::get(path).body(Body::empty()).unwrap();
            let answer = app.oneshot(asked).await.unwrap();
            assert_eq!(answer.status(), status);
            assert_eq!(
                answer.headers().contains_key(header::LOCATION),
                status == StatusCode::SEE_OTHER
            );
        }
    }

    /// A request that names no path, as `CONNECT` does, lands on the home page,
    /// and a canonical host that is not a host redirects nobody.
    #[tokio::test]
    async fn a_redirect_without_a_path_or_a_usable_host_stays_well_formed() {
        use axum::http::{header, StatusCode};
        let (_, apex) = apexes().next().unwrap();
        let owner = views::brand::admitted_brand_key_for_apex(apex).unwrap();
        let config = CanonicalHost::new(Some("www.example.test".into()));
        for (host, target) in [
            (apex, format!("https://{}/", owner.canonical_host())),
            ("other.example.test", "https://www.example.test/".into()),
        ] {
            let moved = route(config.clone(), Some(host), "other.example.test:443").await;
            assert_eq!(moved.headers()[header::LOCATION], target, "{host}");
        }
        // An address that would outgrow a URI under the longer host is refused, not cut short.
        let long = format!("/{}", "a".repeat(65_525));
        for host in [apex, "other.example.test"] {
            let refused = route(config.clone(), Some(host), &long).await;
            assert_eq!(refused.status(), StatusCode::BAD_REQUEST, "{host}");
        }
        let broken = CanonicalHost::new(Some("not a host".into()));
        let refused = route(broken, Some("other.example.test"), "/about").await;
        assert_eq!(refused.status(), StatusCode::BAD_REQUEST);
    }

    async fn route(
        config: CanonicalHost,
        host: Option<&str>,
        path: &str,
    ) -> axum::response::Response {
        use axum::body::Body;
        use axum::http::{header, Request, StatusCode};
        use axum::{middleware, Router};
        use tower::ServiceExt as _;

        let app = Router::new()
            .fallback(|| async { StatusCode::NO_CONTENT })
            .layer(middleware::from_fn_with_state(
                config,
                super::resolve_brand_and_enforce_host,
            ));
        let mut request = Request::get(path);
        if let Some(host) = host {
            request = request.header(header::HOST, host);
        }
        app.oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn staging_refuses_production_brand_hosts_and_apexes() {
        use axum::http::StatusCode;

        for host in [
            "guiebshook.com",
            "www.guiebshook.com",
            "www.vestaestateplanning.com",
            "www.cinchcompliance.com",
            "deleteyourdebt.com",
            "www.deleteyourdebt.com",
        ] {
            let config = CanonicalHost::new(Some(views::brand::STAGING_HOST.into()));
            let response = route(config, Some(host), "/").await;
            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{host}");
        }
    }

    #[tokio::test]
    async fn enforcement_redirects_unknown_hosts_to_the_canonical_host_except_health_probes() {
        use axum::http::{header, StatusCode};

        let enforced = || CanonicalHost::new(Some("www.example.test".into()));
        let probe = route(enforced(), Some("10.0.0.7:8080"), "/app/readyz").await;
        assert_eq!(probe.status(), StatusCode::NO_CONTENT);
        let health = route(enforced(), None, "/app/health").await;
        assert_eq!(health.status(), StatusCode::NO_CONTENT);

        let moved = route(enforced(), Some("unknown.example.org"), "/blog?page=2").await;
        assert_eq!(moved.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            moved.headers()[header::LOCATION],
            "https://www.example.test/blog?page=2"
        );
        let hostless = route(enforced(), None, "/").await;
        assert_eq!(
            hostless.headers()[header::LOCATION],
            "https://www.example.test/"
        );

        let canonical = route(enforced(), Some("www.example.test:443"), "/").await;
        assert_eq!(canonical.status(), StatusCode::NO_CONTENT);
        let open = route(CanonicalHost::new(None), Some("unknown.example.org"), "/").await;
        assert_eq!(open.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn a_launched_brand_apex_moves_permanently_to_its_own_www_host() {
        use axum::http::{header, StatusCode};

        let launched: Vec<_> = apexes()
            .filter(|(_, apex)| views::brand::admitted_brand_key_for_apex(apex).is_some())
            .collect();
        for (key, apex) in launched {
            let response = route(
                CanonicalHost::new(Some("www.example.test".into())),
                Some(apex),
                "/about?ref=apex",
            )
            .await;
            assert_eq!(response.status(), StatusCode::MOVED_PERMANENTLY, "{apex}");
            assert_eq!(
                response.headers()[header::LOCATION],
                format!("https://{}/about?ref=apex", key.canonical_host())
            );
        }
    }

    #[tokio::test]
    async fn a_local_port_opens_its_brand_and_other_hosts_sign_in_on_the_callback_origin() {
        use axum::http::{header, StatusCode};

        let local = CanonicalHost::new(Some("www.example.test".into())).with_local_ports(
            [(20_630, BrandKey::DeleteYourData), (20_631, BrandKey::Neon)]
                .into_iter()
                .collect(),
        );
        let served = route(local.clone(), Some("localhost:20630"), "/").await;
        assert_eq!(served.status(), StatusCode::NO_CONTENT);
        // Another firm's brand keeps the in-app terms while it names no page of its own.
        let terms = route(local, Some("localhost:20631"), "/terms").await;
        assert_eq!(terms.status(), StatusCode::NO_CONTENT);

        let signing = || {
            CanonicalHost::new(Some("www.example.test".into()))
                .with_sign_in_origin(Some("https://www.example.test/auth/callback"))
        };
        let detour = route(
            signing(),
            Some("other.example.test"),
            "/auth/login?next=%2Fapp",
        )
        .await;
        assert_eq!(detour.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            detour.headers()[header::LOCATION],
            "https://www.example.test/auth/login?next=%2Fapp"
        );
        let home = route(signing(), Some("www.example.test"), "/auth/login").await;
        assert_eq!(home.status(), StatusCode::NO_CONTENT);
    }
}
