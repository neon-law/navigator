//! Anonymous lead capture for the firm's public pages.
//!
//! Stores inquiries before account creation. Public page middleware issues the
//! CSRF token, and the write route enforces the rate limit.

use axum::{
    extract::{DefaultBodyLimit, Extension, Form, Request, State},
    http::StatusCode,
    middleware::{from_fn_with_state, Next},
    response::{IntoResponse, Redirect, Response},
    routing::post,
    Router,
};
use chrono::Utc;
use serde::Deserialize;
use tower_cookies::Cookies;
use views::brand::{is_vesta_plan_path, BrandKey, VESTA_APPLE_PLAN_PATH};

use crate::{password_reset, rate_limit::RateLimit, AppState, SessionStore};

/// The dedicated double-submit cookie used by every public lead form.
pub const LEAD_CSRF_COOKIE_NAME: &str = "navigator_lead_csrf";

/// How long a form must have been open before a submission without an hCaptcha
/// token is accepted: a visitor without scripts cannot solve the challenge.
const SCRIPTLESS_MIN_DWELL_SECS: i64 = 4;

/// Allow URL-encoded Unicode intake answers alongside the verification token.
pub const MAX_BODY_BYTES: usize = 16 * 1024;

#[derive(Debug, Deserialize)]
struct LeadForm {
    #[serde(default)]
    email: String,
    #[serde(default)]
    phone: String,
    #[serde(default)]
    sms_consent: Option<String>,
    #[serde(default)]
    call_consent: Option<String>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    concern: String,
    #[serde(default)]
    website: String,
    #[serde(default, alias = "_csrf")]
    csrf_token: String,
    #[serde(default)]
    source_path: String,
    #[serde(default)]
    consent_version: String,
    #[serde(default, rename = "h-captcha-response")]
    hcaptcha_response: String,
    #[serde(default)]
    form_started: String,
}

impl LeadForm {
    fn contact_answers(&self) -> Option<store::leads::LeadIntake<'_>> {
        let name = self.name.trim();
        let concern = self.concern.trim();
        if [(name, 120), (concern, 600)]
            .iter()
            .any(|(value, limit)| value.is_empty() || value.chars().count() > *limit)
        {
            return None;
        }
        Some(store::leads::LeadIntake {
            submission_key: store::assets::sha256_hex(self.csrf_token.as_bytes()),
            concern,
            details: store::leads::LeadIntakeDetails::Contact { name },
        })
    }
}

/// Build the anonymous lead write route with its own rate-limit boundary and
/// bounded request body.
pub fn routes(rate_limit: RateLimit) -> Router<AppState> {
    Router::new()
        .route("/leads", post(submit))
        .merge(crate::lead_confirm::routes())
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .route_layer(from_fn_with_state(rate_limit, crate::rate_limit::enforce))
}

mod private_estate_plan;
pub use private_estate_plan::private_estate_plan_router;

/// Mint the page's double-submit token and carry the token plus source path
/// into the server function that renders the form.
pub async fn inject_page_context(
    State((sessions, secure_cookies)): State<(SessionStore, bool)>,
    mut req: Request,
    next: Next,
) -> Response {
    let Some(cookies) = req.extensions().get::<Cookies>().cloned() else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            webapp::error_pages::server_error(),
        )
            .into_response();
    };
    let csrf_token =
        password_reset::mint_csrf_with(&sessions, secure_cookies, &cookies, LEAD_CSRF_COOKIE_NAME);
    let source_path = req.uri().path().to_string();
    let hcaptcha_sitekey = crate::hcaptcha::CONFIGURED
        .as_ref()
        .map(|keys| keys.sitekey().to_string());
    let form_started = hcaptcha_sitekey
        .as_ref()
        .map(|_| mint_form_started(&sessions, &csrf_token, Utc::now()))
        .unwrap_or_default();
    req.extensions_mut()
        .insert(webapp::lead_capture::LeadCaptureContext {
            submit_path: is_vesta_plan_path(&source_path).then(|| source_path.clone()),
            source_path,
            hcaptcha_sitekey,
            form_started,
            csrf_token,
        });
    next.run(req).await
}

async fn submit(
    State(state): State<AppState>,
    Extension(brand): Extension<BrandKey>,
    uri: axum::http::Uri,
    cookies: Cookies,
    headers: axum::http::HeaderMap,
    form: Result<Form<LeadForm>, axum::extract::rejection::FormRejection>,
) -> Response {
    let Ok(Form(form)) = form else {
        audit(brand, "/leads", "none", "rejected_form");
        return neutral_redirect();
    };

    let source_path = submission_source(uri.path(), &form.source_path);
    let contact_intake = brand == BrandKey::GuiebShook && source_path == "/contact";
    let signals_beta = brand == BrandKey::Signals && source_path == "/";
    if let Some(response) = reject_invalid_submission(
        &state,
        brand,
        &cookies,
        &headers,
        &form,
        &source_path,
        contact_intake || signals_beta || is_vesta_plan_path(&source_path),
    )
    .await
    {
        return response;
    }
    let email = form.email.trim();
    let phone = if signals_beta { "" } else { form.phone.trim() };
    let sms_requested = form.sms_consent.as_deref() == Some("on");
    let phone = (!phone.is_empty()).then(|| phone.to_string());
    let sms_opt_in = sms_requested && phone.is_some();
    let call_opt_in = form.call_consent.as_deref() == Some("on") && phone.is_some();
    let event_time = Utc::now();
    let new_lead = store::leads::NewLead {
        email: email.to_string(),
        phone: phone.clone(),
        brand_key: brand.as_str().to_string(),
        source_path: source_path.clone(),
        consent_version: form.consent_version.clone(),
        consented_at: event_time,
    };
    let site_name = brand
        .resolve_branding(&views::brand::DEFAULT_BRANDING)
        .firm
        .site_name;
    let consent_event = store::leads::NewConsentEvent {
        consented_at: event_time,
        phone,
        source_path: source_path.clone(),
        sms_consent_version: webapp::lead_capture::server_sms_consent_version(site_name),
        sms_policy_version: webapp::lead_capture::SMS_POLICY_VERSION.to_string(),
        sms_opt_in,
        call_consent_version: webapp::lead_capture::server_call_consent_version(site_name),
        call_opt_in,
    };
    let saved = if contact_intake {
        let Some(answers) = form.contact_answers() else {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                "Please go back and check your name and inquiry.",
            )
                .into_response();
        };
        store::leads::record_intake(&new_lead, &consent_event, &answers).await
    } else {
        store::leads::record_consent_event(&state.application_store, &new_lead, &consent_event)
            .await
    };
    match saved {
        Ok(lead) => {
            cookies.add(password_reset::csrf_cookie_with_ttl(
                LEAD_CSRF_COOKIE_NAME,
                String::new(),
                secure_cookies(&state),
                0,
            ));
            let lead_id = lead.id.to_string();
            audit(brand, &source_path, &lead_id, "accepted");
            if !contact_intake && !signals_beta {
                crate::lead_confirm::spawn_send(state.clone(), lead.id, lead.email.clone());
            }
            record_conversion(&state, brand, &source_path, &headers, &lead_id, sms_opt_in).await;
        }
        Err(error) => {
            tracing::error!(error = %error, brand = brand.as_str(), source_path = %source_path, "lead submission failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }
    neutral_redirect()
}

async fn record_conversion(
    state: &AppState,
    brand: BrandKey,
    source_path: &str,
    headers: &axum::http::HeaderMap,
    lead_id: &str,
    sms_opt_in: bool,
) {
    telemetry::record_funnel_event(telemetry::FunnelEvent::LeadCaptured {
        lead_id,
        brand: brand.as_str(),
        source_path,
        sms_consent: sms_opt_in,
    });
    if source_path == VESTA_APPLE_PLAN_PATH {
        return;
    }
    state
        .plausible_conversions
        .record(
            brand,
            crate::plausible::ConversionGoal::ContactSubmitted,
            source_path,
            crate::rate_limit::client_ip_from_headers(headers),
            headers
                .get(axum::http::header::USER_AGENT)
                .and_then(|value| value.to_str().ok()),
        )
        .await;
}

async fn reject_invalid_submission(
    state: &AppState,
    brand: BrandKey,
    cookies: &Cookies,
    headers: &axum::http::HeaderMap,
    form: &LeadForm,
    source_path: &str,
    show_validation: bool,
) -> Option<Response> {
    let reject = |reason: &str, message: &'static str| {
        audit(brand, source_path, "none", reason);
        if show_validation {
            (StatusCode::UNPROCESSABLE_ENTITY, message).into_response()
        } else {
            neutral_redirect()
        }
    };
    if !password_reset::verify_csrf_with(
        &state.sessions,
        cookies,
        &form.csrf_token,
        LEAD_CSRF_COOKIE_NAME,
    ) {
        return Some(reject(
            "rejected_csrf",
            "Your intake form expired. Reopen the intake page and send it again.",
        ));
    }
    if !form.website.trim().is_empty() {
        audit(brand, source_path, "none", "rejected_honeypot");
        return Some(neutral_redirect());
    }
    if !captcha_passes(state, headers, form).await {
        return Some(reject(
            "rejected_captcha",
            "Please go back, complete the verification, and send your intake again.",
        ));
    }

    let email = form.email.trim();
    let phone = form.phone.trim();
    if !valid_email(email)
        || !valid_phone(phone)
        || form.consent_version.trim().is_empty()
        || source_path == "/leads"
    {
        return Some(reject(
            "rejected_validation",
            "Please go back and check your email address and phone number.",
        ));
    }

    None
}

/// Whether the submission passes hCaptcha. Always true when the deployment
/// has not configured it. A submission without a token comes from a browser
/// that ran no scripts; it passes only with its own form's signed start time,
/// held open for [`SCRIPTLESS_MIN_DWELL_SECS`] and no longer than the CSRF
/// token lives.
async fn captcha_passes(
    state: &AppState,
    headers: &axum::http::HeaderMap,
    form: &LeadForm,
) -> bool {
    match state.hcaptcha.as_deref() {
        Some(_) if form.hcaptcha_response.trim().is_empty() => scriptless_dwell_passes(
            &state.sessions,
            &form.form_started,
            &form.csrf_token,
            Utc::now(),
        ),
        Some(hcaptcha) => {
            let client_ip = crate::rate_limit::client_ip_from_headers(headers);
            hcaptcha
                .verify(&form.hcaptcha_response, Some(client_ip))
                .await
        }
        None => true,
    }
}

fn mint_form_started(
    sessions: &SessionStore,
    csrf_token: &str,
    now: chrono::DateTime<Utc>,
) -> String {
    sessions.encode_signed_bytes(format!("{}:{csrf_token}", now.timestamp()).as_bytes())
}

fn scriptless_dwell_passes(
    sessions: &SessionStore,
    form_started: &str,
    csrf_token: &str,
    now: chrono::DateTime<Utc>,
) -> bool {
    let Some(payload) = sessions
        .decode_signed_bytes(form_started)
        .and_then(|bytes| String::from_utf8(bytes).ok())
    else {
        return false;
    };
    let Some((started, bound)) = payload.split_once(':') else {
        return false;
    };
    let Ok(started) = started.parse::<i64>() else {
        return false;
    };
    let held = now.timestamp() - started;
    bound == csrf_token
        && (SCRIPTLESS_MIN_DWELL_SECS..=password_reset::TOKEN_TTL_MINUTES * 60).contains(&held)
}

fn neutral_redirect() -> Response {
    Redirect::to("/contact/sent").into_response()
}

fn secure_cookies(state: &AppState) -> bool {
    crate::secure_cookies(state)
}

fn valid_email(email: &str) -> bool {
    email.len() <= 254 && email.contains('@')
}

fn valid_phone(phone: &str) -> bool {
    phone.chars().count() <= 32
        && phone
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '(' | ')'))
}

fn submission_source(endpoint: &str, reported_path: &str) -> String {
    if is_vesta_plan_path(endpoint) {
        return endpoint.to_owned();
    }
    let path = reported_path.trim();
    if matches!(
        path,
        "/" | "/contact" | "/navigator" | "/lawyers" | "/services"
    ) {
        path.to_string()
    } else {
        "/leads".to_string()
    }
}

fn audit(brand: BrandKey, source_path: &str, lead_id: &str, outcome: &str) {
    tracing::info!(
        target: "audit",
        lead_id,
        brand = brand.as_str(),
        source_path,
        outcome,
        "lead submission"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    use axum::{body::Body, http::Request as HttpRequest, Router};
    use std::time::Duration;
    use tower::ServiceExt;
    use tower_cookies::CookieManagerLayer;
    use wiremock::matchers::{body_string_contains, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const CONSENT: &str = "By sending this, you agree that Neon Law may email you about this inquiry. Sending it does not make you a client, and nothing on this page is legal advice. See our Privacy Policy.";
    fn encoded(fields: &[(&str, &str)]) -> String {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        serializer.extend_pairs(fields.iter().copied());
        serializer.finish()
    }

    fn csrf_cookie(sessions: &SessionStore, token: &str) -> String {
        sessions.encode_signed_bytes(token.as_bytes())
    }

    async fn test_app(
        db: store::application_store::ApplicationStore,
        rate_limit: RateLimit,
    ) -> (Router, SessionStore) {
        test_app_with_state(crate::test_support::app_state(db).await, rate_limit)
    }

    /// Like [`test_app`], but the caller supplies (and can therefore
    /// override, e.g. `plausible_conversions`) the full [`AppState`].
    fn test_app_with_state(state: AppState, rate_limit: RateLimit) -> (Router, SessionStore) {
        let sessions = state.sessions.clone();
        let router = Router::new()
            .merge(routes(rate_limit))
            .layer(axum::middleware::from_fn(
                |mut req: Request, next: Next| async move {
                    if req.extensions().get::<BrandKey>().is_none() {
                        req.extensions_mut().insert(BrandKey::Neon);
                    }
                    next.run(req).await
                },
            ))
            .layer(CookieManagerLayer::new())
            .with_state(state);
        (router, sessions)
    }

    fn request(body: String, cookie: Option<String>) -> HttpRequest<Body> {
        let mut builder = HttpRequest::builder()
            .method("POST")
            .uri("/leads")
            .header("content-type", "application/x-www-form-urlencoded");
        if let Some(cookie) = cookie {
            builder = builder.header("cookie", format!("{LEAD_CSRF_COOKIE_NAME}={cookie}"));
        }
        builder.body(Body::from(body)).unwrap()
    }

    fn body(token: &str, email: &str, phone: &str, sms: bool) -> String {
        let mut fields = vec![
            ("email", email),
            ("phone", phone),
            ("website", ""),
            ("csrf_token", token),
            ("source_path", "/services"),
            ("consent_version", CONSENT),
        ];
        if sms {
            fields.push(("sms_consent", "on"));
        }
        encoded(&fields)
    }

    #[test]
    fn source_path_accepts_only_routes_that_mount_the_lead_form() {
        for path in ["/", "/contact", "/navigator", "/lawyers", "/services"] {
            assert_eq!(submission_source("/leads", path), path);
        }

        for path in [
            views::brand::VESTA_PLAN_PATH,
            views::brand::VESTA_APPLE_PLAN_PATH,
        ] {
            assert_eq!(submission_source("/leads", path), "/leads");
            assert_eq!(submission_source(path, "/services"), path);
        }
        for path in [
            "/client-name",
            "/services?utm_source=campaign",
            "/services/client@example.com",
        ] {
            assert_eq!(
                submission_source("/leads", path),
                "/leads",
                "browser-selected source path must not enter a lead or telemetry record: {path}"
            );
        }
    }

    #[tokio::test]
    async fn guieb_shook_saves_contact_without_sending_a_sign_in_link() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            store::test_support::seed_firm_with_new_brand(&db, "guieb-shook").await;
            let email = std::sync::Arc::new(crate::email::CapturingEmail::new());
            let mut state = crate::test_support::app_state(db.clone()).await;
            state.email = email.clone();
            let (app, sessions) = test_app_with_state(state, RateLimit::disabled());
            let token = "synthetic-contact-token";
            let address = "visitor@example.test";
            let submitted_name = "contact-fixture-01";
            let fields = [
                ("email", address),
                ("source_path", "/contact"),
                ("consent_version", CONSENT),
                ("csrf_token", token),
                ("name", submitted_name),
                ("concern", "Review a business agreement"),
            ];
            let mut req = request(encoded(&fields), Some(csrf_cookie(&sessions, token)));
            req.extensions_mut().insert(BrandKey::GuiebShook);
            let response = app.oneshot(req).await.unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(response.headers()["location"], "/contact/sent");
            let leads = store::leads::list(&db).await.unwrap();
            assert_eq!(leads.len(), 1);
            assert!(leads[0].person_id.is_none());
            assert!(store::persons::find_by_email_ci(&db, address)
                .await
                .unwrap()
                .is_none());
            tokio::task::yield_now().await;
            assert!(email.captured().is_empty());

            let reviewer = uuid::Uuid::now_v7();
            let role = store::persons::Role::Owner;
            let intake = store::leads::intake_history(leads[0].id, reviewer, role)
                .await
                .unwrap();
            assert_eq!(intake.len(), 1);
            assert!(intake[0]
                .summary
                .contains("Inquiry: Review a business agreement"));
            let converted = store::leads::convert_for_reviewer(&db, leads[0].id, reviewer, role)
                .await
                .unwrap();
            let person = store::persons::find_by_email_ci(&db, address)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(converted.person_id, Some(person.id));
            assert_eq!(person.name, submitted_name);
            assert!(!person.email_confirmed);
        })
        .await;
    }

    #[tokio::test]
    async fn accepts_a_lead_without_creating_a_person() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
            let token = "lead-csrf";
            let response = app
                .oneshot(request(
                    body(token, "visitor@example.com", "", false),
                    Some(csrf_cookie(&sessions, token)),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert_eq!(response.headers()["location"], "/contact/sent");
            let leads = store::leads::list(&db).await.unwrap();
            assert_eq!(leads.len(), 1);
            assert_eq!(leads[0].email_lower, "visitor@example.com");
            assert!(store::persons::find_by_email_ci(&db, "visitor@example.com")
                .await
                .unwrap()
                .is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn signals_beta_saves_an_email_without_phone_consent_or_a_person() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
            let email = "beta-visitor@example.test";
            let token = "lead-csrf";
            let signup = |cookie| {
                let mut req = request(
                    encoded(&[
                        ("email", email),
                        ("phone", "555-0100"),
                        ("sms_consent", "on"),
                        ("call_consent", "on"),
                        ("_csrf", token),
                        ("source_path", "/"),
                        ("consent_version", CONSENT),
                    ]),
                    cookie,
                );
                req.extensions_mut().insert(BrandKey::Signals);
                req
            };

            let rejected = app.clone().oneshot(signup(None)).await.unwrap();
            assert_eq!(rejected.status(), StatusCode::UNPROCESSABLE_ENTITY);
            assert!(store::leads::list(&db).await.unwrap().is_empty());

            let accepted = app
                .oneshot(signup(Some(csrf_cookie(&sessions, token))))
                .await
                .unwrap();
            assert_eq!(accepted.status(), StatusCode::SEE_OTHER);
            assert_eq!(accepted.headers()["location"], "/contact/sent");
            let leads = store::leads::list(&db).await.unwrap();
            assert_eq!(leads.len(), 1);
            let lead = &leads[0];
            assert_eq!(lead.email_lower, email);
            assert_eq!(lead.brand_key, "signals");
            assert_eq!(lead.source_path, "/");
            assert!(lead.phone.is_none());
            assert!(store::persons::find_by_email_ci(&db, email)
                .await
                .unwrap()
                .is_none());
        })
        .await;
    }

    #[tokio::test]
    async fn a_configured_hcaptcha_stores_only_leads_whose_token_it_redeems() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let siteverify = MockServer::start().await;
            Mock::given(method("POST"))
                .and(body_string_contains("response=solved"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({"success": true})),
                )
                .mount(&siteverify)
                .await;
            Mock::given(method("POST"))
                .respond_with(
                    ResponseTemplate::new(200).set_body_json(serde_json::json!({"success": false})),
                )
                .mount(&siteverify)
                .await;

            let mut state = crate::test_support::app_state(db.clone()).await;
            state.hcaptcha = Some(std::sync::Arc::new(crate::hcaptcha::HCaptcha::new(
                "site",
                "secret",
                siteverify.uri(),
            )));
            let (app, sessions) = test_app_with_state(state, RateLimit::disabled());
            let token = "lead-csrf";

            for (email, captcha) in [
                ("bot@example.com", None),
                ("forged@example.com", Some("forged")),
            ] {
                let mut fields = body(token, email, "", false);
                if let Some(captcha) = captcha {
                    fields = format!("{fields}&h-captcha-response={captcha}");
                }
                let response = app
                    .clone()
                    .oneshot(request(fields, Some(csrf_cookie(&sessions, token))))
                    .await
                    .unwrap();
                assert_eq!(response.headers()["location"], "/contact/sent", "{email}");
            }
            assert!(store::leads::list(&db).await.unwrap().is_empty());

            let solved = format!(
                "{}&h-captcha-response=solved",
                body(token, "visitor@example.com", "", false)
            );
            let response = app
                .oneshot(request(solved, Some(csrf_cookie(&sessions, token))))
                .await
                .unwrap();
            assert_eq!(response.headers()["location"], "/contact/sent");
            let leads = store::leads::list(&db).await.unwrap();
            assert_eq!(leads.len(), 1);
            assert_eq!(leads[0].email_lower, "visitor@example.com");
        })
        .await;
    }

    #[test]
    fn a_scriptless_submission_needs_its_own_form_held_open_for_the_dwell() {
        let sessions = SessionStore::new(vec![7u8; 32]);
        let served = Utc::now();
        let started = mint_form_started(&sessions, "lead-csrf", served);
        let after = |secs| served + chrono::Duration::seconds(secs);

        assert!(scriptless_dwell_passes(
            &sessions,
            &started,
            "lead-csrf",
            after(10)
        ));
        assert!(!scriptless_dwell_passes(
            &sessions,
            &started,
            "lead-csrf",
            after(1)
        ));
        assert!(!scriptless_dwell_passes(
            &sessions,
            &started,
            "lead-csrf",
            after(password_reset::TOKEN_TTL_MINUTES * 60 + 1)
        ));
        assert!(!scriptless_dwell_passes(
            &sessions,
            &started,
            "other-csrf",
            after(10)
        ));
        assert!(!scriptless_dwell_passes(
            &sessions,
            "",
            "lead-csrf",
            after(10)
        ));
        let forged = format!("{}.{}", &started[..started.len() / 2], "AAAA");
        assert!(!scriptless_dwell_passes(
            &sessions,
            &forged,
            "lead-csrf",
            after(10)
        ));
        for malformed in ["no-separator", "soon:lead-csrf"] {
            let signed = sessions.encode_signed_bytes(malformed.as_bytes());
            assert!(!scriptless_dwell_passes(
                &sessions,
                &signed,
                "lead-csrf",
                after(10)
            ));
        }
    }

    #[tokio::test]
    async fn contact_intake_names_what_to_correct_and_saves_nothing() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let contact_brand = BrandKey::GuiebShook;
            store::test_support::seed_firm_with_new_brand(&db, contact_brand.as_str()).await;
            let state = crate::test_support::app_state(db.clone()).await;
            let (app, sessions) = test_app_with_state(state, RateLimit::disabled());
            let token = "synthetic-contact-token";
            for (address, submitted_name) in [
                ("visitor@example.test", " "),
                ("not-an-address", "contact-fixture-02"),
            ] {
                let fields = [
                    ("email", address),
                    ("source_path", "/contact"),
                    ("consent_version", CONSENT),
                    ("csrf_token", token),
                    ("name", submitted_name),
                    ("concern", "Review a business agreement"),
                ];
                let mut req = request(encoded(&fields), Some(csrf_cookie(&sessions, token)));
                req.extensions_mut().insert(contact_brand);
                let response = app.clone().oneshot(req).await.unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "{address}"
                );
            }
            assert!(store::leads::list(&db).await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn a_configured_hcaptcha_accepts_a_scriptless_lead_after_the_dwell() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let siteverify = MockServer::start().await;
            let mut state = crate::test_support::app_state(db.clone()).await;
            state.hcaptcha = Some(std::sync::Arc::new(crate::hcaptcha::HCaptcha::new(
                "site",
                "secret",
                siteverify.uri(),
            )));
            let (app, sessions) = test_app_with_state(state, RateLimit::disabled());
            let token = "scriptless-csrf";
            let rushed = mint_form_started(&sessions, token, Utc::now());
            let held = mint_form_started(
                &sessions,
                token,
                Utc::now() - chrono::Duration::seconds(SCRIPTLESS_MIN_DWELL_SECS + 1),
            );

            for (email, started) in [("rushed@example.com", rushed), ("held@example.com", held)] {
                let fields = format!(
                    "{}&{}",
                    body(token, email, "", false),
                    encoded(&[("form_started", &started)])
                );
                let response = app
                    .clone()
                    .oneshot(request(fields, Some(csrf_cookie(&sessions, token))))
                    .await
                    .unwrap();
                assert_eq!(response.headers()["location"], "/contact/sent", "{email}");
            }
            let leads = store::leads::list(&db).await.unwrap();
            assert_eq!(leads.len(), 1, "only the held form is stored");
            assert_eq!(leads[0].email_lower, "held@example.com");
            assert!(
                siteverify
                    .received_requests()
                    .await
                    .unwrap_or_default()
                    .is_empty(),
                "a scriptless submission never reaches siteverify"
            );
        })
        .await;
    }

    #[tokio::test]
    async fn an_accepted_lead_is_emailed_its_confirmation_link() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let email = std::sync::Arc::new(crate::email::CapturingEmail::new());
            let mut state = crate::test_support::app_state(db.clone()).await;
            state.email = email.clone();
            let (app, sessions) = test_app_with_state(state, RateLimit::disabled());
            let token = "lead-csrf";
            app.oneshot(request(
                body(token, "visitor@example.com", "", false),
                Some(csrf_cookie(&sessions, token)),
            ))
            .await
            .unwrap();
            let mut sent = Vec::new();
            for _ in 0..50 {
                sent = email.captured();
                if !sent.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(sent.len(), 1);
            assert_eq!(sent[0].to, "visitor@example.com");
            assert_eq!(sent[0].template_slug.as_deref(), Some("lead_confirm"));
            let body = &sent[0].body;
            assert!(body.contains("/leads/confirm?token="), "{body}");
        })
        .await;
    }

    #[tokio::test]
    async fn records_sms_consent_only_when_a_phone_is_present() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
            let token = "sms-csrf";
            let response = app
                .oneshot(request(
                    body(token, "sms@example.com", "+ ()", true),
                    Some(csrf_cookie(&sessions, token)),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let lead = store::leads::list(&db)
                .await
                .unwrap()
                .into_iter()
                .find(|lead| lead.email == "sms@example.com")
                .unwrap();
            let events = store::leads::consent_history(&db, lead.id).await.unwrap();
            assert_eq!(events.len(), 1);
            assert!(events[0].sms_opt_in);
            assert_eq!(
                events[0].sms_consent_version,
                webapp::lead_capture::server_sms_consent_version("Neon Law")
            );
            assert_eq!(
                events[0].sms_policy_version,
                webapp::lead_capture::SMS_POLICY_VERSION
            );

            let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
            let response = app
                .oneshot(request(
                    body(token, "email@example.com", "+ ()", false),
                    Some(csrf_cookie(&sessions, token)),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let lead = store::leads::list(&db)
                .await
                .unwrap()
                .into_iter()
                .find(|lead| lead.email == "email@example.com")
                .unwrap();
            let events = store::leads::consent_history(&db, lead.id).await.unwrap();
            assert_eq!(events.len(), 1);
            assert!(!events[0].sms_opt_in);
            assert_eq!(events[0].phone.as_deref(), Some("+ ()"));
        })
        .await;
    }

    /// A callback needs a number to call, and its wording is the server's own
    /// rendering of the label, never a submitted field.
    #[tokio::test]
    async fn records_callback_consent_only_when_a_phone_is_present() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            let token = "call-csrf";
            for (email, phone, expected) in [
                ("call@example.com", "+1 555 010 0100", true),
                ("no-number@example.com", "", false),
            ] {
                let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
                let form = format!(
                    "{}&call_consent=on&call_consent_version=attacker-wording",
                    body(token, email, phone, false)
                );
                let response = app
                    .oneshot(request(form, Some(csrf_cookie(&sessions, token))))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::SEE_OTHER);
                let lead = store::leads::list(&db)
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|lead| lead.email == email)
                    .unwrap();
                let event = store::leads::consent_history(&db, lead.id)
                    .await
                    .unwrap()
                    .remove(0);
                assert_eq!(event.call_opt_in, expected, "{email}");
                assert!(!event.sms_opt_in, "a callback is not a texting consent");
                assert_eq!(
                    event.call_consent_version.as_deref(),
                    Some("Yes, Neon Law may call me at this number about this inquiry."),
                );
            }
        })
        .await;
    }

    #[tokio::test]
    async fn derives_sms_evidence_server_side_and_ignores_tampered_fields() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

        let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
        let token = "tampered-sms-csrf";
        let body = format!(
            "{}&sms_consent_version=attacker-wording&sms_policy_version=attacker-policy",
            body(token, "sms@example.com", "+1 555 010 0100", true)
        );
        let response = app
            .oneshot(request(body, Some(csrf_cookie(&sessions, token))))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        let lead = store::leads::list(&db).await.unwrap().remove(0);
        let event = store::leads::consent_history(&db, lead.id)
            .await
            .unwrap()
            .remove(0);
        let rendered = webapp::lead_capture::LeadCaptureCopy {
            consent_sentence: CONSENT.to_string(),
            phone_helper: "Optional. Message frequency varies. Message and data rates may apply. Reply STOP to opt out or HELP for help. Our Privacy Policy and texting terms explain how we text and what we keep.".to_string(),
            sms_label: "Yes, Neon Law may send me text messages about this inquiry at this number, including automated texts. Texting is not a condition of hiring the firm.".to_string(),
            call_label: "Yes, Neon Law may call me at this number about this inquiry.".to_string(),
        };
        assert_eq!(event.sms_consent_version, rendered.sms_consent_version());
        assert_eq!(event.sms_policy_version, "2026-09-18");
        assert_ne!(event.sms_consent_version, "attacker-wording");
        assert_ne!(event.sms_policy_version, "attacker-policy");
            }).await;
    }

    #[tokio::test]
    async fn rejects_invalid_submissions_with_the_same_redirect_and_no_row() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();
            for (email, phone, honeypot, token_ok) in [
                ("no-at.example.com", "", "", true),
                ("too-long@example.com", "!", "", true),
                ("honeypot@example.com", "", "filled", true),
                ("csrf@example.com", "", "", false),
            ] {
                let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
                let token = "invalid-csrf";
                let form = encoded(&[
                    ("email", email),
                    ("phone", phone),
                    ("website", honeypot),
                    ("csrf_token", token),
                    ("source_path", "/contact"),
                    ("consent_version", CONSENT),
                ]);
                let response = app
                    .oneshot(request(
                        form,
                        token_ok.then(|| csrf_cookie(&sessions, token)),
                    ))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::SEE_OTHER);
                assert!(store::leads::list(&db).await.unwrap().is_empty());
                assert!(store::persons::find_by_email_ci(&db, email)
                    .await
                    .unwrap()
                    .is_none());
            }

            let (app, sessions) = test_app(db.clone(), RateLimit::disabled()).await;
            let token = "oversized-csrf";
            let oversized_email = "x".repeat(MAX_BODY_BYTES);
            let form = encoded(&[
                ("email", oversized_email.as_str()),
                ("csrf_token", token),
                ("source_path", "/contact"),
                ("consent_version", CONSENT),
            ]);
            let response = app
                .oneshot(request(form, Some(csrf_cookie(&sessions, token))))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert!(store::leads::list(&db).await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn rate_limits_a_burst() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let (app, sessions) = test_app(db, RateLimit::new(1, Duration::from_mins(1))).await;
            let token = "rate-csrf";
            let cookie = csrf_cookie(&sessions, token);
            let first = app
                .clone()
                .oneshot(request(
                    body(token, "first@example.com", "", false),
                    Some(cookie.clone()),
                ))
                .await
                .unwrap();
            let second = app
                .oneshot(request(
                    body(token, "second@example.com", "", false),
                    Some(cookie),
                ))
                .await
                .unwrap();
            assert_eq!(first.status(), StatusCode::SEE_OTHER);
            assert_eq!(second.status(), StatusCode::TOO_MANY_REQUESTS);
        })
        .await;
    }

    #[tokio::test]
    async fn audit_contains_the_lead_id_and_source_but_not_the_email() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let logs = crate::test_tracing::capture_text();

            let (app, sessions) = test_app(db, RateLimit::disabled()).await;
            let token = "audit-csrf";
            let email = "audit@example.com";
            let response = app
                .oneshot(request(
                    body(token, email, "", false),
                    Some(csrf_cookie(&sessions, token)),
                ))
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let output = logs.text();
            assert!(
                output.contains("source_path=\"/services\""),
                "audit: {output}"
            );
            assert!(output.contains("lead_id="), "audit: {output}");
            assert!(!output.contains(email), "email leaked into audit: {output}");
            assert!(output.contains("funnel.lead_captured"), "funnel: {output}");
            assert!(output.contains("brand=\"neon\""), "funnel: {output}");
            assert!(
                output.contains("source_path=\"/services\""),
                "funnel: {output}"
            );
            assert!(output.contains("sms_consent=false"), "funnel: {output}");
            assert!(!output.contains("email="), "email field leaked: {output}");
            assert!(!output.contains("phone="), "phone field leaked: {output}");
            assert!(!output.contains("name="), "name field leaked: {output}");
            assert!(
                !output.contains("address="),
                "address field leaked: {output}"
            );
            assert!(
                !output.contains("project_code="),
                "Project code field leaked: {output}"
            );
        })
        .await;
    }

    async fn conversion_test_app(
        db: store::application_store::ApplicationStore,
        origin: String,
    ) -> (Router, SessionStore) {
        let mut state = crate::test_support::app_state(db).await;
        state.plausible_conversions = crate::plausible::ConversionReporter::new(origin, true);
        test_app_with_state(state, RateLimit::disabled())
    }

    #[tokio::test]
    async fn a_successful_submission_fires_exactly_one_conversion_with_no_personal_data() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/event"))
                .respond_with(ResponseTemplate::new(202))
                .expect(1)
                .mount(&server)
                .await;

            let (app, sessions) = conversion_test_app(db, server.uri()).await;
            let token = "conversion-csrf";
            let mut submission = request(
                body(token, "convert@example.com", "", false),
                Some(csrf_cookie(&sessions, token)),
            );
            submission
                .headers_mut()
                .insert("user-agent", "synthetic-browser".parse().unwrap());
            let response = app.oneshot(submission).await.unwrap();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);

            let requests = server
                .received_requests()
                .await
                .expect("request recording is on by default");
            assert_eq!(requests.len(), 1, "exactly one conversion beacon");
            assert_eq!(requests[0].headers["user-agent"], "synthetic-browser");
            let sent: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
            assert_eq!(sent["name"], "Contact: Submitted");
            assert_eq!(sent["domain"], "neonlaw.com");
            assert_eq!(sent["url"], "https://neonlaw.com/services");
            assert!(
                !sent.to_string().contains("convert@example.com"),
                "email leaked into the conversion payload: {sent}"
            );
        })
        .await;
    }

    /// Apple's in-app plan page is not a marketing conversion.
    #[tokio::test]
    async fn an_apple_plan_lead_fires_no_conversion() {
        store::test_support::with_required_postgres(async {
            let server = MockServer::start().await;
            let db = store::application_store::ApplicationStore::uninitialized();
            let mut state = crate::test_support::app_state(db).await;
            state.plausible_conversions =
                crate::plausible::ConversionReporter::new(server.uri(), true);
            let headers = axum::http::HeaderMap::new();
            let lead =
                |path| record_conversion(&state, BrandKey::Vesta, path, &headers, "1", false);
            lead(VESTA_APPLE_PLAN_PATH).await;
            assert!(server.received_requests().await.unwrap().is_empty());
        })
        .await;
    }

    #[tokio::test]
    async fn rejected_submissions_fire_no_conversion() {
        store::test_support::with_required_postgres(async {
            let db = store::application_store::ApplicationStore::uninitialized();

            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/api/event"))
                .respond_with(ResponseTemplate::new(202))
                .expect(0)
                .mount(&server)
                .await;

            for (email, phone, honeypot, token_ok) in [
                ("no-at.example.com", "", "", true),
                ("honeypot@example.com", "", "filled", true),
                ("csrf@example.com", "", "", false),
            ] {
                let (app, sessions) = conversion_test_app(db.clone(), server.uri()).await;
                let token = "invalid-csrf";
                let form = encoded(&[
                    ("email", email),
                    ("phone", phone),
                    ("website", honeypot),
                    ("csrf_token", token),
                    ("source_path", "/contact"),
                    ("consent_version", CONSENT),
                ]);
                let response = app
                    .oneshot(request(
                        form,
                        token_ok.then(|| csrf_cookie(&sessions, token)),
                    ))
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::SEE_OTHER);
            }
        })
        .await;
    }

    #[tokio::test]
    async fn a_storage_failure_fires_no_conversion() {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/api/event"))
            .respond_with(ResponseTemplate::new(202))
            .expect(0)
            .mount(&server)
            .await;

        // A handle with no engine behind it: every store call errors,
        // exercising the same `Err(error)` branch a real outage would.
        let db = store::application_store::ApplicationStore::uninitialized();
        let (app, sessions) = conversion_test_app(db, server.uri()).await;
        let token = "storage-failure-csrf";
        let response = app
            .oneshot(request(
                body(token, "storage-failure@example.com", "", false),
                Some(csrf_cookie(&sessions, token)),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    /// Without the cookie layer no form token can be minted, so the page is
    /// refused rather than served with a form that cannot be sent.
    #[tokio::test]
    async fn a_page_without_a_cookie_jar_is_an_error() {
        let sessions = crate::SessionStore::new("test-key-not-for-production");
        let app = axum::Router::new()
            .route("/contact", axum::routing::get(StatusCode::OK))
            .layer(axum::middleware::from_fn_with_state(
                (sessions, false),
                super::inject_page_context,
            ));
        let request = axum::http::Request::get("/contact")
            .body(axum::body::Body::empty())
            .unwrap();
        let response = app.oneshot(request).await.unwrap();
        assert_eq!(
            response.status(),
            axum::http::StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    /// A page the deployment protects with hCaptcha carries the public key and
    /// a form start that only this server can have signed.
    #[tokio::test]
    async fn a_protected_page_carries_its_sitekey_and_a_signed_start() {
        // The process reads its keys once. Nextest runs each test in its own process.
        std::env::set_var(crate::hcaptcha::SITEKEY_ENV, "synthetic-sitekey");
        std::env::set_var(crate::hcaptcha::SECRET_ENV, "synthetic-secret");
        let sessions = SessionStore::new("synthetic");
        let page = |Extension(context): Extension<webapp::lead_capture::LeadCaptureContext>| async move {
            axum::Json(context)
        };
        let app = Router::new()
            .route("/contact", axum::routing::get(page))
            .layer(axum::middleware::from_fn_with_state(
                (sessions.clone(), false),
                inject_page_context,
            ))
            .layer(CookieManagerLayer::new());
        let request = HttpRequest::get("/contact").body(Body::empty()).unwrap();
        let served = app.oneshot(request).await.unwrap();
        let bytes = axum::body::to_bytes(served.into_body(), 4096)
            .await
            .unwrap();
        let context: webapp::lead_capture::LeadCaptureContext =
            serde_json::from_slice(&bytes).unwrap();
        assert_eq!(context.source_path, "/contact");
        assert_eq!(
            context.hcaptcha_sitekey.as_deref(),
            Some("synthetic-sitekey")
        );
        assert!(!context.form_started.is_empty());
        assert_ne!(context.form_started, context.csrf_token);
    }
}
