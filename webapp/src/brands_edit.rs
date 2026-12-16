//! Brand presentation and separate social account connections.
//! Published logo and font assets are read-only here; the native form edits colour.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::{Card, Choice, Field, FormCard, Heading, Icon, IconName, SocialMarkGlyph};
use crate::people::ViewerRole;

/// Everything the edit page renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct BrandsEditView {
    #[serde(default)]
    pub tokens_href: String,
    #[serde(default)]
    pub firm_name: String,
    pub role: ViewerRole,
    #[serde(default)]
    pub logo: Option<crate::components::AppLogo>,
    pub key: String,
    pub fields: Option<BrandPresentationFields>,
    #[serde(default)]
    pub firm_href: Option<String>,
    #[serde(default)]
    pub social_accounts: Vec<SocialAccountView>,
    #[serde(default)]
    pub social_selections: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub publication_time: String,
    #[serde(default)]
    pub publication_zone: String,
    /// The Owner-approved website, `https://<host>`; its host is the Brand's
    /// approved email domain.
    #[serde(default)]
    pub website_url: Option<String>,
    /// Whether the Firm that owns this row wears it (`firm_brand`).
    #[serde(default)]
    pub worn_by_firm: bool,
    /// The Brand's Letterhead form, or `None` when its PostgreSQL store is
    /// not reachable on this deployment.
    #[serde(default)]
    pub letterhead: Option<LetterheadView>,
    pub csrf_token: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub notice: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct SocialAccountView {
    pub provider: String,
    pub provider_account_id: String,
    pub display_name: Option<String>,
    pub status: String,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
}

impl SocialAccountView {
    fn matches_selection(&self, selection: &str) -> bool {
        self.provider_account_id == selection
            || match self.provider.as_str() {
                "x" => self
                    .display_name
                    .as_deref()
                    .is_some_and(|name| name.eq_ignore_ascii_case(selection)),
                "threads" => self.display_name.as_deref() == Some(selection),
                "tiktok" => self
                    .display_name
                    .as_deref()
                    .is_some_and(|name| name.ends_with(&format!(" (@{selection})"))),
                _ => false,
            }
    }
}

/// Prefill for the Letterhead form: what an admin set (blank when unset), and
/// what each blank line falls back to, shown as help.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct LetterheadView {
    pub wordmark: String,
    /// `wordmark` or `logo`.
    pub mark: String,
    pub phone: String,
    pub email: String,
    pub site_url: String,
    pub postal_address: String,
    #[serde(default)]
    pub postal_preview: Option<crate::address_map::PostalAddress>,
    pub font_family: String,
    /// The Brand's uploaded font families a letterhead may be set in.
    #[serde(default)]
    pub font_choices: Vec<String>,
    /// Whether the Brand has an uploaded logo to head the letterhead.
    #[serde(default)]
    pub has_logo: bool,
    /// The Brand's name, the wordmark's fallback.
    #[serde(default)]
    pub default_wordmark: String,
    /// `contact@<brand host>`, the email's fallback, when the Brand has a site.
    #[serde(default)]
    pub default_email: Option<String>,
    /// The Brand's approved website, the site's fallback.
    #[serde(default)]
    pub default_site_url: Option<String>,
    /// The legal name of the Firm that owns the Brand, printed as-is.
    #[serde(default)]
    pub firm_legal_name: Option<String>,
    /// The face a letter wears when no font is chosen: the Brand's own
    /// uploaded face, or `None` for the renderer's default.
    #[serde(default)]
    pub default_font_family: Option<String>,
}

/// Prefill for the presentation form and the read-only upload status.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct BrandPresentationFields {
    pub name: String,
    pub typeface: String,
    pub primary_color: String,
    pub font_family: String,
    /// The uploaded logo's serving URL, when one exists.
    pub logo_url: Option<String>,
    /// The uploaded font's serving URL and its attested licence, when one
    /// exists.
    pub font: Option<(String, String)>,
    /// The registered Brand's built-in logo, when no replacement is attached.
    #[serde(default)]
    pub default_logo_url: Option<String>,
    /// The currently configured catalog typeface, separate from Firm uploads.
    #[serde(default)]
    pub default_typeface_label: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct BrandsEditQuery {
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub social_reused: bool,
    #[serde(default)]
    pub social_connected: Option<usize>,
    #[serde(default)]
    pub social_disconnected: Option<usize>,
    #[serde(default)]
    pub website_saved: bool,
    #[serde(default)]
    pub attached: bool,
    #[serde(default)]
    pub saved: Option<String>,
}

/// Load the edit form for `{key}`.
#[server]
#[allow(clippy::too_many_lines)]
pub async fn get_brands_edit() -> Result<BrandsEditView, ServerFnError> {
    let role = crate::admin_listing::require_admin().await?;
    let axum::extract::Path(key) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Path<String>, _>()
            .await?;
    let axum::extract::Query(query) = dioxus_fullstack_core::FullstackContext::extract::<
        axum::extract::Query<BrandsEditQuery>,
        _,
    >()
    .await?;
    let csrf_token = dioxus_fullstack_core::FullstackContext::extract::<
        axum::Extension<crate::csrf::CsrfToken>,
        _,
    >()
    .await
    .map(|axum::Extension(token)| token.0)
    .unwrap_or_default();

    let application_store = consume_context::<store::application_store::ApplicationStore>();
    let actor_person_id = crate::admin_listing::injected_person_id().await;
    let Some(actor_person_id) = actor_person_id else {
        return Err(ServerFnError::new(
            "The current person could not be resolved.",
        ));
    };

    let base = BrandsEditView {
        tokens_href: crate::app_chrome::app_tokens_href_from_context().await,
        firm_name: crate::app_chrome::firm_name_from_context().await,
        logo: crate::app_chrome::app_logo_from_context().await,
        role,
        key: key.clone(),
        fields: None,
        firm_href: None,
        social_accounts: Vec::new(),
        social_selections: std::collections::BTreeMap::default(),
        publication_time: String::new(),
        publication_zone: String::new(),
        website_url: None,
        worn_by_firm: false,
        letterhead: None,
        csrf_token,
        error: query.error.clone(),
        notice: if query.saved.as_deref() == Some("letterhead") {
            Some("The letterhead is saved.".to_string())
        } else if query.saved.as_deref() == Some("publication-defaults") {
            Some("The publication defaults are saved.".to_string())
        } else if query.website_saved {
            Some("The website is saved.".to_string())
        } else if query.attached {
            Some("The Firm now wears this Brand.".to_string())
        } else if query.social_reused {
            Some(
                "This saved destination is already connected with usable authorization."
                    .to_string(),
            )
        } else if query.social_connected.is_some() {
            Some(
                "Social account authorization completed. Verified connections are shown below."
                    .to_string(),
            )
        } else if query.social_disconnected.is_some() {
            Some("The account is disconnected. Its saved destination is unchanged.".to_string())
        } else {
            None
        },
    };

    let brand = match store::brands::find_by_key_for_actor(
        &application_store,
        store_role(role),
        Some(actor_person_id),
        &key,
    )
    .await
    {
        Ok(brand) => brand,
        Err(
            store::brands::BrandError::NotAuthorized
            | store::brands::BrandError::NoSuchBrand(_)
            | store::brands::BrandError::NoSuchFirm(_),
        ) => {
            dioxus_fullstack_core::FullstackContext::commit_http_status(
                axum::http::StatusCode::NOT_FOUND,
                None,
            );
            return Ok(base);
        }
        Err(error) => return Err(ServerFnError::new(error.to_string())),
    };

    let social_accounts =
        store::social_accounts::for_actor(&application_store, store_role(role), actor_person_id)
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?
            .into_iter()
            .filter(|account| account.brand_key == key)
            .map(|account| SocialAccountView {
                provider: account.provider.as_str().to_string(),
                provider_account_id: account.provider_account_id,
                display_name: account.display_name,
                status: if account.status == "connected"
                    && (!account.provider.missing_scopes(&account.scopes).is_empty()
                        || account
                            .provider
                            .token_renewal(account.expires_at, chrono::Utc::now())
                            == store::social_accounts::TokenRenewal::Reconnect)
                {
                    "reconnect needed".to_string()
                } else {
                    account.status
                },
                scopes: account.scopes,
                expires_at: account.expires_at.map(|expiry| expiry.to_rfc3339()),
            })
            .collect();

    let logo_url = brand
        .logo_object_key
        .as_deref()
        .map(|object_key| format!("/assets/{object_key}"));
    let font = brand
        .font_object_key
        .as_deref()
        .zip(brand.font_licence.as_deref())
        .map(|(object_key, licence)| (format!("/assets/{object_key}"), licence.to_string()));
    let compiled = views::brand::BrandKey::parse(&key);
    let default_logo_url = compiled.map(|key| {
        key.resolve_branding(&views::brand::DEFAULT_BRANDING)
            .firm
            .logo_href
            .to_string()
    });
    let default_typeface_label = brand
        .typeface
        .as_deref()
        .and_then(views::brand_presentation::typeface_by_id)
        .or_else(|| {
            brand
                .typeface
                .is_none()
                .then(|| compiled.map(views::brand::BrandKey::default_typeface))
                .flatten()
        })
        .map(|face| face.label.to_string());
    let worn_by_firm = match brand.firm_id {
        Some(firm_id) => store::firms::brand_keys_for_firm(&application_store, firm_id)
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?
            .contains(&key),
        None => false,
    };

    // The pool is cached once connected, so an outage after that surfaces
    // from `find`, not `from_env`: either way the Letterhead section says it
    // is unavailable and every other Brand setting stays editable.
    let letterhead = match store::postgres::PostgresDb::from_env().await {
        Ok(pg) => {
            letterhead_or_unavailable(&brand, store::brand_letterheads::find(&pg, brand.id).await)
        }
        Err(_) => None,
    };
    let defaults =
        store::brands::publication_defaults(&application_store, std::slice::from_ref(&key))
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?;

    Ok(BrandsEditView {
        letterhead,
        publication_time: defaults.get(&key).map_or_else(String::new, |settings| {
            settings.local_time.format("%H:%M").to_string()
        }),
        publication_zone: defaults.get(&key).map_or_else(String::new, |settings| {
            settings.time_zone.name().to_string()
        }),
        fields: Some(BrandPresentationFields {
            name: brand.name,
            typeface: brand.typeface.unwrap_or_default(),
            primary_color: brand.primary_color.unwrap_or_default(),
            font_family: brand.font_family.unwrap_or_default(),
            logo_url,
            font,
            default_logo_url,
            default_typeface_label,
        }),
        social_accounts,
        social_selections: store::social_account_selections::for_brand(&application_store, &key)
            .await
            .map_err(|error| ServerFnError::new(error.to_string()))?
            .into_iter()
            .map(|selection| (selection.provider, selection.provider_account_id))
            .collect(),
        firm_href: brand.firm_id.map(|id| format!("/app/admin/firms/{id}")),
        website_url: brand.website_url,
        worn_by_firm,
        ..base
    })
}

/// The Letterhead form for a stored-row read, or `None` (the unavailable
/// section) when the read failed.
#[cfg(feature = "server")]
fn letterhead_or_unavailable(
    brand: &store::brands::Brand,
    read: Result<
        Option<store::brand_letterheads::LetterheadFields>,
        store::brand_letterheads::LetterheadError,
    >,
) -> Option<LetterheadView> {
    match read {
        Ok(stored) => Some(letterhead_view(brand, stored.as_ref())),
        Err(error) => {
            tracing::error!(%error, brand = %brand.key, "brand letterhead read failed");
            None
        }
    }
}

#[cfg(feature = "server")]
fn letterhead_view(
    brand: &store::brands::Brand,
    stored: Option<&store::brand_letterheads::LetterheadFields>,
) -> LetterheadView {
    let fallback = store::brand_letterheads::resolve(brand, None);
    let stored = stored.cloned().unwrap_or_default();
    // A blank email falls back to `contact@` the letterhead's own site, so
    // the help resolves with the stored site and the email cleared.
    let default_email = store::brand_letterheads::resolve(
        brand,
        Some(&store::brand_letterheads::LetterheadFields {
            email: None,
            ..stored.clone()
        }),
    )
    .email;
    LetterheadView {
        wordmark: stored.wordmark.unwrap_or_default(),
        mark: stored.mark.as_str().to_string(),
        phone: stored.phone.unwrap_or_default(),
        email: stored.email.unwrap_or_default(),
        site_url: stored.site_url.unwrap_or_default(),
        postal_preview: stored
            .postal_address
            .as_ref()
            .map(|text| crate::address_map::from_lines(text.lines().map(str::to_string).collect())),
        postal_address: stored.postal_address.unwrap_or_default(),
        font_family: stored.font_family.unwrap_or_default(),
        font_choices: brand
            .font_family
            .clone()
            .filter(|_| brand.font_object_key.is_some())
            .into_iter()
            .collect(),
        has_logo: brand.logo_object_key.is_some(),
        default_wordmark: fallback.wordmark,
        default_email,
        default_font_family: fallback.font_family,
        default_site_url: brand.website_url.clone(),
        firm_legal_name: fallback.firm_legal_name,
    }
}

#[cfg(feature = "server")]
fn store_role(role: ViewerRole) -> store::persons::Role {
    match role {
        ViewerRole::Owner => store::persons::Role::Owner,
        ViewerRole::Admin => store::persons::Role::Admin,
        ViewerRole::Lawyer => store::persons::Role::Lawyer,
        ViewerRole::Clerk => store::persons::Role::Clerk,
        ViewerRole::Client => store::persons::Role::Client,
    }
}

/// Route entry for `/app/admin/brands/{key}/edit`.
#[component]
pub fn BrandsEdit() -> Element {
    let resource = use_server_future(get_brands_edit)?;
    let view = match &*resource.read() {
        Some(Ok(view)) => view.clone(),
        Some(Err(_)) => {
            return rsx! {
                main { id: "brands-edit", p { "Failed to load the brand." } }
            };
        }
        None => {
            return rsx! {
                main { id: "brands-edit", p { "Loading…" } }
            };
        }
    };
    brands_edit_body(&view)
}

fn presentation_form(view: &BrandsEditView, fields: &BrandPresentationFields) -> Element {
    let form_fields = vec![Field::color(
        "Primary colour",
        "primary_color",
        fields.primary_color.clone(),
    )
    .required()
    .help(
        "A #rrggbb hex. Its on-primary text (white or black, whichever contrasts more) must \
             clear WCAG AA 4.5:1, and it must clear 3:1 against the light page surface, or the \
             save is refused naming the ratio.",
    )];
    rsx! {
        FormCard {
            title: format!("Edit {}", fields.name),
            action: format!("/app/admin/brands/{}/edit", view.key),
            submit_label: "Save presentation".to_string(),
            heading: Heading::H1,
            csrf_token: Some(view.csrf_token.clone()),
            fields: form_fields,
        }
    }
}

fn logo_status(fields: &BrandPresentationFields) -> Element {
    rsx! {
        section { id: "brand-logo",
            Card {
                header: rsx! { h2 { "Logo" } },
                if let Some(url) = &fields.logo_url {
                    p { img { class: "brand-logo-preview", src: "{url}", alt: "Current logo" } }
                    p { a { href: "{url}", "Open logo asset" } }
                } else if let Some(url) = &fields.default_logo_url {
                    p { img { class: "brand-logo-preview", src: "{url}", alt: "Current built-in logo" } }
                    p { a { href: "{url}", "Open built-in logo" } }
                } else {
                    p { class: "muted", "No logo configured." }
                }
            }
        }
    }
}

fn font_status(view: &BrandsEditView, fields: &BrandPresentationFields) -> Element {
    rsx! {
        section { id: "brand-font",
            Card {
                header: rsx! { h2 { "Font" } },
                if let Some((url, licence)) = &fields.font {
                    p {
                        "Uploaded font: "
                        a { href: "{url}", "download" }
                        " (" {licence.clone()} ")"
                    }
                } else if let Some(label) = &fields.default_typeface_label {
                    p { "Current typeface: " {label.clone()} }
                    p { a { href: format!("/public/css/brand-{}-tokens.css", view.key), "Open Brand font stylesheet" } }
                } else {
                    p { class: "muted", "No font configured." }
                }
            }
        }
    }
}

fn social_accounts(view: &BrandsEditView) -> Element {
    let providers = [
        "facebook",
        "instagram",
        "threads",
        "youtube",
        "linkedin",
        "x",
        "tiktok",
    ];
    rsx! {
        section { id: "brand-social-accounts", aria_label: "Social accounts",
            h2 { "Social accounts" }
            p { "Connect accounts to let Navigator publish this Brand’s approved scheduled Posts and manage social conversations. Disconnect an account to stop." }
            div { class: "brand-social-accounts-grid",
                section { aria_label: "Meta", h3 { "Meta" }
                    p { "Facebook and Instagram share Facebook Login. Save the Page and its linked Instagram professional account, then connect Meta once. Threads requires separate authorization." }
                    for provider in ["facebook", "instagram", "threads"] { {social_provider(view, provider)} }
                }
                for provider in providers.into_iter().filter(|provider| !matches!(*provider, "facebook" | "instagram" | "threads")) {
                    {social_provider(view, provider)}
                }
            }
        }
    }
}

fn social_provider_heading(provider: &str, label: &str) -> Element {
    rsx! {
                        h3 { class: "brand-social-provider__heading",
                            match provider {
                                "youtube" => rsx! { Icon { name: IconName::YouTube } },
                                "linkedin" => rsx! { Icon { name: IconName::LinkedIn } },
                                "x" => rsx! { Icon { name: IconName::X } },
                                _ => rsx! { SocialMarkGlyph { label: label.to_string() } },
                            }
                            "{label}"
                        }
    }
}

fn social_provider(view: &BrandsEditView, provider: &str) -> Element {
    let label = match provider {
        "facebook" => "Facebook",
        "instagram" => "Instagram",
        "threads" => "Threads",
        "youtube" => "YouTube",
        "linkedin" => "LinkedIn",
        "x" => "X",
        "tiktok" => "TikTok",
        _ => provider,
    };
    let saved = view
        .social_selections
        .get(provider)
        .filter(|id| !id.is_empty());
    let input_id = format!("provider_account_id-{provider}");
    let account_label = if matches!(provider, "x" | "tiktok") {
        format!("{label} username")
    } else {
        format!("{label} account ID")
    };
    let selection_action = format!("/app/admin/brands/{}/social/{provider}/selection", view.key);
    rsx! {
                    section { class: "brand-social-provider", aria_label: "{label}",
                        {social_provider_heading(provider, label)}
                        for account in view.social_accounts.iter().filter(|account| account.provider == provider) {
                            p { "{account.display_name.as_deref().unwrap_or(&account.provider_account_id)} ({account.status})" }
                            details {
                                summary { "Authorization details" }
                                p { "Permissions: " {account.scopes.join(", ")} }
                                p { "Authorization expiry: " {account.expires_at.as_deref().unwrap_or("No scheduled expiry")} }
                            }
                            if account.status != "revoked" {
                                form {
                                    class: "nav-form",
                                    method: "post",
                                    action: format!("/app/admin/brands/{}/social/{}/{}/disconnect", view.key, provider, account.provider_account_id),
                                    aria_label: format!("Disconnect {provider} account {}", account.provider_account_id),
                                    input { class: "nav-control", r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                                    button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Disconnect" }
                                }
                            }
                        }
                        if view.social_selections.contains_key(provider) {
                            if !view.social_accounts.iter().any(|account| account.provider == provider && account.status == "connected" && view.social_selections.get(provider).is_some_and(|selection| account.matches_selection(selection))) {
                                p { "Authorization needed. Connect or reconnect this saved destination." }
                            }
                        }
                        form {
                            class: "nav-form",
                            method: "post",
                            action: format!("/app/admin/brands/{}/social/{provider}/connect", view.key),
                            aria_label: format!("Connect {provider} account"),
                            input { class: "nav-control", r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                            div { class: "nav-field",
                                label { class: "nav-label", r#for: "{input_id}", "{account_label}" }
                                input { class: "nav-input", r#type: "text", name: "provider_account_id",
                                    id: "{input_id}", required: true, readonly: saved.is_some(),
                                    value: saved.map_or("", String::as_str),
                                }
                            }
                            {social_provider_help(provider)}
                            if saved.is_none() {
                                button { class: "nav-btn nav-btn--secondary", r#type: "submit",
                                    formnovalidate: true,
                                    formaction: "{selection_action}",
                                    "Save {provider} account"
                                }
                                p { "Save the destination first, then connect. Saving does not authorize or publish." }
                            }
                            if provider != "instagram" {
                                button { class: "nav-btn nav-btn--secondary", r#type: "submit", "data-account-connect": "",
                                    if provider == "facebook" { "Connect/Reconnect Meta" } else { "Connect {provider}" }
                                }
                            } else { p { "Use Connect/Reconnect Meta after saving the linked Facebook Page." } }
                        }
                        // A saved destination changes only through this explicit Update form.
                        if let Some(saved) = saved {
                            details { class: "brand-social-provider__update",
                                summary { "Update {label} account" }
                                form {
                                    class: "nav-form",
                                    method: "post",
                                    action: "{selection_action}",
                                    aria_label: format!("Update {provider} account"),
                                    input { class: "nav-control", r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                                    div { class: "nav-field",
                                        label { class: "nav-label", r#for: "{input_id}-update", "New {account_label}" }
                                        input { class: "nav-input", r#type: "text", name: "provider_account_id",
                                            id: "{input_id}-update", value: "{saved}",
                                        }
                                    }
                                    button { class: "nav-btn nav-btn--secondary", r#type: "submit", "Save {provider} account" }
                                }
                            }
                        }
                    }
    }
}

fn social_provider_help(provider: &str) -> Element {
    let help = match provider {
        "x" => "Enter this Brand's X username without @. X publishes text only within a conservative 280-weight budget.",
        "tiktok" => "Enter this Brand's TikTok username without @. TikTok Business access approval and verified video URLs are required.",
        "threads" => "Enter this Brand's exact Threads username without @, or its provider account ID.",
        "facebook" => "Enter this Brand's exact Facebook Page ID. Meta connects only this Page and the explicitly selected linked Instagram account.",
        "instagram" => "Enter the professional Instagram account ID linked to the saved Facebook Page. Connect/Reconnect Meta verifies this link.",
        "youtube" => "Enter this Brand's exact YouTube Channel ID. Only this Channel will be connected.",
        "linkedin" => "Enter this Brand's numeric Company Page ID. LinkedIn publishes text only.",
        _ => return rsx! {},
    };
    rsx! { p { "{help}" } }
}

fn website_section(view: &BrandsEditView) -> Element {
    let help = "https only, for example https://www.example.com. Its host becomes this Brand's \
                approved email domain: people with an address there may create an account. \
                Leave blank to clear the approval.";
    rsx! {
        section { id: "brand-website-url",
            if view.role == ViewerRole::Owner {
                FormCard {
                    title: "Website".to_string(),
                    action: format!("/app/admin/brands/{}/website", view.key),
                    submit_label: "Save website".to_string(),
                    heading: Heading::H2,
                    csrf_token: Some(view.csrf_token.clone()),
                    fields: vec![Field::text(
                        "Website URL",
                        "website_url",
                        view.website_url.clone().unwrap_or_default(),
                    )
                    .help(help)],
                }
            } else {
                Card {
                    header: rsx! { h2 { "Website" } },
                    match &view.website_url {
                        Some(url) => rsx! { p { "{url}" } },
                        None => rsx! { p { class: "muted", "No approved website. The Owner approves one." } },
                    }
                }
            }
        }
    }
}

fn letterhead_fields(letterhead: &LetterheadView) -> Vec<Field> {
    let mut marks = vec![Choice::new("wordmark", "Wordmark")];
    if letterhead.has_logo || letterhead.mark == "logo" {
        marks.push(Choice::new("logo", "Uploaded logo"));
    }
    let mut fonts = vec![Choice::new(
        "",
        match &letterhead.default_font_family {
            Some(family) => format!("The Brand's face, {family}"),
            None => "The letter's default face".to_string(),
        },
    )];
    fonts.extend(
        letterhead
            .font_choices
            .iter()
            .map(|family| Choice::new(family, family)),
    );
    vec![
        Field::select("Mark", "mark", marks, Some(letterhead.mark.clone()))
            .help("What heads the letter: the wordmark, or the Brand's uploaded logo."),
        Field::text("Wordmark", "wordmark", letterhead.wordmark.clone()).help(format!(
            "Leave blank to use the Brand name, {}.",
            letterhead.default_wordmark
        )),
        Field::input("Contact phone", "phone", letterhead.phone.clone(), "tel")
            .help("As a reader dials it, for example +1 555 010 0000. Leave blank to print none."),
        Field::email("Contact email", "email", letterhead.email.clone()).help(
            match &letterhead.default_email {
                Some(default) => format!("Leave blank to use {default}."),
                None => {
                    "Leave blank to print none until the Brand has an approved website.".to_string()
                }
            },
        ),
        Field::input("Site URL", "site_url", letterhead.site_url.clone(), "url").help(
            match &letterhead.default_site_url {
                Some(default) => format!("https only. Leave blank to use {default}."),
                None => "https only, for example https://www.example.com.".to_string(),
            },
        ),
        Field::textarea(
            "Postal address",
            "postal_address",
            letterhead.postal_address.clone(),
            3,
        )
        .help("One line per row. Leave blank to print none."),
        Field::select(
            "Letterhead font",
            "font_family",
            fonts,
            Some(letterhead.font_family.clone()),
        )
        .help("One of this Brand's uploaded fonts."),
    ]
}

fn letterhead_section(view: &BrandsEditView) -> Element {
    rsx! {
        section { id: "brand-letterhead",
            match &view.letterhead {
                Some(letterhead) => rsx! {
                    FormCard {
                        title: "Letterhead".to_string(),
                        action: format!("/app/admin/brands/{}/letterhead", view.key),
                        submit_label: "Save letterhead".to_string(),
                        heading: Heading::H2,
                        csrf_token: Some(view.csrf_token.clone()),
                        fields: letterhead_fields(letterhead),
                    }
                    if let Some(address) = &letterhead.postal_preview {
                        if address.map.is_some() {
                            crate::address_map::AddressDisplay { address: address.clone() }
                        }
                    }
                    p { class: "muted",
                        match &letterhead.firm_legal_name {
                            Some(name) => rsx! { "Letters name the Firm as {name}." },
                            None => rsx! { "Letters name no Firm until this Brand belongs to one." },
                        }
                    }
                },
                None => rsx! {
                    Card {
                        header: rsx! { h2 { "Letterhead" } },
                        p { class: "muted", "Letterhead storage is unavailable on this deployment." }
                    }
                },
            }
        }
    }
}

fn firm_section(view: &BrandsEditView) -> Element {
    rsx! {
        section { id: "brand-firm",
            Card {
                header: rsx! { h2 { "Firm" } },
                if view.worn_by_firm {
                    p { "Its Firm wears this Brand." }
                } else {
                    p { "Its Firm does not wear this Brand yet, so the Firm's footer and Brand list leave it out." }
                    form {
                        class: "nav-form",
                        method: "post",
                        action: format!("/app/admin/brands/{}/attach", view.key),
                        aria_label: "Attach Brand to its Firm",
                        input { class: "nav-control", r#type: "hidden", name: "_csrf", value: "{view.csrf_token}" }
                        button { class: "nav-btn", r#type: "submit", "Attach to Firm" }
                    }
                }
            }
        }
    }
}

/// Split from the component so tests render a fixed view.
pub fn brands_edit_body(view: &BrandsEditView) -> Element {
    let firm_name = view.firm_name.clone();
    rsx! {
        document::Title { "{firm_name} | Brands | Edit" }
        document::Stylesheet { href: crate::components::THEME_STYLESHEET_HREF }
        document::Stylesheet { href: "{view.tokens_href}" }
        crate::redesign::AppShell { active: "Admin", path: crate::app_chrome::APP_ADMIN_HREF,
        div { id: "brands-edit", class: "nav-theme",
            p { class: "page-subtitle", id: "brand-website",
                "{crate::brand_website::BrandWebsite::from_key(&view.key).host_line()}"
            }
        if let Some(error) = &view.error {
            p { class: "nav-form-error", role: "alert", "{error}" }
        }
            if let Some(notice) = &view.notice { p { role: "status", "{notice}" } }
            match &view.fields {
                Some(fields) => rsx! {
                    if let Some(href) = &view.firm_href {
                        p { a { href: "{href}", "Firm settings and people" } }
                    }
                    {social_accounts(view)}
                    {publication_defaults_form(view)}
                    {presentation_form(view, fields)}
                    {website_section(view)}
                    {letterhead_section(view)}
                    {firm_section(view)}
                    {logo_status(fields)}
                    {font_status(view, fields)}
                    p { a { href: "/app/admin/brands", "← Brands" } }
                },
                None => rsx! {
                    h1 { "Brand not found" }
                    p { "No brand exists with key " code { "{view.key}" } "." }
                    p { a { href: "/app/admin/brands", "← Brands" } }
                },
            }
        }
        }
    }
}

fn publication_defaults_form(view: &BrandsEditView) -> Element {
    rsx! {
        FormCard {
            title: "Post publication defaults".to_string(),
            action: format!("/app/admin/brands/{}/publication-defaults", view.key),
            submit_label: "Save publication defaults".to_string(),
            heading: Heading::H2,
            csrf_token: Some(view.csrf_token.clone()),
            fields: vec![
                Field::text("Local publication time", "local_time", &view.publication_time)
                    .id("publication-default-time")
                    .help("Use HH:MM. Clear both fields to remove the default."),
                Field::text("Publication time zone", "time_zone", &view.publication_zone)
                    .id("publication-default-zone")
                    .help("Use an IANA zone such as America/Los_Angeles or UTC."),
            ],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::form::assert_forms_accessible;

    fn view(fields: Option<BrandPresentationFields>) -> BrandsEditView {
        BrandsEditView {
            tokens_href: String::new(),
            firm_name: "Neon Law".to_string(),
            role: ViewerRole::Owner,
            logo: None,
            key: "neon".to_string(),
            fields,
            firm_href: Some("/app/admin/firms/synthetic-firm".into()),
            csrf_token: "TOK".to_string(),
            social_accounts: Vec::new(),
            social_selections: std::collections::BTreeMap::default(),
            publication_time: String::new(),
            publication_zone: String::new(),
            website_url: None,
            worn_by_firm: false,
            letterhead: None,
            error: None,
            notice: None,
        }
    }

    fn letterhead() -> LetterheadView {
        LetterheadView {
            wordmark: String::new(),
            mark: "wordmark".into(),
            phone: "+1 555 010 0000".into(),
            email: String::new(),
            site_url: String::new(),
            postal_address: "1 Main St\nSpringfield".into(),
            postal_preview: None,
            font_family: "Custom Sans".into(),
            font_choices: vec!["Custom Sans".into()],
            has_logo: false,
            default_wordmark: "Neon Law".into(),
            default_email: Some("contact@example.com".into()),
            default_site_url: Some("https://www.example.com".into()),
            firm_legal_name: Some("Example Law PC".into()),
            default_font_family: None,
        }
    }

    #[test]
    fn the_blank_font_choice_names_the_face_a_letter_actually_wears() {
        let mut view = view(Some(fields()));
        view.letterhead = Some(letterhead());
        let html = dioxus_ssr::render_element(brands_edit_body(&view));
        assert!(html.contains("default face"), "{html}");

        view.letterhead.as_mut().unwrap().default_font_family = Some("Custom Sans".into());
        let html = dioxus_ssr::render_element(brands_edit_body(&view));
        assert!(html.contains("face, Custom Sans"), "{html}");
        assert!(!html.contains("default face"), "{html}");
    }

    #[cfg(feature = "server")]
    fn store_brand() -> store::brands::Brand {
        store::brands::Brand {
            id: uuid::Uuid::from_u128(7),
            name: "Example Law".into(),
            key: "example".into(),
            firm_id: None,
            primary_color: None,
            accent_color: None,
            typeface: Some("uploaded".into()),
            is_law_firm: true,
            legal_entity: Some("Example Law PC".into()),
            logo_object_key: None,
            logo_content_type: None,
            font_family: Some("Example Serif".into()),
            font_object_key: Some("fonts/brands/example/abc.woff2".into()),
            font_licence: None,
            website_url: Some("https://www.example.com".into()),
            inserted_at: String::new(),
            updated_at: String::new(),
        }
    }

    #[cfg(feature = "server")]
    #[test]
    fn the_email_help_follows_the_letterheads_own_site() {
        let stored = store::brand_letterheads::LetterheadFields {
            email: Some("hello@example.net".into()),
            site_url: Some("https://www.example.org".into()),
            ..store::brand_letterheads::LetterheadFields::default()
        };
        let view = letterhead_view(&store_brand(), Some(&stored));
        assert_eq!(view.default_email.as_deref(), Some("contact@example.org"));
        assert_eq!(view.default_font_family.as_deref(), Some("Example Serif"));
        let unset = letterhead_view(&store_brand(), None);
        assert_eq!(unset.default_email.as_deref(), Some("contact@example.com"));
    }

    #[cfg(feature = "server")]
    #[test]
    fn a_failed_letterhead_read_shows_the_unavailable_section() {
        let failed = letterhead_or_unavailable(
            &store_brand(),
            // Any read error; a down pool reports `Database`, which this crate
            // cannot build without `sqlx`.
            Err(store::brand_letterheads::LetterheadError::NotFound),
        );
        assert!(failed.is_none());
        assert!(letterhead_or_unavailable(&store_brand(), Ok(None)).is_some());
    }

    #[test]
    fn the_letterhead_form_posts_every_line_and_names_its_fallbacks() {
        let mut view = view(Some(fields()));
        view.letterhead = Some(letterhead());
        let html = dioxus_ssr::render_element(brands_edit_body(&view));
        assert_forms_accessible(&html, "brand letterhead");
        assert!(
            html.contains(r#"action="/app/admin/brands/neon/letterhead""#),
            "{html}"
        );
        for name in [
            "mark",
            "wordmark",
            "phone",
            "email",
            "site_url",
            "postal_address",
            "font_family",
        ] {
            assert!(
                html.contains(&format!(r#"name="{name}""#)),
                "{name}: {html}"
            );
        }
        assert!(html.contains(r#"value="+1 555 010 0000""#), "{html}");
        assert!(html.contains("1 Main St"), "{html}");
        assert!(
            html.contains("Leave blank to use contact@example.com."),
            "{html}"
        );
        assert!(
            html.contains("Leave blank to use the Brand name, Neon Law."),
            "{html}"
        );
        assert!(html.contains(r#"value="Custom Sans""#), "{html}");
        assert!(
            html.contains("Letters name the Firm as Example Law PC."),
            "{html}"
        );
        assert!(
            !html.contains(r#"value="logo""#),
            "no logo, no logo mark: {html}"
        );

        let mut with_logo = view.clone();
        with_logo.letterhead.as_mut().unwrap().has_logo = true;
        let html = dioxus_ssr::render_element(brands_edit_body(&with_logo));
        assert!(html.contains(r#"value="logo""#), "{html}");
    }

    #[test]
    fn an_unreachable_letterhead_store_says_so() {
        let html = dioxus_ssr::render_element(brands_edit_body(&view(Some(fields()))));
        assert!(html.contains("id=\"brand-letterhead\""), "{html}");
        assert!(html.contains("Letterhead storage is unavailable"), "{html}");
        assert!(!html.contains("/letterhead\""), "{html}");
    }

    #[test]
    fn owner_edits_the_website_and_an_admin_only_reads_it() {
        let mut owner = view(Some(fields()));
        owner.website_url = Some("https://www.example.com".to_string());
        let html = dioxus_ssr::render_element(brands_edit_body(&owner));
        assert!(
            html.contains(r#"action="/app/admin/brands/neon/website""#),
            "{html}"
        );
        assert!(html.contains(r#"name="website_url""#), "{html}");
        assert!(
            html.contains(r#"value="https://www.example.com""#),
            "{html}"
        );
        assert!(html.contains("approved email domain"), "{html}");
        assert_forms_accessible(&html, "brands edit");

        let mut admin = owner.clone();
        admin.role = ViewerRole::Admin;
        let html = dioxus_ssr::render_element(brands_edit_body(&admin));
        assert!(!html.contains("/website\""), "{html}");
        assert!(html.contains("https://www.example.com"), "{html}");

        admin.website_url = None;
        let html = dioxus_ssr::render_element(brands_edit_body(&admin));
        assert!(html.contains("No approved website."), "{html}");
    }

    #[test]
    fn an_unworn_brand_offers_attach_and_a_worn_one_does_not() {
        let unworn = view(Some(fields()));
        let html = dioxus_ssr::render_element(brands_edit_body(&unworn));
        assert!(
            html.contains(r#"action="/app/admin/brands/neon/attach""#),
            "{html}"
        );
        assert!(html.contains("Attach to Firm"), "{html}");
        assert_forms_accessible(&html, "brands edit");

        let mut worn = unworn.clone();
        worn.worn_by_firm = true;
        let html = dioxus_ssr::render_element(brands_edit_body(&worn));
        assert!(!html.contains("/attach"), "{html}");
        assert!(html.contains("Its Firm wears this Brand."), "{html}");
    }

    fn fields() -> BrandPresentationFields {
        BrandPresentationFields {
            name: "Neon Law".to_string(),
            typeface: "uploaded".to_string(),
            primary_color: "#007c91".to_string(),
            font_family: "Custom Sans".to_string(),
            logo_url: None,
            font: None,
            default_logo_url: None,
            default_typeface_label: None,
        }
    }

    #[test]
    fn social_account_cards_offer_connect_and_disconnect() {
        let mut view = view(Some(fields()));
        view.social_selections
            .insert("facebook".into(), "page-1".into());
        view.social_accounts = vec![SocialAccountView {
            provider: "facebook".into(),
            provider_account_id: "page-1".into(),
            display_name: Some("Neon Page".into()),
            status: "connected".into(),
            scopes: vec!["pages_manage_posts".into()],
            expires_at: None,
        }];
        let html = dioxus_ssr::render_element(brands_edit_body(&view));
        assert!(html.contains("Save facebook account"));
        assert!(html.contains("value=\"page-1\""));
        assert!(html.contains("/social/facebook/selection"));
        assert_eq!(html.matches("aria-label=\"Meta\"").count(), 1);
        assert!(html.contains("Social accounts"), "{html}");
        assert!(html.contains("Neon Page"), "{html}");
        assert!(html.contains("Connect/Reconnect Meta"), "{html}");
        assert!(!html.contains(">Connect instagram<"), "{html}");
        assert!(html.contains("Threads requires separate authorization"));
        assert!(html.contains("Connect linkedin"), "{html}");
        assert!(html.contains("Connect x"), "{html}");
        assert!(!html.contains("name=\"auto_publish\""), "{html}");
        assert!(html.contains("Disconnect an account to stop"), "{html}");
        assert!(html.contains("pages_manage_posts"), "{html}");
        assert!(html.contains("provider_account_id"), "{html}");
        assert!(
            html.contains("/app/admin/brands/neon/social/facebook/connect"),
            "{html}"
        );
        assert!(
            html.contains("/app/admin/brands/neon/social/facebook/page-1/disconnect"),
            "{html}"
        );
        assert!(html.contains("Disconnect"), "{html}");
    }

    #[test]
    fn saved_destinations_are_read_only_with_an_explicit_update_form() {
        let mut view = view(Some(fields()));
        view.social_selections
            .insert("youtube".into(), "synthetic-channel".into());
        let html = dioxus_ssr::render_element(brands_edit_body(&view));
        assert_forms_accessible(&html, "brand social accounts");
        for provider in [
            "facebook",
            "instagram",
            "threads",
            "youtube",
            "linkedin",
            "x",
            "tiktok",
        ] {
            let id = format!("provider_account_id-{provider}");
            assert_eq!(html.matches(&format!("id=\"{id}\"")).count(), 1, "{html}");
            assert!(html.contains(&format!("for=\"{id}\"")), "{html}");
        }
        assert!(html.contains("readonly"), "{html}");
        // Without JavaScript, a native disclosure holds the one form that replaces the saved destination.
        let update = html
            .split("<summary>Update YouTube account</summary>")
            .nth(1)
            .expect("the saved YouTube destination offers an Update form");
        assert!(
            update.contains(r#"action="/app/admin/brands/neon/social/youtube/selection""#),
            "{update}"
        );
        assert!(
            update.contains(r#"id="provider_account_id-youtube-update""#),
            "{update}"
        );
        assert_eq!(html.matches("<summary>Update ").count(), 1, "{html}");
        assert!(!html.contains("Saved selection:"), "{html}");
        assert!(!html.contains("auto_publish"), "{html}");
        for label in ["Facebook", "Instagram", "Threads", "TikTok"] {
            assert!(
                html.contains(&format!("data-social-mark=\"{label}\"")),
                "{html}"
            );
        }
    }

    #[test]
    fn the_presentation_form_is_a_hex_input_and_posts_to_the_key() {
        let html = dioxus_ssr::render_element(brands_edit_body(&view(Some(fields()))));
        assert_forms_accessible(&html, "brand presentation");
        assert!(
            html.contains(r#"action="/app/admin/brands/neon/edit""#),
            "{html}"
        );
        assert!(!html.contains(r#"name="typeface""#), "{html}");
        assert!(html.contains(r#"name="primary_color""#), "{html}");
        assert!(html.contains(r##"value="#007c91""##), "{html}");
        assert!(!html.contains(r#"name="palette""#), "{html}");
        assert!(!html.contains(r#"name="font_family""#), "{html}");
        assert!(html.contains("www.neonlaw.com"), "{html}");
    }

    #[test]
    fn presentation_uses_existing_assets_without_upload_boxes() {
        let html = dioxus_ssr::render_element(brands_edit_body(&view(Some(fields()))));
        assert!(!html.contains("multipart/form-data"));
        assert!(!html.contains("Upload logo"));
        assert!(!html.contains("Upload font"));
        assert!(!html.contains(r#"name="typeface""#));
        assert!(html.contains("nav-color-picker__swatch"));
        assert!(html.contains("Firm settings and people"));
    }

    #[test]
    fn an_uploaded_logo_and_font_render_their_status() {
        let mut fields = fields();
        fields.logo_url = Some("/app/admin/brands/neon/logo".to_string());
        fields.font = Some((
            "/assets/fonts/brands/neon/abc.woff2".to_string(),
            "OFL-1.1".to_string(),
        ));
        let html = dioxus_ssr::render_element(brands_edit_body(&view(Some(fields))));
        assert!(html.contains("Current logo"), "{html}");
        assert!(html.contains("Uploaded font:"), "{html}");
        assert!(html.contains("OFL-1.1"), "{html}");
    }

    #[test]
    fn built_in_brand_assets_are_visible_without_replacement_uploads() {
        let mut fields = fields();
        fields.default_logo_url = Some("/public/brand/vesta.svg".into());
        fields.default_typeface_label = Some("EB Garamond".into());
        let mut view = view(Some(fields));
        view.key = "vesta".into();
        let html = dioxus_ssr::render_element(brands_edit_body(&view));
        assert!(html.contains("/public/brand/vesta.svg"), "{html}");
        assert!(html.contains("Current typeface: "), "{html}");
        assert!(html.contains("EB Garamond"), "{html}");
        assert!(
            html.contains("/public/css/brand-vesta-tokens.css"),
            "{html}"
        );
        assert!(!html.contains("No font configured"), "{html}");
        assert!(!html.contains("No logo configured"), "{html}");
    }

    #[test]
    fn a_refusal_names_the_rule() {
        let mut view = view(Some(fields()));
        view.error = Some(
            "#f5f5a0 is 1.1:1 against the light page surface; it must be at least 3.0:1."
                .to_string(),
        );
        let html = dioxus_ssr::render_element(brands_edit_body(&view));
        assert!(html.contains("must be at least 3.0:1"), "{html}");
        assert!(
            html.find("role=\"alert\"").unwrap()
                < html.find("id=\"brand-social-accounts\"").unwrap()
        );
    }

    #[test]
    fn a_missing_brand_renders_not_found() {
        let html = dioxus_ssr::render_element(brands_edit_body(&view(None)));
        assert!(html.contains("Brand not found"), "{html}");
    }
}
