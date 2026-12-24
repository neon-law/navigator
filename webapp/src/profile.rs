//! The self-service `/app/profile` page — every authenticated tier, Client
//! included, updates their own avatar here through the native `POST
//! /app/avatar` multipart form, and the handler redirects back here with the
//! new preview. The upload is a sibling of `/app/profile`, not a
//! nested child: a nested `/app/profile/avatar` action resolves in the
//! browser as `/app/avatar` (the last path segment is replaced). No tier
//! gate at all: unlike the admin-only `/app/admin/people/{id}/avatar`, the
//! target is always the caller's own row, resolved server-side from the
//! signed session, never a person id supplied by the page. Firm-tier avatars
//! become publicly available through the deployment's public-assets origin;
//! client avatars stay on the private documents lane.
//!
//! Email renders read-only: the account's mailbox is also its sign-in
//! identity, so a self-service edit here would drift from the OIDC identity
//! the session was minted against. The disabled field carries a note to
//! contact the firm instead.
//!
//! A Firm-tier viewer also manages their own SSH public keys here (ENG-1219):
//! the card lists each key by label and fingerprint, posts a new key to
//! `POST /app/profile/ssh-keys`, and removes one through
//! `POST /app/profile/ssh-keys/{id}/delete`. Navigator reconciles the keys
//! onto the viewer's Forgejo account after each change. A client has no Firm
//! membership and sees no card.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{Field, FormCard, Heading};
use crate::people::ViewerRole;

/// The profile page path.
pub const PROFILE_PATH: &str = "/app/profile";
pub const BIRTH_DETAILS_HREF: &str = "/app/profile#birth-details";
pub const BIRTH_DETAILS_PATH: &str = "/app/profile/birth-details";
pub const REMOVE_BIRTH_DETAILS_PATH: &str = "/app/profile/birth-details/remove";
/// The native multipart upload the page's avatar card posts to. Sibling of
/// [`PROFILE_PATH`] so a relative resolution from that page still lands here.
pub const PROFILE_AVATAR_PATH: &str = "/app/avatar";

/// The SSH key card's native add form posts here.
pub const PROFILE_SSH_KEYS_PATH: &str = "/app/profile/ssh-keys";

/// The signature card's native form posts here. Sibling of [`PROFILE_PATH`]
/// so a relative resolution from that page still lands here.
pub const PROFILE_MAIL_SIGNATURE_PATH: &str = "/app/profile/mail-signature";

/// The calendar invitation card's native form posts here.
pub const PROFILE_CALENDAR_INVITES_PATH: &str = "/app/profile/calendar-invites";

pub const WORKSPACE_CREDIT_HREF: &str = "/app/profile#workspace-credit";
pub const WORKSPACE_CREDIT_TOP_UP_PATH: &str = "/app/profile/workspace-credit/top-up";
pub const WORKSPACE_CREDIT_RETURN_PATH: &str = "/app/profile/workspace-credit/return";
/// Opens the client's personal Project, creating it the first time.
pub const PERSONAL_PROJECT_PATH: &str = "/portal/profile/personal-project";

/// The `?ssh_key=` / `?signature=` outcome the profile page's forms redirect
/// back with — fixed codes, never the submitted text.
#[derive(Deserialize, Serialize, Clone, Default, PartialEq, Eq)]
pub struct ProfileQuery {
    #[serde(default)]
    pub ssh_key: Option<String>,
    #[serde(default)]
    pub ssh_key_error: Option<String>,
    #[serde(default)]
    pub signature: Option<String>,
    #[serde(default)]
    pub signature_error: Option<String>,
    #[serde(default)]
    pub birth_details: Option<String>,
    #[serde(default)]
    pub calendar_invites: Option<String>,
    #[serde(default)]
    pub top_up: Option<String>,
    /// `updated` after the avatar form's redirect back here.
    #[serde(default)]
    pub avatar: Option<String>,
    /// Why the avatar form's image was refused.
    #[serde(default)]
    pub avatar_error: Option<String>,
}

/// The sentence for an `?avatar_error=` outcome code.
#[cfg_attr(not(feature = "server"), allow(dead_code))]
fn avatar_error_notice(code: Option<&str>) -> Option<String> {
    let notice = match code? {
        "too_large" => "That image is too large to upload. Choose a smaller one.",
        "dimensions" => "That image has too many pixels to shrink. Choose a smaller one.",
        "unreadable" => "That file could not be read as one of the image types listed below.",
        _ => return None,
    };
    Some(notice.to_string())
}

/// The calendar invitation card: whether the person gets invitations to every event on their matters.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct CalendarInvitesCard {
    pub every_event: bool,
    /// `Some` only on a simulated-matters deployment: whether the person keeps its demo matters out of their own
    /// calendar and Slack.
    #[serde(default)]
    pub demo_matters_hidden: Option<bool>,
    pub notice: Option<String>,
}

/// The sentence for a `?calendar_invites=` outcome code.
#[cfg_attr(not(feature = "server"), allow(dead_code))]
fn calendar_invites_notice(code: &str) -> Option<&'static str> {
    match code {
        "on" => Some("Saved. Events on your matters will arrive as invitations; your matters are updating now."),
        "off" => Some("Saved. You will no longer get invitations unless a matter or an event invites you."),
        "demo_hidden" => Some("Saved. Demo matters are leaving your calendar now and your Slack by the next nightly update."),
        "demo_shown" => Some("Saved. Demo matters you work will return to your calendar and Slack."),
        "unavailable" => Some("Your choice could not be saved right now. Try again later."),
        _ => None,
    }
}

/// The signature card: the attorney's stored block plus the outcome flash.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct SignatureCard {
    /// The stored signature, prefilled into the form. Empty when none is set
    /// yet — the attorney starts from a blank block, not an error.
    pub body: String,
    /// `false` when the signature store could not be read; the card says so
    /// rather than offering a form that would silently overwrite.
    pub available: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

/// The sentence for a `?signature=` outcome code.
#[cfg_attr(not(feature = "server"), allow(dead_code))]
fn signature_notice(code: &str) -> Option<&'static str> {
    match code {
        "saved" => Some("Signature saved."),
        _ => None,
    }
}

/// The sentence for a `?signature_error=` code.
#[cfg_attr(not(feature = "server"), allow(dead_code))]
fn signature_error_sentence(code: &str) -> &'static str {
    match code {
        "invalid" => {
            "The signature could not be saved. It must not be blank, must be at most \
             2000 characters, and must not contain a `--` delimiter line — \
             Navigator adds the delimiter itself."
        }
        "not_found" => {
            "Your signature was not saved: your account has no linked Navigator profile."
        }
        "unavailable" => "Signatures are unavailable right now. Try again later.",
        _ => "The signature could not be saved.",
    }
}

/// One of the viewer's registered SSH public keys, as the card lists it.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct SshKeyRow {
    pub id: String,
    pub label: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub created_on: String,
    /// `None` until the key has reached the viewer's Forgejo account.
    pub synced_on: Option<String>,
}

/// The SSH key card: the viewer's keys plus the outcome flash.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct SshKeysCard {
    pub keys: Vec<SshKeyRow>,
    /// `false` when the key store could not be read; the card says so
    /// rather than showing an empty list.
    pub available: bool,
    pub notice: Option<String>,
    pub error: Option<String>,
}

/// The sentence for a `?ssh_key=` outcome code.
#[cfg_attr(not(feature = "server"), allow(dead_code))]
fn ssh_key_notice(code: &str) -> Option<&'static str> {
    match code {
        "added" => Some("SSH key added."),
        "removed" => Some("SSH key removed."),
        _ => None,
    }
}

/// The sentence for a `?ssh_key_error=` code.
#[cfg_attr(not(feature = "server"), allow(dead_code))]
fn ssh_key_error(code: &str) -> &'static str {
    match code {
        "invalid" => {
            "That is not an accepted SSH public key. Paste one ed25519 or ECDSA public key \
             (the .pub file), never the private key."
        }
        "duplicate" => "That SSH key is already registered.",
        "not_member" => "Only a Firm member can register an SSH key.",
        "not_found" => "That SSH key was not found.",
        "unavailable" => "SSH keys are unavailable right now. Try again later.",
        _ => "The SSH key could not be saved.",
    }
}

/// The rendered self-service profile page.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProfileView {
    /// The resolved brand's tokens stylesheet href, so the page wears its own
    /// palette rather than the firm's on a non-default host.
    #[serde(default)]
    pub tokens_href: String,
    /// The deploy's firm name, for the document title.
    #[serde(default)]
    pub firm_name: String,
    pub role: ViewerRole,
    /// `None` when the session carries no linked person — unreachable outside
    /// a test harness edge case, since every route this page mounts on
    /// requires an authenticated session with a linked `persons` row.
    pub fields: Option<ProfileFields>,
    /// The deploy's brand mark for the navbar. `None` when the mounted brand
    /// configures none.
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    /// Neon Law's own profile page, where the viewer's settings apply across
    /// every brand. Empty on Neon's own host, which already is that page.
    #[serde(default)]
    pub account_settings_href: String,
}

/// The shared account-settings page on Neon Law's host, or empty when this
/// request is already on it.
#[cfg(feature = "server")]
fn account_settings_href() -> String {
    if views::brand::brand_key() == views::brand::BrandKey::Neon {
        return String::new();
    }
    let host = std::env::var("NAVIGATOR_PUBLIC_HOST").ok();
    let origin = views::brand::BrandKey::Neon.public_home_href_for(host.as_deref());
    format!("{origin}{PROFILE_PATH}")
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
struct BirthDetailsCard {
    available: bool,
    saved: bool,
    date: String,
    time: String,
    city: String,
    country: String,
    outcome: Option<String>,
}

#[cfg(feature = "server")]
async fn load_birth_details(
    application_store: &store::application_store::ApplicationStore,
    outcome: Option<String>,
) -> Option<BirthDetailsCard> {
    let person_id = crate::personal_chart::birth_details_person().await?;
    let mut card = BirthDetailsCard {
        outcome,
        ..BirthDetailsCard::default()
    };
    if let Ok(db) = application_store.postgres().await {
        match store::person_birth_details::read(&db, person_id).await {
            Ok(Some(birth)) => {
                card.available = true;
                card.saved = true;
                card.date = birth.birth_date.to_string();
                card.time = birth.birth_time.to_string();
                card.city = birth.city;
                card.country = birth.country;
            }
            Ok(None) => card.available = true,
            Err(_) => (),
        }
    }
    Some(card)
}

/// The caller's own prefilled fields.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProfileFields {
    pub name: String,
    pub email: String,
    pub csrf_token: String,
    /// Public availability applies only to firm-tier avatars. This derives
    /// from the current `person.role`, not a potentially stale session role.
    pub avatar_is_public: bool,
    /// Names the stored avatar in the preview's address, so a new upload is
    /// never shown from the browser's cache. `None` while the initials stand in.
    #[serde(default)]
    pub avatar_version: Option<String>,
    /// The avatar form's redirect landed here after a save.
    #[serde(default)]
    pub avatar_updated: bool,
    /// Why the image just submitted was refused.
    #[serde(default)]
    pub avatar_error: Option<String>,
    /// The SSH key card, for a Firm-tier viewer only.
    #[serde(default)]
    pub ssh_keys: Option<SshKeysCard>,
    /// The signature card, for a Firm-tier viewer only — the attorney's own
    /// mail signature (LAW-280).
    #[serde(default)]
    pub signature: Option<SignatureCard>,
    #[serde(default)]
    birth_details: Option<BirthDetailsCard>,
    /// The calendar invitation card, for a Firm-tier viewer only.
    #[serde(default)]
    pub calendar_invites: Option<CalendarInvitesCard>,
    #[serde(default)]
    workspace_credit: Option<WorkspaceCreditCard>,
    #[serde(default)]
    personal_project: Option<PersonalProjectCard>,
}

/// The viewer's personal Project at this Firm: its address, or `None` before it is opened.
/// `signals` names it for a Firm that wears the Signals Brand.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct PersonalProjectCard {
    href: Option<String>,
    signals: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
struct WorkspaceCreditCard {
    cents: i64,
    notice: Option<String>,
}

#[cfg(feature = "server")]
async fn load_workspace_credit(
    db: &store::application_store::ApplicationStore,
    person: uuid::Uuid,
    outcome: Option<&str>,
) -> Result<Option<WorkspaceCreditCard>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let brand = crate::app_chrome::request_brand().await;
    let Some(firm) = store::firms::firm_id_for_brand_key(db, brand.as_str())
        .await
        .map_err(server_error)?
    else {
        return Ok(None);
    };
    let pg = db.postgres().await.map_err(server_error)?;
    let cents = match store::personal_projects::credit_project(&pg, person, firm)
        .await
        .map_err(server_error)?
    {
        Some(project) => store::workspace_credit::balance(&pg, firm, project)
            .await
            .map_err(server_error)?
            .display_cents(),
        None => 0,
    };
    let notice = match outcome {
        Some("minimum") => Some("Enter a whole dollar amount of at least $10."),
        Some("open") => Some("You already have a top-up in progress."),
        Some("unavailable") => Some("Checkout is unavailable. Try again later."),
        Some("pending") => Some("Your balance updates once Stripe confirms payment."),
        _ => None,
    }
    .map(str::to_owned);
    Ok(Some(WorkspaceCreditCard { cents, notice }))
}

/// A client always has the card; a Firm-tier viewer has it once they own a
/// personal Project.
#[cfg(feature = "server")]
async fn load_personal_project(
    db: &store::application_store::ApplicationStore,
    person: uuid::Uuid,
    role: store::persons::Role,
) -> Result<Option<PersonalProjectCard>, ServerFnError> {
    use crate::lawyer_project_detail::server_error;
    let client = role == store::persons::Role::Client;
    let brand = crate::app_chrome::request_brand().await;
    let Some(firm) = store::firms::firm_id_for_brand_key(db, brand.as_str())
        .await
        .map_err(server_error)?
    else {
        return Ok(None);
    };
    let pg = db.postgres().await.map_err(server_error)?;
    let project = match store::personal_projects::credit_project(&pg, person, firm)
        .await
        .map_err(server_error)?
    {
        Some(id) => store::projects::find_by_id(db, id)
            .await
            .map_err(server_error)?,
        None => None,
    };
    let signals = store::firms::firm_id_for_brand_key(db, views::brand::BrandKey::Signals.as_str())
        .await
        .map_err(server_error)?
        == Some(firm);
    let headers = dioxus_fullstack_core::FullstackContext::extract::<axum::http::HeaderMap, _>()
        .await
        .unwrap_or_default();
    let authority = headers
        .get(axum::http::header::HOST)
        .and_then(|host| host.to_str().ok());
    let href = project.map(|project| {
        if !client {
            return format!("/app/projects/{}", project.code);
        }
        // The Project opens only on the Brand that holds it.
        (project.brand != brand.as_str())
            .then(|| views::brand::project_portal_href(&project.brand, &project.code, authority))
            .flatten()
            .unwrap_or_else(|| format!("/portal/projects/{}", project.code))
    });
    Ok((client || href.is_some()).then_some(PersonalProjectCard { href, signals }))
}

fn personal_project_card(card: &PersonalProjectCard, csrf: &str) -> Element {
    let (heading, open) = if card.signals {
        ("Signals", "Open Signals")
    } else {
        ("Your personal Project", "Open your Project")
    };
    rsx! {
        section { id: "personal-project", class: "nav-card", aria_label: heading,
            h2 { {heading} }
            p { "Your own Project at this Firm. It holds your Workspace Credit." }
            if let Some(href) = &card.href {
                a { class: "nav-btn nav-btn--primary", href: "{href}", {open} }
            } else {
                form { method: "post", action: PERSONAL_PROJECT_PATH,
                    input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                    button { r#type: "submit", class: "nav-btn nav-btn--primary", {open} }
                }
            }
        }
    }
}

fn workspace_credit_card(card: &WorkspaceCreditCard, csrf: &str) -> Element {
    let balance = crate::portal_project_detail::format_usd(card.cents);
    rsx! {
        section { id: "workspace-credit", class: "nav-card", aria_label: "Workspace Credit",
            h2 { "Workspace Credit" }
            p { "Available for Assistant Chat at this Firm: {balance}" }
            if let Some(notice) = &card.notice {
                p { role: "status", "{notice}" }
            }
            form { method: "post", action: WORKSPACE_CREDIT_TOP_UP_PATH,
                input { r#type: "hidden", name: "_csrf", value: "{csrf}" }
                label { r#for: "credit-dollars", "Top-up amount in dollars" }
                input { id: "credit-dollars", class: "nav-input", r#type: "number",
                    name: "dollars", min: "10", step: "1", value: "10", required: true }
                button { r#type: "submit", class: "nav-btn nav-btn--primary", "Top up" }
            }
        }
    }
}

/// Read the viewer's SSH keys for the card. A store that cannot be reached
/// yields an unavailable card, never a failed page.
#[cfg(feature = "server")]
async fn load_ssh_keys(person_id: uuid::Uuid, query: ProfileQuery) -> SshKeysCard {
    let notice = query
        .ssh_key
        .as_deref()
        .and_then(ssh_key_notice)
        .map(str::to_string);
    let error = query
        .ssh_key_error
        .as_deref()
        .map(|code| ssh_key_error(code).to_string());
    let listed = match store::postgres::PostgresDb::from_env().await {
        Ok(pg) => store::ssh_public_keys::list_for_person(&pg, person_id)
            .await
            .ok(),
        Err(_) => None,
    };
    let available = listed.is_some();
    let keys = listed
        .unwrap_or_default()
        .into_iter()
        .map(|key| SshKeyRow {
            id: key.id.to_string(),
            label: key.label,
            algorithm: key.algorithm,
            fingerprint: key.fingerprint,
            created_on: key.created_at.format("%Y-%m-%d").to_string(),
            synced_on: key
                .last_synced_at
                .map(|at| at.format("%Y-%m-%d").to_string()),
        })
        .collect();
    SshKeysCard {
        keys,
        available,
        notice,
        error,
    }
}

/// Read the viewer's mail signature for the card. A store that cannot be
/// reached yields an unavailable card, never a failed page — and never a
/// form that would overwrite a block the card could not read.
#[cfg(feature = "server")]
async fn load_signature(
    application_store: &store::application_store::ApplicationStore,
    person_id: uuid::Uuid,
    query: ProfileQuery,
) -> SignatureCard {
    let notice = query
        .signature
        .as_deref()
        .and_then(signature_notice)
        .map(str::to_string);
    let error = query
        .signature_error
        .as_deref()
        .map(|code| signature_error_sentence(code).to_string());
    let stored = match store::postgres::PostgresDb::from_env().await {
        Ok(pg) => store::mail_signatures::for_person(application_store, &pg, person_id)
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    match stored {
        Some(signature) => SignatureCard {
            body: signature.body,
            available: true,
            notice,
            error,
        },
        None => SignatureCard {
            body: String::new(),
            available: false,
            notice,
            error,
        },
    }
}

/// The calendar invitation card for a Firm-tier viewer.
#[cfg(feature = "server")]
async fn load_calendar_invites(
    person_id: uuid::Uuid,
    outcome: Option<&str>,
) -> CalendarInvitesCard {
    let every_event = match store::postgres::PostgresDb::application().await {
        Ok(db) => store::project_calendar::matter_invites(&db, person_id)
            .await
            .unwrap_or(false),
        Err(_) => false,
    };
    let demo_matters_hidden = if store::config::simulated_matters() {
        Some(
            store::persons::simulated_matters_hidden(person_id)
                .await
                .unwrap_or(false),
        )
    } else {
        None
    };
    CalendarInvitesCard {
        every_event,
        demo_matters_hidden,
        notice: outcome
            .and_then(calendar_invites_notice)
            .map(str::to_string),
    }
}

#[cfg(feature = "server")]
async fn load_profile(role: ViewerRole) -> Result<ProfileView, ServerFnError> {
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();

    let crate::portal_project_list::PersonId(person_id) =
        dioxus_fullstack_core::FullstackContext::extract::<
            axum::Extension<crate::portal_project_list::PersonId>,
            _,
        >()
        .await
        .map(|axum::Extension(id)| id)
        .unwrap_or_default();
    let person_id = person_id.and_then(|raw| raw.parse::<uuid::Uuid>().ok());

    let tokens_href = crate::app_chrome::app_tokens_href_from_context().await;
    let firm_name = crate::app_chrome::firm_name_from_context().await;
    let logo = crate::app_chrome::app_logo_from_context().await;

    let profile = |fields| ProfileView {
        tokens_href,
        firm_name,
        role,
        fields,
        logo,
        account_settings_href: account_settings_href(),
    };
    let Some(person_id) = person_id else {
        return Ok(profile(None));
    };

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let person = store::persons::find_by_id(&application_store, person_id)
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?;
    let Some(person) = person else {
        return Ok(profile(None));
    };

    let firm_tier = !matches!(person.role, store::persons::Role::Client);
    let query =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<ProfileQuery>, _>()
            .await
            .map(|axum::extract::Query(query)| query)
            .unwrap_or_default();
    let birth_details = load_birth_details(&application_store, query.birth_details.clone()).await;
    let calendar_invites = if firm_tier {
        Some(load_calendar_invites(person_id, query.calendar_invites.as_deref()).await)
    } else {
        None
    };
    let workspace_credit = if firm_tier {
        None
    } else {
        load_workspace_credit(&application_store, person_id, query.top_up.as_deref()).await?
    };
    let personal_project =
        load_personal_project(&application_store, person_id, person.role).await?;
    let (ssh_keys, signature) = if firm_tier {
        (
            Some(load_ssh_keys(person_id, query.clone()).await),
            Some(load_signature(&application_store, person_id, query.clone()).await),
        )
    } else {
        (None, None)
    };
    Ok(profile(Some(ProfileFields {
        name: person.name,
        email: person.email,
        csrf_token,
        avatar_is_public: firm_tier,
        avatar_version: avatar_version(person.profile_image_url.as_deref()),
        avatar_updated: query.avatar.as_deref() == Some("updated"),
        avatar_error: avatar_error_notice(query.avatar_error.as_deref()),
        ssh_keys,
        signature,
        birth_details,
        calendar_invites,
        workspace_credit,
        personal_project,
    })))
}

/// A token that changes with the stored avatar, so a replaced photo is fetched
/// anew instead of served from the browser's cache.
#[cfg(feature = "server")]
fn avatar_version(stored: Option<&str>) -> Option<String> {
    use std::hash::{Hash, Hasher};
    stored.map(|stored| {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        stored.hash(&mut hasher);
        format!("{:x}", hasher.finish())
    })
}

/// Load the profile page: every authenticated tier reaches this — there is no
/// role check here, unlike every other `get_*` loader in this crate.
#[server]
pub async fn get_profile() -> Result<ProfileView, ServerFnError> {
    crate::server_store::with_request_store(Box::pin(async {
        let role =
            dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
                .await
                .map(|axum::Extension(role)| role)
                .unwrap_or_default();
        load_profile(role).await
    }))
    .await
}

/// The `/app/profile` page.
#[component]
pub fn Profile() -> Element {
    let resource = use_server_future(get_profile)?;
    render_profile(&resource)
}

/// The avatar preview and self-service upload form, a sibling `FormCard` to
/// the read-only contact card below it — the two need different `enctype`s,
/// and `FormCard` only supports one per `<form>`.
fn avatar_upload_card(fields: &ProfileFields, role: ViewerRole) -> Element {
    let csrf_token = fields.csrf_token.as_str();
    let avatar_is_public = fields.avatar_is_public;
    let route = if role == ViewerRole::Client {
        "/portal/me/avatar"
    } else {
        "/app/me/avatar"
    };
    let preview = fields.avatar_version.as_ref().map_or_else(
        || route.to_string(),
        |version| format!("{route}?v={version}"),
    );
    let help = if avatar_is_public {
        "PNG or JPEG, up to 25 MB. A large photo is shrunk to fit. Replaces any existing avatar."
    } else {
        "PNG or JPEG, up to 25 MB, or WebP, up to 5 MB. A large photo is shrunk to fit. Replaces any existing avatar."
    };
    rsx! {
        section { id: "profile-avatar", class: "person-avatar",
            h2 { "Avatar" }
            img {
                class: "person-avatar__preview",
                src: "{preview}",
                alt: "Your profile photo",
                width: "96",
                height: "96",
            }
            if fields.avatar_updated {
                p { class: "nav-muted", role: "status", "Avatar updated." }
            }
            if let Some(error) = &fields.avatar_error {
                p { class: "nav-form-error", role: "alert", "{error}" }
            }
            if avatar_is_public {
                p { class: "form-help", "Your avatar will be publicly available." }
            }
            FormCard {
                title: "Upload avatar".to_string(),
                action: if role == ViewerRole::Client { "/portal/avatar".to_string() } else { PROFILE_AVATAR_PATH.to_string() },
                submit_label: "Upload".to_string(),
                heading: Heading::H2,
                multipart: true,
                csrf_token: Some(csrf_token.to_string()),
                fields: vec![
                    Field::file("Avatar", "file")
                        .id("profile-avatar-file")
                        .required()
                        .help(help),
                ],
            }
        }
    }
}

/// The read-only contact card: name and email, for context. Email is
/// disabled — greyed out — with a note to contact the firm instead of
/// offering a Save that would drift from the sign-in identity.
fn contact_card(fields: &ProfileFields) -> Element {
    rsx! {
        section { id: "profile-details",
            h2 { "Details" }
            FormCard {
                title: "Contact".to_string(),
                action: PROFILE_PATH.to_string(),
                submit_label: String::new(),
                heading: Heading::H2,
                read_only: true,
                fields: vec![
                    Field::text("Name", "name", fields.name.clone()).disabled(),
                    Field::email("Email", "email", fields.email.clone())
                        .disabled()
                        .help("Contact us to update your email address."),
                ],
            }
        }
    }
}

/// The SSH key card: the viewer's keys with a remove button each, then the
/// add form. Only the public key is ever asked for.
fn ssh_keys_card(card: &SshKeysCard, csrf_token: &str) -> Element {
    rsx! {
        section { id: "profile-ssh-keys",
            h2 { "SSH keys" }
            p { class: "nav-muted",
                "Navigator adds these keys to your account on the Firm's source forge, \
                 and removes them when you remove them here or leave the Firm."
            }
            if let Some(error) = card.error.as_ref() {
                p { class: "nav-form-error", role: "alert", "{error}" }
            }
            if let Some(notice) = card.notice.as_ref() {
                p { role: "status", "{notice}" }
            }
            if !card.available {
                p { "SSH keys are unavailable right now." }
            } else if card.keys.is_empty() {
                p { "You have no SSH keys yet." }
            } else {
                div { class: "nav-table-wrap",
                    table { class: "nav-table",
                        thead {
                            tr {
                                th { "Label" }
                                th { "Type" }
                                th { "Fingerprint" }
                                th { "Added" }
                                th { "On the forge" }
                                th { "" }
                            }
                        }
                        tbody {
                            for key in card.keys.iter().cloned() {
                                tr { class: "ssh-key-row", key: "{key.id}",
                                    td { "{key.label}" }
                                    td { "{key.algorithm}" }
                                    td { code { "{key.fingerprint}" } }
                                    td { "{key.created_on}" }
                                    td {
                                        match key.synced_on.as_ref() {
                                            Some(on) => rsx! { "Synced {on}" },
                                            None => rsx! { "Not yet" },
                                        }
                                    }
                                    td {
                                        form {
                                            class: "nav-form",
                                            method: "post",
                                            action: "{PROFILE_SSH_KEYS_PATH}/{key.id}/delete",
                                            "aria-label": "Remove {key.label}",
                                            input { r#type: "hidden", name: "_csrf", value: "{csrf_token}" }
                                            button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Remove" }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if card.available {
                FormCard {
                    title: "Add an SSH key".to_string(),
                    action: PROFILE_SSH_KEYS_PATH.to_string(),
                    submit_label: "Add key".to_string(),
                    heading: Heading::H2,
                    csrf_token: Some(csrf_token.to_string()),
                    fields: vec![
                        Field::textarea("Public key", "public_key", "", 3)
                            .id("profile-ssh-key")
                            .required()
                            .help("Paste one ed25519 or ECDSA public key, the contents of your .pub file. Never paste a private key."),
                        Field::text("Label", "label", "")
                            .maxlength(100)
                            .help("Optional. Defaults to the key's comment."),
                    ],
                }
            }
        }
    }
}

/// The signature card: the attorney's own mail signature, prefilled from the
/// stored row, saving through the self-service route. A store the page could
/// not read keeps the form off the card, so a save cannot overwrite a block
/// the card never saw.
fn signature_card(card: &SignatureCard, csrf_token: &str) -> Element {
    rsx! {
        section { id: "profile-signature",
            h2 { "Email signature" }
            p { class: "nav-muted",
                "The block that signs your Gmail drafts. Navigator adds the `-- ` delimiter \
                 line above it when drafting, so never include the delimiter here."
            }
            if let Some(error) = card.error.as_ref() {
                p { class: "nav-form-error", role: "alert", "{error}" }
            }
            if let Some(notice) = card.notice.as_ref() {
                p { role: "status", "{notice}" }
            }
            if !card.available {
                p { "Your signature is unavailable right now. Try again later." }
            } else {
                FormCard {
                    title: "Email signature".to_string(),
                    action: PROFILE_MAIL_SIGNATURE_PATH.to_string(),
                    submit_label: "Save signature".to_string(),
                    heading: Heading::H2,
                    csrf_token: Some(csrf_token.to_string()),
                    fields: vec![
                        Field::textarea("Signature", "body", card.body.clone(), 6)
                            .id("profile-signature-body")
                            .help("At most 2000 characters."),
                    ],
                }
            }
        }
    }
}

/// The person's own invitation choice for every event on their matters.
fn calendar_invites_card(card: &CalendarInvitesCard, csrf_token: &str) -> Element {
    let mut fields = vec![
        Field::checkbox(
            "Invite me to every event on my matters",
            "invites",
            "on",
            card.every_event,
        )
        .id("profile-calendar-invites")
        .help("Applies to every matter you work, including new ones. A matter’s or an event’s own invitation choice still applies."),
    ];
    if let Some(hidden) = card.demo_matters_hidden {
        fields.push(
            Field::checkbox(
                "Keep demo matters out of my calendar and Slack",
                "hide_demo",
                "on",
                hidden,
            )
            .id("profile-hide-demo-matters")
            .help("This site holds demo matters. When checked, their matter calendars leave your own calendar list, you get no invitations to their events, and you leave their Slack channels."),
        );
    }
    rsx! {
        section { id: "calendar-invites",
            h2 { "Calendar invitations" }
            p { class: "nav-muted",
                "Every matter’s events are on its matter calendar. Turn this on to also get an invitation at your \
                 email for every hearing, deposition, meeting, call, deadline and task on the matters you work, so \
                 your day shows on your own calendar without adding each matter calendar."
            }
            if let Some(notice) = card.notice.as_ref() {
                p { role: "status", "{notice}" }
            }
            FormCard {
                title: "Your choice".to_string(),
                action: PROFILE_CALENDAR_INVITES_PATH.to_string(),
                submit_label: "Save".to_string(),
                heading: Heading::H2,
                csrf_token: Some(csrf_token.to_string()),
                fields,
            }
        }
    }
}

fn birth_details_card(card: &BirthDetailsCard, csrf_token: &str, role: ViewerRole) -> Element {
    rsx! {
        section { id: "birth-details",
            h2 { "Birth details" }
            p { class: "nav-muted", "Your birth details are saved to your profile so you can calculate your own astrology chart." }
            match card.outcome.as_deref() {
                Some("removed") => rsx! { p { role: "status", "Birth details removed." } },
                Some("invalid") => rsx! {
                    p { role: "alert", "Enter a birth date from 1900 to 2049, a local time, and a recognized city and country." }
                },
                Some("unavailable") => rsx! { p { role: "alert", "The change could not be saved. Try again." } },
                _ => rsx! {},
            }
            if card.available && !csrf_token.is_empty() {
                form { class: "nav-form", method: "post", action: if role == ViewerRole::Client { "/portal/profile/birth-details" } else { BIRTH_DETAILS_PATH }, autocomplete: "off", "aria-label": "Birth details",
                    input { r#type: "hidden", name: "_csrf", value: "{csrf_token}" }
                    label { class: "nav-field",
                        span { class: "nav-label", "Birth date" }
                        input { class: "nav-input", r#type: "date", name: "birth_date",
                            min: "1900-01-01", max: "2049-12-31", value: "{card.date}", required: true }
                    }
                    label { class: "nav-field",
                        span { class: "nav-label", "Local birth time" }
                        input { class: "nav-input", r#type: "time", name: "birth_time",
                            value: "{card.time}", step: "1", required: true }
                    }
                    label { class: "nav-field",
                        span { class: "nav-label", "Birth city" }
                        input { class: "nav-input", name: "city", value: "{card.city}", maxlength: "128", required: true }
                    }
                    label { class: "nav-field",
                        span { class: "nav-label", "Birth country (name or two-letter code)" }
                        input { class: "nav-input", name: "country", value: "{card.country}", maxlength: "128", required: true }
                    }
                    button { class: "nav-btn nav-btn--primary", r#type: "submit", "Save and view chart" }
                }
                if card.saved {
                    form { class: "nav-form", method: "post", action: if role == ViewerRole::Client { "/portal/profile/birth-details/remove" } else { REMOVE_BIRTH_DETAILS_PATH },
                        input { r#type: "hidden", name: "_csrf", value: "{csrf_token}" }
                        button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Remove birth details" }
                    }
                }
            } else {
                p { "Your birth details are unavailable right now." }
            }
        }
    }
}

/// Render the resolved profile page.
fn render_profile(resource: &Resource<Result<ProfileView, ServerFnError>>) -> Element {
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "profile", p { "Failed to load your profile." } }
            }
        }
        None => {
            return rsx! {
                main { id: "profile", p { "Loading…" } }
            }
        }
    };

    let page_title = format!("{} | Profile", view.firm_name);

    rsx! {
        document::Title { "{page_title}" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        crate::redesign::AppShell { active: "", path: if view.role == ViewerRole::Client { "/portal/profile" } else { crate::app_chrome::APP_PROFILE_HREF },
        div { id: "profile", class: "nav-theme", tabindex: "-1",
            header { class: "page-header",
                h1 { "Your profile" }
            }
            if !view.account_settings_href.is_empty() {
                p { class: "nav-muted",
                    "Settings that apply across every brand live on "
                    a { href: "{view.account_settings_href}", "your Neon Law account page" }
                    "."
                }
            }
            match &view.fields {
                Some(fields) => rsx! {
                    if let Some(card) = fields.birth_details.as_ref() {
                        {birth_details_card(card, &fields.csrf_token, view.role)}
                    }
                    {avatar_upload_card(fields, view.role)}
                    {contact_card(fields)}
                    if let Some(card) = &fields.personal_project {
                        {personal_project_card(card, &fields.csrf_token)}
                    }
                    if let Some(card) = &fields.workspace_credit {
                        {workspace_credit_card(card, &fields.csrf_token)}
                    }
                    if let Some(card) = fields.calendar_invites.as_ref() {
                        {calendar_invites_card(card, &fields.csrf_token)}
                    }
                    if let Some(card) = fields.signature.as_ref() {
                        {signature_card(card, &fields.csrf_token)}
                    }
                    if let Some(card) = fields.ssh_keys.as_ref() {
                        {ssh_keys_card(card, &fields.csrf_token)}
                    }
                },
                None => rsx! {
                    p { "Your session has no linked profile to show." }
                },
            }
        }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ssr(app: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    fn sample_fields() -> ProfileFields {
        ProfileFields {
            name: "Libra Scales".to_string(),
            email: "libra@example.com".to_string(),
            csrf_token: "csrf-token".to_string(),
            avatar_is_public: false,
            avatar_version: None,
            avatar_updated: false,
            avatar_error: None,
            ssh_keys: None,
            signature: None,
            birth_details: None,
            calendar_invites: None,
            workspace_credit: None,
            personal_project: None,
        }
    }

    #[test]
    fn the_personal_project_card_links_or_opens_the_project() {
        let existing = ssr(|| {
            let href = Some("/portal/projects/navigator-synthetic".to_string());
            personal_project_card(
                &PersonalProjectCard {
                    href,
                    signals: false,
                },
                "csrf-token",
            )
        });
        assert!(existing.contains(r#"href="/portal/projects/navigator-synthetic""#));
        assert!(!existing.contains("<form"), "{existing}");
        assert!(existing.contains("Your personal Project"));
        let first = ssr(|| {
            personal_project_card(
                &PersonalProjectCard {
                    href: None,
                    signals: true,
                },
                "csrf-token",
            )
        });
        assert!(first.contains("<h2>Signals</h2>"), "{first}");
        assert!(first.contains(r#"action="/portal/profile/personal-project""#));
        assert!(first.contains(r#"value="csrf-token""#), "{first}");
    }

    fn calendar_invites_on_app() -> Element {
        let card = CalendarInvitesCard {
            every_event: true,
            demo_matters_hidden: None,
            notice: calendar_invites_notice("on").map(str::to_string),
        };
        calendar_invites_card(&card, "csrf-token")
    }

    fn demo_matters_hidden_app() -> Element {
        let card = CalendarInvitesCard {
            every_event: false,
            demo_matters_hidden: Some(true),
            notice: calendar_invites_notice("demo_hidden").map(str::to_string),
        };
        calendar_invites_card(&card, "csrf-token")
    }

    #[test]
    fn only_a_demo_site_offers_to_keep_demo_matters_out() {
        let demo = ssr(demo_matters_hidden_app);
        assert!(demo.contains(r#"name="hide_demo""#), "{demo}");
        assert!(demo.contains("leave your own calendar list"), "{demo}");
        assert!(
            demo.contains("Demo matters are leaving your calendar"),
            "{demo}"
        );
        let real = ssr(calendar_invites_on_app);
        assert!(!real.contains("hide_demo"), "{real}");
    }

    fn calendar_invites_off_app() -> Element {
        calendar_invites_card(&CalendarInvitesCard::default(), "csrf-token")
    }

    #[test]
    fn the_calendar_invitation_card_posts_the_viewers_own_choice() {
        let on = ssr(calendar_invites_on_app);
        assert!(
            on.contains(r#"action="/app/profile/calendar-invites""#),
            "{on}"
        );
        assert!(
            on.contains(r#"name="invites""#) && on.contains(r#"value="on""#),
            "{on}"
        );
        assert!(on.contains("checked"), "a saved choice shows checked: {on}");
        assert!(on.contains("your matters are updating now"), "{on}");
        assert!(
            on.contains("deadline and task on the matters you work"),
            "{on}"
        );
        assert!(
            !on.contains("person_id"),
            "no subject field on the form: {on}"
        );
        let off = ssr(calendar_invites_off_app);
        assert!(!off.contains("checked"), "off by default: {off}");
        assert!(!off.contains(r#"role="status""#), "{off}");
    }

    fn signature_app() -> Element {
        let card = SignatureCard {
            body: "Example Attorney\nConfidential: intended recipient only.".to_string(),
            available: true,
            notice: None,
            error: Some(signature_error_sentence("invalid").to_string()),
        };
        signature_card(&card, "csrf-token")
    }

    fn fresh_signature_app() -> Element {
        let card = SignatureCard {
            body: String::new(),
            available: true,
            notice: Some(signature_notice("saved").unwrap().to_string()),
            error: None,
        };
        signature_card(&card, "csrf-token")
    }

    fn unavailable_signature_app() -> Element {
        let card = SignatureCard {
            body: String::new(),
            available: false,
            notice: None,
            error: None,
        };
        signature_card(&card, "csrf-token")
    }

    fn ssh_keys_app() -> Element {
        let card = SshKeysCard {
            keys: vec![SshKeyRow {
                id: "00000000-0000-0000-0000-000000000001".to_string(),
                label: "laptop".to_string(),
                algorithm: "ssh-ed25519".to_string(),
                fingerprint: "SHA256:synthetic".to_string(),
                created_on: "2026-11-01".to_string(),
                synced_on: None,
            }],
            available: true,
            notice: None,
            error: Some(ssh_key_error("invalid").to_string()),
        };
        ssh_keys_card(&card, "csrf-token")
    }

    #[test]
    fn the_ssh_key_card_lists_keys_with_remove_forms_and_an_add_form() {
        let out = ssr(ssh_keys_app);
        assert!(out.contains("SHA256:synthetic"), "{out}");
        assert!(
            out.contains(
                r#"action="/app/profile/ssh-keys/00000000-0000-0000-0000-000000000001/delete""#
            ),
            "each key carries its own remove form: {out}"
        );
        assert!(
            out.contains(r#"action="/app/profile/ssh-keys""#),
            "the add form posts to the profile's SSH key route: {out}"
        );
        assert!(out.contains(r#"name="public_key""#), "{out}");
        assert!(out.contains("Never paste a private key."), "{out}");
        assert!(out.contains("Not yet"), "an unsynced key says so: {out}");
        assert!(
            out.contains(r#"role="alert""#),
            "the error flash renders: {out}"
        );
    }

    #[test]
    fn ssh_key_flash_codes_map_to_sentences_and_ignore_unknown_notices() {
        assert_eq!(ssh_key_notice("added"), Some("SSH key added."));
        assert_eq!(ssh_key_notice("<script>"), None);
        assert_eq!(
            ssh_key_error("<script>"),
            "The SSH key could not be saved.",
            "an unknown code never echoes request text"
        );
    }

    fn avatar_app() -> Element {
        let fields = ProfileFields {
            avatar_is_public: true,
            ..sample_fields()
        };
        avatar_upload_card(&fields, ViewerRole::Lawyer)
    }

    fn private_avatar_app() -> Element {
        avatar_upload_card(&sample_fields(), ViewerRole::Lawyer)
    }

    fn contact_app() -> Element {
        contact_card(&sample_fields())
    }

    #[test]
    fn the_avatar_card_is_a_sibling_multipart_form_posting_to_the_self_service_route() {
        let out = ssr(avatar_app);
        assert!(
            out.contains(r#"enctype="multipart/form-data""#),
            "the avatar form must be multipart: {out}"
        );
        assert!(
            out.contains(r#"action="/app/avatar""#),
            "posts to the sibling /app/avatar route, not a nested child of /app/profile: {out}"
        );
        assert!(
            out.contains(r#"src="/app/me/avatar""#),
            "the preview reads the caller's own avatar route: {out}"
        );
        assert!(
            out.contains(r#"id="profile-avatar-file""#),
            "the file input carries a stable id the in-place script can find: {out}"
        );
        assert!(
            out.contains("Your avatar will be publicly available."),
            "the upload card must disclose public availability: {out}"
        );
        assert!(
            out.contains("A large photo is shrunk to fit."),
            "the upload card must say what happens to a large photo: {out}"
        );
        let csrf_pos = out.find(r#"name="_csrf""#);
        let file_pos = out.find(r#"type="file""#);
        assert!(
            csrf_pos.is_some() && file_pos.is_some() && csrf_pos < file_pos,
            "CSRF must be the first field, before the file input: {out}"
        );
    }

    #[test]
    fn a_refused_avatar_says_why_and_an_unknown_code_says_nothing() {
        fn app() -> Element {
            let fields = ProfileFields {
                avatar_error: avatar_error_notice(Some("too_large")),
                ..sample_fields()
            };
            avatar_upload_card(&fields, ViewerRole::Lawyer)
        }
        let out = ssr(app);
        assert!(
            out.contains(r#"role="alert""#) && out.contains("too large to upload"),
            "{out}"
        );
        assert!(!ssr(avatar_app).contains(r#"role="alert""#));
        assert!(avatar_error_notice(Some("dimensions")).is_some());
        assert!(avatar_error_notice(Some("unreadable")).is_some());
        assert_eq!(avatar_error_notice(Some("<script>")), None);
    }

    #[test]
    fn a_client_avatar_card_keeps_the_private_lane_copy() {
        let out = ssr(private_avatar_app);
        assert!(
            !out.contains("publicly available"),
            "client avatars must not claim public availability: {out}"
        );
        assert!(out.contains("WebP, up to 5 MB"), "{out}");
    }

    /// The contact card renders every field disabled and offers no Save — an
    /// email edit here would drift from the OIDC identity the session was
    /// minted against, so the page never invites one.
    #[test]
    fn the_contact_card_is_read_only_with_no_submit_button() {
        let out = ssr(contact_app);
        assert!(
            out.contains(r#"id="name""#) && out.contains("disabled"),
            "{out}"
        );
        assert!(!out.contains(r#"type="submit""#), "{out}");
    }

    #[test]
    fn the_email_field_carries_a_contact_us_note() {
        let out = ssr(contact_app);
        assert!(
            out.contains("Contact us to update your email address."),
            "{out}"
        );
    }

    #[test]
    fn the_name_and_email_fields_are_prefilled_from_the_caller() {
        let out = ssr(contact_app);
        assert!(out.contains(r#"value="Libra Scales""#), "{out}");
        assert!(out.contains(r#"value="libra@example.com""#), "{out}");
    }

    /// The signature card is a native form posting the body to the
    /// self-service route: CSRF first, then the prefilled textarea. The
    /// subject is never on the form — the session is the only subject.
    #[test]
    fn the_signature_card_posts_the_body_to_the_self_service_route() {
        let out = ssr(signature_app);
        assert!(
            out.contains(r#"action="/app/profile/mail-signature""#),
            "{out}"
        );
        assert!(out.contains(r#"name="body""#), "{out}");
        assert!(
            !out.contains("person_id") && !out.contains("person"),
            "no subject field on the form: {out}"
        );
        assert!(
            out.contains("Confidential: intended recipient only."),
            "the stored block prefills the textarea: {out}"
        );
        let csrf_pos = out.find(r#"name="_csrf""#);
        let body_pos = out.find(r#"name="body""#);
        assert!(
            csrf_pos.is_some() && body_pos.is_some() && csrf_pos < body_pos,
            "CSRF must be the first field, before the body textarea: {out}"
        );
        assert!(
            out.contains("never include the delimiter here"),
            "the card warns off the delimiter line: {out}"
        );
    }

    #[test]
    fn the_fresh_signature_card_starts_from_a_blank_block_with_the_saved_flash() {
        let out = ssr(fresh_signature_app);
        assert!(
            out.contains(r#"role="status""#) && out.contains("Signature saved."),
            "{out}"
        );
        assert!(!out.contains("nav-form-error"), "{out}");
    }

    #[test]
    fn the_unavailable_signature_card_keeps_the_form_off_the_page() {
        let out = ssr(unavailable_signature_app);
        assert!(out.contains("unavailable right now"), "{out}");
        assert!(!out.contains(r#"name="body""#), "{out}");
    }

    #[test]
    fn signature_flash_codes_map_to_fixed_sentences_and_ignore_unknown_codes() {
        assert_eq!(signature_notice("saved"), Some("Signature saved."));
        assert_eq!(signature_notice("<script>"), None);
        assert!(signature_error_sentence("invalid").contains("2000"));
        assert!(signature_error_sentence("invalid").contains("delimiter"));
        assert_eq!(
            signature_error_sentence("<script>"),
            "The signature could not be saved.",
            "an unknown code never echoes request text"
        );
    }
}
