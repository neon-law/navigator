//! The door to the signing ceremony: `GET /app/notations/:id/sign` and
//! `GET /app/lawyer/notations/:id/sign`.
//!
//! After the retainer is sent for signature the client is a **captive**
//! DocuSign recipient (see [`crate::retainer_walk::client_user_id`]) —
//! DocuSign does not email them, so a short-lived [recipient view] URL is the
//! only way in. This route mints one and **redirects the browser to DocuSign**.
//! The ceremony happens on the provider's own site; Navigator does not frame
//! it.
//!
//! ## Two lenses, two gates
//!
//! One handler is registered at both paths, exactly as
//! [`crate::documents::download`] is. The lens is the session's role, not
//! the URL prefix, and the gate follows from it:
//!
//! **Participation says you may look at the matter; identity says you may
//! sign as this person.**
//!
//! 1. *Participation*, following [`crate::documents`] verbatim:
//!    [`store::access::can_see_project_as_lawyer`] for a firm-tier session
//!    (keeping the documented Owner/Admin project-scoping bypass),
//!    [`store::access::can_see_project_as_client`] otherwise.
//! 2. *Identity*, for a non-firm caller only: the session's person must be
//!    the notation's bound signer. A matter can carry several client
//!    participants, so participation alone would let one of them open the
//!    other's ceremony. The firm lens is deliberately exempt — a lawyer
//!    minting the view for the client in the room is the in-office signing
//!    this route was built for, and there the caller is never the signer.
//!
//! Both refusals answer `404`, never `403`, for the reason spelled out at
//! [`crate::documents`]: a `403` on the identity check would confirm that
//! this notation exists and that the caller is on the matter.
//!
//! ## Completion does not come back through this browser session
//!
//! Because the signer leaves, they may never return here — they close the tab,
//! or finish on their phone. Nothing legal may depend on the round trip, and
//! nothing does: [`crate::esignature_webhook`] is the authoritative return
//! path. DocuSign Connect posts the completion, its HMAC is verified over the
//! raw body, and that signal advances the retainer workflow to `END` and
//! archives the executed PDF plus the Certificate of Completion. The
//! `return_url` below is a courtesy for the signer who does come back, not a
//! mechanism.
//!
//! The signing URL is single-use and expires in minutes, so it is minted fresh
//! on each request and never cached. The handler is generic over the
//! [`crate::signature::SignatureProvider`] seam, so the stub returns a
//! deterministic fake URL in dev / KIND.
//!
//! [recipient view]: https://developers.docusign.com/docs/esign-rest-api/reference/envelopes/envelopeviews/createrecipient/

use axum::extract::{OriginalUri, Path as AxumPath, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::Extension;
use uuid::Uuid;

use crate::admin::AdminState;
use crate::retainer_walk::client_recipient_for_notation;
use crate::session::SessionData;
use crate::signature::RecipientView;
use crate::AppState;

/// `GET /app/notations/:id/sign` and `GET /app/lawyer/notations/:id/sign` —
/// mint a single-use recipient-view URL for the notation's captive client
/// and send the browser to DocuSign.
///
/// One handler serves both registrations; see the module docs for the two
/// gates it applies and why the identity gate is client-lens only.
pub async fn sign_get(
    State(state): State<AdminState>,
    Extension(session): Extension<SessionData>,
    headers: HeaderMap,
    AxumPath(notation_id): AxumPath<Uuid>,
) -> Response {
    let Some(notation_row) = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten()
    else {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    };

    let firm_lens = session.role.is_lawyer_tier();

    // (1) Project ACL follows the caller's tier, not the URL — the same fork
    // `crate::documents::download` applies, so the two notation surfaces read
    // one membership table the same way.
    let decision = if firm_lens {
        store::access::can_see_project_as_lawyer(
            &state.application_store,
            session.person_id,
            session.role,
            notation_row.project_id,
        )
        .await
    } else {
        crate::client_portal::access()
            .can_see_project_as_client(
                &state.application_store,
                session.person_id,
                session.role,
                notation_row.project_id,
            )
            .await
    };
    match decision {
        Ok(true) => {}
        Ok(false) => return (StatusCode::NOT_FOUND, "notation not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "esign_view: participation check failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }

    // (2) Identity, client lens only: a matter can carry several client
    // participants, and participation alone would let one open another's
    // ceremony. Keyed on `person_id` rather than on the resolved name or
    // email, because the name may come from a questionnaire answer while the
    // bound signer never moves.
    if !firm_lens && session.person_id != Some(notation_row.person_id) {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    }

    // The envelope must already exist (the retainer walk records the id in
    // `signatures` when it parks at `sent_for_signature__pending`). No id →
    // there is nothing to sign yet.
    let Some(request_id) =
        store::signatures::request_id_for_notation(&state.application_store, notation_id)
            .await
            .ok()
            .flatten()
    else {
        return (
            StatusCode::CONFLICT,
            "this matter has not been sent for signature yet",
        )
            .into_response();
    };

    // The captive recipient is resolved on the email/name/clientUserId
    // triple, so it must match the envelope exactly. Resolved through the
    // *same* function the send path used, so the two cannot drift.
    let recipient = match client_recipient_for_notation(
        &state.application_store,
        &state.storage,
        &notation_row,
    )
    .await
    {
        Ok(recipient) => recipient,
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "esign_view: recipient resolve failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    if recipient.name.is_empty() || recipient.email.is_empty() {
        return (StatusCode::NOT_FOUND, "client not found").into_response();
    }
    // A recipient view is only valid for a recipient sent with a
    // `clientUserId`. An `emailed` notation has none: DocuSign mailed that
    // signer their own link and there is no embedded session to mint.
    let Some(client_user_id) = recipient.client_user_id else {
        return (
            StatusCode::CONFLICT,
            "this matter's envelope was emailed to the signer; there is no session to open here",
        )
            .into_response();
    };

    let view = RecipientView {
        return_url: return_url_for(&state, &headers, &notation_row, firm_lens).await,
        email: recipient.email,
        name: recipient.name,
        client_user_id,
    };

    let Ok(scoped) = state
        .signature_provider
        .for_project(&state.application_store, notation_row.project_id)
        .await
    else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            "Signature provider unavailable",
        )
            .into_response();
    };
    let provider =
        crate::firm_docusign::resolved(scoped.as_ref(), state.signature_provider.as_ref());
    recipient_view_response(
        provider,
        notation_id,
        &crate::signature::SignatureRequestId(request_id),
        &view,
    )
    .await
}

async fn recipient_view_response(
    provider: &dyn crate::signature::SignatureProvider,
    notation_id: Uuid,
    request_id: &crate::signature::SignatureRequestId,
    view: &RecipientView,
) -> Response {
    match provider.create_recipient_view(request_id, view).await {
        Ok(signing_url) => redirect_to_provider(&signing_url).unwrap_or_else(|| {
            tracing::error!(
                %notation_id,
                "esign_view: provider returned a signing URL that is not an absolute https URL"
            );
            (
                StatusCode::BAD_GATEWAY,
                "could not start the signing session; please retry",
            )
                .into_response()
        }),
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "esign_view: recipient view failed");
            (
                StatusCode::BAD_GATEWAY,
                "could not start the signing session; please retry",
            )
                .into_response()
        }
    }
}

/// Where DocuSign sends the browser once the ceremony ends. A courtesy for the
/// signer who comes back, not a mechanism: the executed state arrives on
/// [`crate::esignature_webhook`] whether this redirect is ever followed or not.
///
/// **Absolute, and lens-aware.** Absolute because the provider resolves a
/// relative path against *its own* origin rather than Navigator's, so a
/// relative `return_url` strands the signer on DocuSign;
/// [`crate::openapi::base_url_for`] is the tree's one resolver for the public
/// authority (brand `base_url` → `NAV_BASE_URL` → request `Host`). Lens-aware
/// because the firm's step page lives under `/app/lawyer`, which the policy
/// refuses a client — handing a client an absolute URL into a `403` would be a
/// regression dressed as a fix. A client goes to their matter page instead,
/// and to the matter list when the Project cannot be read.
async fn return_url_for(
    state: &AdminState,
    headers: &HeaderMap,
    notation_row: &store::notations::Notation,
    firm_lens: bool,
) -> String {
    let base = crate::openapi::base_url_for(
        headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok()),
    );
    let base = base.trim_end_matches('/');
    if firm_lens {
        let notation_id = notation_row.id;
        return format!("{base}/app/lawyer/notations/{notation_id}/step");
    }
    match store::projects::find_by_id(&state.application_store, notation_row.project_id).await {
        Ok(Some(project)) => {
            let origin = crate::client_portal::project_origin(&project.brand, base);
            let origin = origin.as_deref().unwrap_or(base);
            format!("{origin}/portal/projects/{}", project.code)
        }
        _ => format!("{base}/portal/projects"),
    }
}

/// Build the `303` that hands the signer to the provider, or `None` when the
/// URL is not one we are willing to send a browser to.
///
/// The destination comes from a third party over the network, so it is treated
/// as untrusted. Only an absolute `https` URL with a host is accepted, which
/// rules out an open redirect (`//evil.example`), a relative path back into
/// Navigator, a scheme that executes in the page (`javascript:`, `data:`), and
/// a downgrade to plaintext for a URL carrying a single-use signing
/// credential.
///
/// Header injection is handled by *parsing*, not by the accept/reject test: the
/// WHATWG parser strips CR, LF, and tab outright and percent-encodes the rest,
/// so what is emitted is the parser's normalized serialization rather than the
/// provider's bytes. Note the consequence — a hostile URL is not refused here,
/// it is defanged, and the redirect still happens to the sanitized target.
///
/// The header is nonetheless built fallibly rather than through
/// `axum::response::Redirect::to`, which panics on a value `HeaderValue`
/// rejects. Normalization should make that unreachable; a `502` is the right
/// answer if it ever is not, and a panic never is.
fn redirect_to_provider(signing_url: &str) -> Option<Response> {
    let parsed = url::Url::parse(signing_url).ok()?;
    // Production providers are https. The one http exception is the
    // loopback host the fake's sign pages are served from in dev — and
    // the fake cannot boot in production, so this never widens what a
    // real deployment forwards.
    let loopback_http = parsed.scheme() == "http"
        && parsed
            .host_str()
            .is_some_and(|h| matches!(h, "127.0.0.1" | "localhost" | "[::1]"));
    if (parsed.scheme() != "https" || !parsed.has_host()) && !loopback_http {
        return None;
    }

    let location = HeaderValue::from_str(parsed.as_str()).ok()?;
    Some((StatusCode::SEE_OTHER, [(header::LOCATION, location)]).into_response())
}

/// `GET /app/lawyer/notations/:id/sender-view` — mint the sender-view URL
/// for this notation's envelope and send the browser to it: the page where
/// the *sender* watches the envelope (its status, every recipient's signing
/// state, and — for the fake — what the webhook delivery did). The
/// sender-side observability seam: without it the sender learns an
/// envelope's state only from the completion webhook, or not at all.
///
/// Lawyer tier only: the sender is the lawyer who sent the envelope, and
/// the route is registered only under `/app/lawyer`. Participation gates
/// the lookup exactly as [`sign_get`] applies it — a lawyer not on the
/// matter reads a `404`. A notation never sent for signature is a `409`:
/// there is no envelope to observe yet. Like the recipient view, the URL
/// is minted fresh per request and never cached — a window, not a state.
pub async fn sender_view_get(
    State(state): State<AdminState>,
    Extension(session): Extension<SessionData>,
    headers: HeaderMap,
    OriginalUri(uri): OriginalUri,
    AxumPath(notation_id): AxumPath<Uuid>,
    Query(query): Query<std::collections::BTreeMap<String, String>>,
) -> Response {
    // A client session has no sender view to open. Same refusal
    // discipline as the identity gate below: `404`, never `403` —
    // existence is not confirmed to the caller.
    if !session.role.is_lawyer_tier() {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    }

    let Some(notation_row) = store::notations::find_by_id(&state.application_store, notation_id)
        .await
        .ok()
        .flatten()
    else {
        return (StatusCode::NOT_FOUND, "notation not found").into_response();
    };

    // (1) Participation, firm lens only — this route is never registered
    // for the client lens, so the check is the lawyer one verbatim.
    match store::access::can_see_project_as_lawyer(
        &state.application_store,
        session.person_id,
        session.role,
        notation_row.project_id,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return (StatusCode::NOT_FOUND, "notation not found").into_response(),
        Err(e) => {
            tracing::error!(error = %e, %notation_id, "esign_view: participation check failed");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }

    // (2) The envelope must already exist (the retainer walk records the
    // id in `signatures` when it parks at `sent_for_signature__pending`).
    // No id → nothing has been sent, so there is nothing to observe.
    let Some(request_id) =
        store::signatures::request_id_for_notation(&state.application_store, notation_id)
            .await
            .ok()
            .flatten()
    else {
        return (
            StatusCode::CONFLICT,
            "this matter has not been sent for signature yet",
        )
            .into_response();
    };

    let scoped = match state
        .signature_provider
        .for_project(&state.application_store, notation_row.project_id)
        .await
    {
        Ok(scoped) => scoped,
        Err(error) => return sender_view_failure(notation_id, &error),
    };
    let provider =
        crate::firm_docusign::resolved(scoped.as_ref(), state.signature_provider.as_ref());
    let request_id = crate::signature::SignatureRequestId(request_id);
    if query.contains_key("returned") {
        return sender_return(&state, &notation_row, provider, &request_id).await;
    }

    if let Err(response) =
        check_declaration_sender_view(&state, &notation_row, provider, &request_id).await
    {
        return response;
    }

    let return_url = match sender_return_origin(&state, &headers, &uri, &notation_row).await {
        Ok(origin) => format!("{origin}/app/lawyer/notations/{notation_id}/sender-view?returned=1"),
        Err(error) => return sender_view_failure(notation_id, &error),
    };
    match provider.create_sender_view(&request_id, &return_url).await {
        Ok(view_url) => redirect_to_provider(&view_url).unwrap_or_else(|| {
            tracing::error!(
                %notation_id,
                "esign_view: provider returned a sender-view URL that is not an absolute https URL"
            );
            (
                StatusCode::BAD_GATEWAY,
                "could not open the sender view; please retry",
            )
                .into_response()
        }),
        Err(error) => sender_view_failure(notation_id, &error),
    }
}

// Opening the provider's sender view can dispatch a prepared envelope.
async fn check_declaration_sender_view(
    state: &AdminState,
    notation: &store::notations::Notation,
    provider: &dyn crate::signature::SignatureProvider,
    request_id: &crate::signature::SignatureRequestId,
) -> Result<(), Response> {
    use crate::retainer_walk::WorkflowDriveError;
    use crate::signature_flow::{declaration_signer, verify_declaration_draft, DeclarationSigner};

    if !(notation.state.starts_with("generate_pdf")
        || notation.state.starts_with("sent_for_signature"))
    {
        return Ok(());
    }
    let refusal = match declaration_signer(&state.application_store, &state.storage, notation).await
    {
        Ok(None) => return Ok(()),
        Ok(Some(DeclarationSigner::WrongRespondent { .. })) => {
            "Open this declaration for its intended Project client before requesting signature."
        }
        Err(WorkflowDriveError::Signature(crate::signature::SignatureError::ClientIdentity)) => {
            "Verify the client’s email in the answers and on their Person record."
        }
        Ok(Some(DeclarationSigner::Client {
            recipient,
            routing_order,
        })) => {
            return match verify_declaration_draft(provider, request_id, &recipient, routing_order)
                .await
            {
                Ok(()) => Ok(()),
                Err(WorkflowDriveError::SignatureStepRequired { next_step, .. }) => {
                    Err((StatusCode::CONFLICT, next_step).into_response())
                }
                Err(error) => Err(sender_view_failure(notation.id, &error)),
            };
        }
        Err(error) => return Err(sender_view_failure(notation.id, &error)),
    };
    match provider.sender_envelope_status(request_id).await {
        Ok(status) if status.sent_at.is_some() => Ok(()),
        Ok(_) => Err((StatusCode::CONFLICT, refusal).into_response()),
        Err(error) => Err(sender_view_failure(notation.id, &error)),
    }
}

async fn sender_return_origin(
    state: &AdminState,
    headers: &HeaderMap,
    uri: &axum::http::Uri,
    notation: &store::notations::Notation,
) -> Result<String, String> {
    use views::brand::{self, BrandKey};

    let project = store::projects::find_by_id(&state.application_store, notation.project_id)
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "Project not found".to_owned())?;
    let key = BrandKey::parse(&project.brand)
        .filter(|key| key.is_live())
        .ok_or_else(|| "Project Brand has no serving host".to_owned())?;
    let authority = uri.authority().cloned().or_else(|| {
        headers
            .get(header::HOST)?
            .to_str()
            .ok()?
            .parse::<axum::http::uri::Authority>()
            .ok()
    });
    if let Some(authority) = authority.as_ref() {
        let host = authority.host();
        if brand::admitted_brand_key(host) == Some(key) {
            return Ok(format!("https://{authority}"));
        }
        if matches!(host, "localhost" | "127.0.0.1" | "[::1]") {
            let local = format!("http://{authority}");
            return Ok(brand::project_origin(&project.brand, &local).unwrap_or(local));
        }
        if let Some(origin) = brand::project_origin(&project.brand, &format!("https://{authority}"))
        {
            return Ok(origin);
        }
    }
    let base =
        crate::openapi::base_url_for(authority.as_ref().map(axum::http::uri::Authority::as_str));
    Ok(brand::project_origin(&project.brand, &base).unwrap_or_else(|| key.public_home_href()))
}

async fn sender_return(
    state: &AdminState,
    notation: &store::notations::Notation,
    provider: &dyn crate::signature::SignatureProvider,
    request_id: &crate::signature::SignatureRequestId,
) -> Response {
    use crate::signature::html_escape;
    use std::fmt::Write as _;

    let result = match provider.sender_envelope_status(request_id).await {
        Ok(result) => result,
        Err(error) => return sender_view_failure(notation.id, &error),
    };
    let label = match result.state.as_str() {
        "created" | "prepared" => "Draft: not sent",
        "sent" | "delivered" | "signed" => "Sent",
        "completed" => "Completed",
        "voided" => "Voided",
        "declined" => "Declined",
        "expired" => "Expired",
        _ => return sender_view_failure(notation.id, &"unrecognized envelope state"),
    };
    if matches!(
        result.state.as_str(),
        "sent" | "delivered" | "signed" | "completed"
    ) || result.sent_at.is_some()
    {
        if let Err(error) = crate::signature_flow::record_observed_dispatch(
            &state.application_store,
            state.workflow_runtime.as_ref(),
            notation,
        )
        .await
        {
            return sender_view_failure(notation.id, &error);
        }
    }
    let timing = result.sent_at.map_or_else(String::new, |time| {
        format!("<p>Sent at {}</p>", html_escape(&time))
    });
    let mut signers = String::new();
    for signer in &result.signers {
        let _ = write!(
            signers,
            "<li>{} &lt;{}&gt;</li>",
            html_escape(&signer.name),
            html_escape(&signer.email)
        );
    }
    let id = notation.id;
    let preview = match crate::retainer_walk::render_assembled_document(
        &crate::retainer_walk::render_deps(state),
        id,
    )
    .await
    {
        Ok(html) => format!("<section><h2>Notation preview</h2>{html}</section>"),
        Err(error) => {
            tracing::warn!(notation_id = %id, %error, "DocuSign return preview unavailable");
            String::new()
        }
    };
    let tokens = webapp::brand_style::brand_tokens_href(views::brand::brand_key().as_str());
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(format!(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
             <title>Signature envelope</title><link rel=\"stylesheet\" href=\"/public/css/theme.css\">\
             <link rel=\"stylesheet\" href=\"{tokens}\">\
             <link rel=\"stylesheet\" href=\"/public/css/harvard-outline.css\"></head>\
             <body><main class=\"nav-theme signature-return\"><h1>Signature envelope</h1>\
             <p>{label}</p>{timing}<h2>Signers</h2><ul>{signers}</ul>\
             <p><a href=\"/app/lawyer/notations/{id}/review\">Return to notation review</a></p>\
             {preview}</main></body></html>"
        )),
    ).into_response()
}

fn sender_view_failure(notation_id: Uuid, error: &dyn std::fmt::Display) -> Response {
    tracing::error!(%notation_id, %error, "DocuSign sender view failed");
    (
        StatusCode::BAD_GATEWAY,
        "Could not verify the envelope with DocuSign. Return to Navigator and check its status.",
    )
        .into_response()
}

/// The envelope ids the fake mints (`fake-<notation uuid>-<sequence>`) are
/// alphanumeric-plus-dash. Anything else never came from the fake — and
/// reading a page for it would serve a path that escapes the fake's
/// directory: the path extractor decodes `%2F` inside a segment, so a
/// hostile id can carry `/` (and `..`) into `join`. Refused before the
/// join, not after.
fn envelope_id_is_safe(envelope_id: &str) -> bool {
    !envelope_id.is_empty()
        && envelope_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The fake provider's per-recipient sign page, served by this portal in
/// dev: the URL the signer is redirected to is one on this server, backed
/// by the page the fake wrote to disk. `404` when the fake is not the
/// running provider or no page exists for this envelope and recipient —
/// a missing page is an unknown envelope, not an error to bury.
pub(crate) async fn fake_signing_page(
    State(state): State<AppState>,
    AxumPath((envelope_id, email)): AxumPath<(String, String)>,
) -> Response {
    let Some(dir) = state.fake_signature_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !envelope_id_is_safe(&envelope_id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    // The same slug discipline the file was written under — idempotent,
    // so a URL carrying either the raw email or an already-slugged
    // segment resolves, and no path segment can escape the directory.
    let page = dir
        .join("signing")
        .join(&envelope_id)
        .join(format!("{}.html", crate::signature::recipient_slug(&email)));
    match tokio::fs::read_to_string(&page).await {
        Ok(html) => ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

/// The fake provider's sender page, served by this portal in dev: the URL
/// the lawyer is redirected to is one on this server, backed by the page
/// the fake (re)generated when the sender view was minted. Same refusal
/// discipline as [`fake_signing_page`] — `404` when the fake is not the
/// running provider or the envelope has no sender page.
pub(crate) async fn fake_sender_page(
    State(state): State<AppState>,
    AxumPath(envelope_id): AxumPath<String>,
) -> Response {
    let Some(dir) = state.fake_signature_dir else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !envelope_id_is_safe(&envelope_id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let page = dir.join("signing").join(&envelope_id).join("sender.html");
    match tokio::fs::read_to_string(&page).await {
        Ok(html) => ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::redirect_to_provider;

    use axum::http::{header, StatusCode};

    #[test]
    fn a_provider_url_becomes_a_redirect_to_docusign() {
        let url = "https://demo.docusign.net/signing/abc123";
        let response = redirect_to_provider(url).expect("an https provider URL is redirectable");
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            response.headers().get(header::LOCATION).unwrap(),
            url,
            "the signer is sent to the provider's own page, unmodified"
        );
    }

    #[test]
    fn the_fakes_loopback_sign_page_redirects_too() {
        // Dev only: the fake serves its ceremony from this server's own
        // loopback. A production provider can never produce this URL —
        // the fake refuses to boot there.
        let url = "http://127.0.0.1:3001/fake-signature/fake-abc-1/libra-example-com";
        let response = redirect_to_provider(url).expect("a loopback sign page is redirectable");
        assert_eq!(response.status(), StatusCode::SEE_OTHER);
    }

    #[test]
    fn a_plain_http_url_to_a_remote_host_is_refused() {
        let url = "http://evil.example.com/signing/abc123";
        assert!(
            redirect_to_provider(url).is_none(),
            "http to anything but loopback must not become a redirect"
        );
    }

    #[test]
    fn a_url_that_is_not_absolute_https_is_refused() {
        // The destination is a third party's network response, so every one of
        // these would be a way to point a signer somewhere we did not intend.
        for hostile in [
            "http://demo.docusign.net/signing/abc", // plaintext downgrade
            "//evil.example/signing",               // protocol-relative
            "/app/lawyer/notations",                // relative, back into Navigator
            "javascript:alert(1)",                  // executes in the page
            "data:text/html,<script>alert(1)</script>", // ditto
            "not a url at all",
            "",
        ] {
            assert!(
                redirect_to_provider(hostile).is_none(),
                "must refuse to redirect to {hostile:?}"
            );
        }
    }

    #[test]
    fn crlf_in_a_provider_url_cannot_forge_a_second_header() {
        // The parser strips CR/LF rather than rejecting the URL, so this one
        // *does* redirect — to a sanitized target. What must never happen is
        // the raw bytes reaching the header and splitting it in two.
        let response = redirect_to_provider("https://x/a\r\nX-Injected: 1")
            .expect("the parser normalizes rather than refusing");
        let location = response.headers().get(header::LOCATION).unwrap();
        assert!(
            !location.as_bytes().contains(&b'\r') && !location.as_bytes().contains(&b'\n'),
            "no bare CR/LF may survive into the Location header: {location:?}"
        );
        assert!(
            response.headers().get("x-injected").is_none(),
            "the crafted header name must not have become a real header"
        );
    }

    // ------------------------------------------------------------------
    // The view handlers, called the way the router calls them: the access
    // gates, the fresh-minted redirects, and the fake's on-disk pages.
    // ------------------------------------------------------------------

    // --- the fake's on-disk pages, served by the portal ---

    // --- sender_view_get: the lawyer's window on the envelope ---

    // --- sign_get: the captive client's door to the ceremony ---
}
