//! The `/app` chrome: which destinations an authenticated viewer sees in the
//! navbar, and the deploy's brand mark, resolved server-side.
//!
//! The application counterpart to [`crate::public_chrome`], and the same split:
//! the presentational component ([`crate::components::AppNavbar`]) is a leaf in
//! the theme, while the role gate and the brand resolution live here, beside the
//! pages that mount it.
//!
//! Every `/app` page's `#[server]` loader already reads the injected
//! [`ViewerRole`]. It calls [`app_logo_from_context`] for the mark and carries
//! the result on its view struct, so the row is rendered from the same values
//! server-side and after hydration.

use dioxus::prelude::*;

use crate::components::{AppLogo, AppNavLink};
use crate::people::ViewerRole;

/// The matter list — one path for every tier, so it is the one destination every
/// authenticated viewer gets.
pub const APP_PROJECTS_HREF: &str = "/app/projects";

/// The firm team home — the post-login landing for every firm tier, and where
/// the `navigator` CLI is downloaded. Not a client's, so it is gated to the firm
/// tier both here and in the route's Rego rule.
pub const APP_TEAM_HREF: &str = "/app/team";

/// The house-of-brands home: every registered brand's typeface. Owner and
/// Admin. A lawyer who works under a brand still sees it on every page they
/// render, just not this registry view.
///
/// Not a navbar destination in its own right: the row collapsed "Firms" and
/// "Brands" into the single "Firm" link at [`APP_OWNER_HREF`], since a Firm's
/// own detail page already lists the brands it wears. An Owner or Admin
/// reaches this registry from the Admin hub, or by URL.
pub const APP_BRANDS_HREF: &str = "/app/admin/brands";

/// Create a brand row. Owner or Admin DRI.
pub const APP_BRAND_NEW_HREF: &str = "/app/admin/brands/new";

/// The Owner listing of practices and the brands they wear. Owner only.
/// Labeled "Firm" on the navbar row, which carries no separate "Brands" link
/// to [`APP_BRANDS_HREF`]: a Firm's own detail page (`webapp::firm_show`)
/// already lists the brands it wears.
pub const APP_OWNER_HREF: &str = "/app/owner";

/// The self-service profile page: every authenticated tier updates their own
/// avatar here. Not tier-gated — every row carries it, right before Sign out.
pub const APP_PROFILE_HREF: &str = "/app/profile";

/// The firm workbench. Lawyer tier and up; the handler gates it too.
pub const APP_LAWYER_HREF: &str = "/app/lawyer";

/// The administrative landing. Admin tier and up.
pub const APP_ADMIN_HREF: &str = "/app/admin";

/// Where Sign out posts the viewer. Clears the app session; the provider's SSO
/// end-session endpoint is a separate hop.
pub const APP_SIGN_OUT_HREF: &str = "/auth/logout";

/// A signed-in person's purchases, an account destination beside Profile.
pub const PURCHASES_HREF: &str = "/purchases";

/// The lawyer workspace's hearing coverage board.
pub const HEARINGS_PATH: &str = "/app/lawyer/hearings";

/// The `/app` destinations a viewer of `role` may see, in render order.
///
/// Links, not access decisions: the route middleware and each handler's own gate
/// stay authoritative. This decides only what the navbar advertises, so a client
/// is not shown a door that answers 403.
///
/// The sidebar and keyboard palette share the same role-scoped destinations.
#[must_use]
pub fn app_destinations(role: ViewerRole) -> Vec<AppNavLink> {
    use crate::workspace_agenda::Surface;
    let mut destinations = Vec::new();
    // A client's sidebar is the client workspace: the same destinations a
    // lawyer's lists first, each scoped to the client alone.
    if role == ViewerRole::Client {
        use crate::client_workspace::ClientPage;
        destinations.extend(ClientPage::ALL.map(|page| {
            let label = if page == ClientPage::Matters {
                "Projects"
            } else {
                page.label()
            };
            AppNavLink::new(label, page.path())
        }));
        destinations.push(AppNavLink::new("Purchases", PURCHASES_HREF));
        destinations.push(AppNavLink::new("Profile", "/portal/profile"));
        destinations.push(AppNavLink::new("Sign out", APP_SIGN_OUT_HREF));
        return destinations;
    }
    if role.is_lawyer_tier() {
        destinations.extend(
            [
                Surface::Home,
                Surface::Calendar,
                Surface::Deadlines,
                Surface::Tasks,
            ]
            .map(|page| AppNavLink::new(page.label(), page.path())),
        );
    } else if role.is_firm_tier() {
        destinations.push(AppNavLink::new("Home", APP_TEAM_HREF));
    }
    destinations.push(AppNavLink::new("Projects", APP_PROJECTS_HREF));
    destinations.push(AppNavLink::new("Chat", crate::assistant_chat::PATH));
    if role.is_firm_tier() {
        destinations.push(AppNavLink::new("Inbox", crate::inbox::INBOX_PATH));
    }
    if role.is_lawyer_tier() {
        destinations.push(AppNavLink::new(
            "Contacts",
            crate::workspace_contacts::CONTACTS,
        ));
        destinations.push(AppNavLink::new(
            "Documents",
            crate::workspace_documents::DOCUMENTS,
        ));
        destinations.push(AppNavLink::new("Billing", crate::billing_dashboard::PATH));
        destinations.push(AppNavLink::new("Hearings", HEARINGS_PATH));
        destinations.push(AppNavLink::new(
            "Reports",
            crate::lawyer_dashboard::reports::PATH,
        ));
    }
    // A lawyer's Notations are the firm's Forms page; a client reads the public catalog.
    destinations.push(AppNavLink::new(
        "Notations",
        if role.is_lawyer_tier() {
            crate::gov_forms::PATH
        } else {
            "/notations"
        },
    ));
    if role.is_admin_tier() {
        destinations.push(AppNavLink::new(
            "Content",
            crate::brand_blog_posts::APP_PATH,
        ));
    }
    if role.is_owner() {
        destinations.push(AppNavLink::new("Firm", APP_OWNER_HREF));
    }
    if role.is_admin_tier() {
        destinations.push(AppNavLink::new("Admin", APP_ADMIN_HREF));
    }
    destinations.push(AppNavLink::new("Purchases", PURCHASES_HREF));
    destinations.push(AppNavLink::new("Profile", APP_PROFILE_HREF));
    destinations.push(AppNavLink::new("Sign out", APP_SIGN_OUT_HREF));
    destinations
}

/// Keep the selected Firm while moving between workspace views supporting the filter.
#[must_use]
pub fn workspace_destinations(role: ViewerRole, firm: Option<uuid::Uuid>) -> Vec<AppNavLink> {
    let mut links = app_destinations(role);
    if let Some(firm) = firm {
        let query = format!("?firm={firm}");
        for link in &mut links {
            if matches!(
                link.href.as_str(),
                "/app/home"
                    | APP_PROJECTS_HREF
                    | "/app/calendar"
                    | "/app/deadlines"
                    | crate::lawyer_dashboard::reports::PATH
                    | "/app/tasks"
                    | "/app/contacts"
                    | "/app/documents"
            ) {
                link.href.push_str(&query);
            }
        }
    }
    links
}

/// The `/` palette's destinations for a viewer of `role`, in render order.
///
/// The navbar's own list, minus Sign out — leaving is an act, not a search
/// result — plus the admin clause library, which the navbar row omits and the
/// Admin page links. Every row is an ordinary link somewhere, so the palette
/// is a shortcut, never the only way in. A client sees only doors their role
/// may open.
///
/// Pure, so the role→palette mapping is unit-tested directly rather than
/// through rendered pages.
#[must_use]
pub fn palette_destinations(role: ViewerRole) -> Vec<AppNavLink> {
    let mut destinations: Vec<AppNavLink> = app_destinations(role)
        .into_iter()
        .filter(|link| link.href != APP_SIGN_OUT_HREF)
        .collect();
    if role.is_admin_tier() {
        // The tier-gated rows sit before the personal ones, as the navbar's
        // own order does — Clauses joins Content, not the rows after Profile.
        let at = destinations
            .iter()
            .position(|link| link.href == APP_PROFILE_HREF)
            .unwrap_or(destinations.len());
        destinations.insert(
            at,
            AppNavLink::new("Clauses", crate::clause_library::CLAUSES_PATH),
        );
    }
    destinations
}

/// The sidebar's Firm Library item: the library repository's page on the Firm's Forgejo, or `None` when the Firm
/// has no Forgejo organization (or the deployment no Forgejo), which the sidebar shows as not provisioned.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FirmLibraryLink {
    pub href: Option<String>,
}

/// The Firm Library item a viewer of `role` sees, from each Firm's library clone URL
/// (`store::firm_library::locations_for_person`). `None` hides the item: a client is no member of a Firm.
///
/// The `selected` Firm's library wins; otherwise the first Firm whose library is provisioned.
#[must_use]
pub fn firm_library_link(
    role: ViewerRole,
    libraries: &[(uuid::Uuid, Option<String>)],
    selected: Option<uuid::Uuid>,
) -> Option<FirmLibraryLink> {
    if !role.is_firm_tier() {
        return None;
    }
    let clone_url = match selected {
        Some(firm) => libraries
            .iter()
            .find(|(id, _)| *id == firm)
            .and_then(|(_, url)| url.as_deref()),
        None => libraries.iter().find_map(|(_, url)| url.as_deref()),
    };
    Some(FirmLibraryLink {
        href: clone_url.map(|url| url.strip_suffix(".git").unwrap_or(url).to_string()),
    })
}

/// Request-extension carrier for the resolved brand identity: the navbar's mark
/// and the name `/app` copy addresses the client under.
///
/// `portal` injects this on the request task, where the brand `task_local` is
/// live, and a page's `#[server]` loader reads it back — the same seam
/// [`crate::csrf::CsrfToken`] uses. A
/// distinct type rather than a bare `Option<AppLogo>` so no other injector
/// can collide with it.
///
/// The name travels beside the mark rather than being read off it: a deploy that
/// configures no logo still has a firm name, and `/app` prose must not fall back
/// to this firm's when it does.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppBrandMark {
    pub logo: Option<AppLogo>,
    /// The firm's site name for this request. Empty only on a `Default` value,
    /// which [`firm_name_from_context`] treats as unresolved.
    pub firm_name: String,
    /// The resolved brand's tokens stylesheet href for this request (e.g.
    /// `/public/css/brand-delete-your-data-tokens.css`). Empty only on a
    /// `Default` value, which [`app_tokens_href_from_context`] treats as
    /// unresolved and recomputes directly.
    pub tokens_href: String,
}

/// The running deploy's firm brand mark. Server-only: `views::brand` does not
/// compile to wasm.
///
/// `None` when the mounted brand configures no mark, so a deploy without one
/// renders the destinations alone rather than a broken image.
#[cfg(feature = "server")]
#[must_use]
pub fn firm_app_logo() -> Option<AppLogo> {
    let brand = &views::brand::FIRM_BRAND;
    if brand.logo_href.is_empty() {
        return None;
    }
    Some(AppLogo {
        src: compiled_app_mark_src(views::brand::brand_key(), brand.logo_href).to_string(),
        href: brand.home_href.to_string(),
        brand_name: brand.site_name.to_string(),
    })
}

/// The bundled G&S mark is available on all application hosts.
#[cfg(feature = "server")]
pub(crate) fn compiled_app_mark_src(key: views::brand::BrandKey, fallback: &str) -> &str {
    if key == views::brand::BrandKey::GuiebShook {
        "/public/brand/guieb-shook/logo.svg"
    } else {
        fallback
    }
}

/// The running deploy's brand identity, resolved where the brand `task_local`
/// is live. `portal`'s pre-layer calls this; a server function must not.
///
/// The store-free fallback: an uploaded logo (ENG-586) is not available
/// without a database round trip, so this always renders the compiled
/// `logo_href`. [`resolve_app_brand_mark`] is the store-aware version
/// `portal`'s global pre-layer actually uses; this stays as the seam's
/// defensive fallback for the middleware-free test paths and the one
/// synchronous call site inside [`inject_app_brand_mark`].
#[cfg(feature = "server")]
#[must_use]
pub fn firm_brand_mark() -> AppBrandMark {
    AppBrandMark {
        logo: firm_app_logo(),
        firm_name: views::brand::FIRM_BRAND.site_name.to_string(),
        tokens_href: crate::brand_style::brand_tokens_href(views::brand::brand_key().as_str()),
    }
}

/// [`firm_brand_mark`], but preferring the resolved brand's uploaded logo
/// (ENG-586: `store::brands::Brand::logo_object_key`, servable at
/// `/assets/{object_key}`) over the compiled `logo_href` when the brand row
/// carries one. A brand with neither renders the wordmark only, matching a
/// compiled brand that configures no logo.
///
/// `current` is the request's already-resolved brand key — the same one
/// `views::brand::brand_key()` reads from the live `task_local` — passed in
/// explicitly because this needs it before the store round trip, not after.
///
/// # Errors
///
/// Never returns an error: a store failure degrades to [`firm_brand_mark`]'s
/// compiled answer rather than breaking the navbar.
#[cfg(feature = "server")]
pub async fn resolve_app_brand_mark(
    application_store: &store::application_store::ApplicationStore,
    current: views::brand::BrandKey,
) -> AppBrandMark {
    let compiled = firm_brand_mark();
    let Ok(Some(brand)) = store::brands::find_by_key(application_store, current.as_str()).await
    else {
        return compiled;
    };
    let Some(object_key) = brand.logo_object_key else {
        return compiled;
    };
    let home_href = current
        .resolve_branding(&views::brand::DEFAULT_BRANDING)
        .firm
        .home_href
        .to_string();
    AppBrandMark {
        logo: Some(AppLogo {
            src: format!("/assets/{object_key}"),
            href: home_href,
            brand_name: compiled.firm_name.clone(),
        }),
        ..compiled
    }
}

/// The public website of a Firm-owned Brand, preferring the configured URL.
#[cfg(feature = "server")]
pub(crate) fn brand_website_url(brand: &store::brands::Brand) -> Option<String> {
    brand.website_url.clone().or_else(|| {
        let key = views::brand::BrandKey::parse(&brand.key)?;
        key.is_live().then(|| key.public_home_href_for(None))
    })
}

/// Resolve the configured website of a Firm from its owned Brands.
#[cfg(feature = "server")]
pub(crate) async fn firm_website_url(
    application_store: &store::application_store::ApplicationStore,
    firm: &store::firms::Firm,
) -> Option<String> {
    let brands = store::brands::for_firm(application_store, firm.id)
        .await
        .ok()?;
    let brand = firm
        .portal_theme_brand_key
        .as_ref()
        .and_then(|key| brands.iter().find(|brand| &brand.key == key))
        .filter(|brand| brand_website_url(brand).is_some())
        .or_else(|| {
            brands
                .iter()
                .find(|brand| brand_website_url(brand).is_some())
        })?;
    brand_website_url(brand)
}

/// Resolve the navbar's brand mark for the current request.
///
/// Prefers the mark the portal pre-layer (`inject_app_brand_mark`) resolved on
/// the request task: a Dioxus server function runs on a task that does not
/// inherit the brand `task_local`, so resolving here under a mounted
/// white-label bundle would publish the DEFAULT brand's mark. Falls back to
/// building it, which is what the middleware-free test paths get.
#[cfg(feature = "server")]
pub async fn app_logo_from_context() -> Option<AppLogo> {
    if let Ok(axum::Extension(mark)) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<AppBrandMark>, _>().await
    {
        return mark.logo;
    }
    firm_app_logo()
}

/// Resolve the tokens stylesheet href for the current request — the same
/// seam as [`app_logo_from_context`], for the same reason: a Dioxus server
/// function's task does not inherit the brand `task_local`, so this prefers
/// the portal pre-layer's already-resolved value and falls back to building
/// it directly for the middleware-free test paths.
#[cfg(feature = "server")]
pub async fn app_tokens_href_from_context() -> String {
    if let Ok(axum::Extension(mark)) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<AppBrandMark>, _>().await
    {
        if !mark.tokens_href.is_empty() {
            return mark.tokens_href;
        }
    }
    crate::brand_style::brand_tokens_href(views::brand::brand_key().as_str())
}

/// Resolve the firm name `/app` copy names for the current request — the name a
/// client reads in the portal document title.
///
/// Same seam and same reason as [`app_logo_from_context`]: the pre-layer
/// resolved it while the brand `task_local` was live, so a white-label deploy's
/// portal addresses its own clients under its own name.
/// The firm name as a server function, for a page whose loader returns
/// something other than a view struct (the matter surface resolves a viewer
/// kind, not a view) and so has nowhere to carry it. Every other page threads
/// the name on its own view rather than paying for a second round trip.
#[server]
pub async fn firm_name() -> Result<String, ServerFnError> {
    Ok(firm_name_from_context().await)
}

/// The `/` palette's destinations for the request's viewer — what
/// [`crate::keyboard::ShortcutHost`] renders into the palette dialog's
/// `data-nav-palette-destinations` attribute.
///
/// The injected tier defaults to the least-privileged one when the request did
/// not carry it (a direct hit on the generated endpoint need not run behind the
/// route's auth + embedded Rego policy gate), so the palette only ever narrows
/// to what the viewer's own navbar already shows.
#[server]
pub async fn get_palette_destinations() -> Result<Vec<AppNavLink>, ServerFnError> {
    let role = dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<ViewerRole>, _>()
        .await
        .map(|axum::Extension(role)| role)
        .unwrap_or_default();
    Ok(palette_destinations(role))
}

#[cfg(feature = "server")]
pub async fn firm_name_from_context() -> String {
    if let Ok(axum::Extension(mark)) =
        dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<AppBrandMark>, _>().await
    {
        if !mark.firm_name.is_empty() {
            return mark.firm_name;
        }
    }
    views::brand::FIRM_BRAND.site_name.to_string()
}

#[cfg(feature = "server")]
pub(crate) async fn request_brand() -> views::brand::BrandKey {
    dioxus_fullstack_core::FullstackContext::extract::<axum::Extension<views::brand::BrandKey>, _>()
        .await
        .map(|axum::Extension(key)| key)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::app_navbar::{AppNavbar, AppNavbarProps};

    fn labels(role: ViewerRole) -> Vec<String> {
        app_destinations(role)
            .into_iter()
            .map(|link| link.label)
            .collect()
    }

    #[test]
    fn matters_and_notations_are_available_to_clients_and_firm_work_requires_the_right_tier() {
        for role in [
            ViewerRole::Clerk,
            ViewerRole::Lawyer,
            ViewerRole::Admin,
            ViewerRole::Owner,
        ] {
            let catalog = app_destinations(role)
                .into_iter()
                .find(|link| link.label == "Notations");
            let expected = if role.is_lawyer_tier() {
                "/app/forms"
            } else {
                "/notations"
            };
            assert_eq!(
                catalog.as_ref().map(|link| link.href.as_str()),
                Some(expected)
            );
        }
        assert_eq!(
            labels(ViewerRole::Client),
            [
                "Home",
                "Calendar",
                "Deadlines",
                "Tasks",
                "Projects",
                "Chat",
                "Inbox",
                "Contacts",
                "Documents",
                "Purchases",
                "Profile",
                "Sign out"
            ]
        );
        assert_eq!(
            labels(ViewerRole::Clerk),
            [
                "Home",
                "Projects",
                "Chat",
                "Inbox",
                "Notations",
                "Purchases",
                "Profile",
                "Sign out"
            ]
        );
        assert_eq!(
            labels(ViewerRole::Lawyer),
            [
                "Home",
                "Calendar",
                "Deadlines",
                "Tasks",
                "Projects",
                "Chat",
                "Inbox",
                "Contacts",
                "Documents",
                "Billing",
                "Hearings",
                "Reports",
                "Notations",
                "Purchases",
                "Profile",
                "Sign out"
            ]
        );
    }

    /// Neither Clerk, Lawyer, nor Admin reaches Firm; only Owner does.
    /// `/app/admin/brands` appears in no row, though the route stays reachable
    /// directly.
    #[test]
    fn only_owner_is_offered_firm() {
        for role in [ViewerRole::Clerk, ViewerRole::Lawyer, ViewerRole::Admin] {
            let labels = labels(role);
            assert!(
                !labels.contains(&"Firm".to_string()),
                "{role:?}: {labels:?}"
            );
        }
        let owner_labels = labels(ViewerRole::Owner);
        assert!(owner_labels.contains(&"Firm".to_string()));
        assert!(!owner_labels.contains(&"Brands".to_string()));
        assert!(!owner_labels.contains(&"Firms".to_string()));
    }

    /// Every tier, including a client, is offered Profile — the self-service
    /// avatar page carries no tier gate at all.
    #[test]
    fn every_tier_is_offered_profile() {
        for role in [
            ViewerRole::Client,
            ViewerRole::Clerk,
            ViewerRole::Lawyer,
            ViewerRole::Admin,
            ViewerRole::Owner,
        ] {
            assert!(
                labels(role).contains(&"Profile".to_string()),
                "{role:?} must see Profile"
            );
        }
    }

    /// The mapping reaches the rendered row: a firm viewer's navbar carries the
    /// Team home and neither tier-gated door; a client's carries neither the
    /// Team home nor them.
    #[test]
    fn the_rendered_navbar_gates_the_firm_destinations() {
        fn render(role: ViewerRole) -> String {
            let mut dom = VirtualDom::new_with_props(
                AppNavbar,
                AppNavbarProps {
                    main_id: None,
                    destinations: app_destinations(role),
                    logo: None,
                },
            );
            dom.rebuild_in_place();
            dioxus_ssr::render(&dom)
        }

        for role in [ViewerRole::Lawyer, ViewerRole::Admin, ViewerRole::Owner] {
            let out = render(role);
            assert!(out.contains(r#"href="/app/home""#), "{out}");
            assert!(out.contains(r#"href="/app/calendar""#), "{out}");
            assert_eq!(out.contains(r#"href="/app/admin""#), role.is_admin_tier());
        }

        for role in [ViewerRole::Lawyer, ViewerRole::Admin] {
            let out = render(role);
            assert!(!out.contains(r#"href="/app/owner""#), "{out}");
        }
        let owner = render(ViewerRole::Owner);
        assert!(owner.contains(r#"href="/app/owner""#), "{owner}");
        assert!(!owner.contains(r#"href="/app/admin/brands""#), "{owner}");

        let client = render(ViewerRole::Client);
        assert!(!client.contains(r#"href="/app/team""#), "{client}");
        assert!(
            client.contains(r#"href="/portal/client/matters""#),
            "{client}"
        );
        assert!(client.contains(r#"href="/portal/profile""#), "{client}");
    }

    /// Nothing under `/app/admin` is advertised to a tier that cannot enter it,
    /// including the surfaces that hang beneath the desk rather than beside it.
    ///
    /// The assertion above matches `href="/app/admin"` with its closing quote,
    /// so a deeper path like the matter directory at `/app/admin/projects`
    /// slips past it. This one matches the prefix, which is the property that
    /// actually holds: admission to every one of them is the same Owner/Admin
    /// route bypass.
    #[test]
    fn no_admin_prefix_reaches_a_tier_below_admin() {
        for role in [ViewerRole::Lawyer, ViewerRole::Clerk, ViewerRole::Client] {
            let mut dom = VirtualDom::new_with_props(
                AppNavbar,
                AppNavbarProps {
                    main_id: None,
                    destinations: app_destinations(role),
                    logo: None,
                },
            );
            dom.rebuild_in_place();
            let out = dioxus_ssr::render(&dom);
            assert!(
                !out.contains(r#"href="/app/admin"#),
                "rank {} sees an admin destination: {out}",
                role.authority_rank()
            );
        }
    }

    /// The palette carries the navbar's destinations minus Sign out, which
    /// include Purchases, plus the clause library for the admin tier.
    #[test]
    fn the_palette_adds_purchases_and_admin_clauses() {
        let hrefs = |role: ViewerRole| -> Vec<String> {
            palette_destinations(role)
                .into_iter()
                .map(|link| link.href)
                .collect()
        };
        for role in [ViewerRole::Owner, ViewerRole::Admin] {
            let links = hrefs(role);
            assert!(links.iter().any(|path| path == "/purchases"));
            assert!(links
                .iter()
                .any(|path| path == crate::clause_library::CLAUSES_PATH));
        }
    }

    /// A client's palette adds Purchases to their navbar, minus Sign out.
    /// Never a firm home,
    /// the inbox, or an admin door — the palette must not advertise a 403.
    #[test]
    fn a_client_palette_lists_no_firm_or_admin_destination() {
        let hrefs: Vec<String> = palette_destinations(ViewerRole::Client)
            .into_iter()
            .map(|link| link.href)
            .collect();
        assert_eq!(
            hrefs,
            crate::client_workspace::ClientPage::ALL
                .map(crate::client_workspace::ClientPage::path)
                .into_iter()
                .chain(["/purchases", "/portal/profile"])
                .collect::<Vec<_>>()
        );
    }

    /// The clause library is an admin destination: no tier below admin is
    /// offered it, because admission to `/app/admin` is one Owner/Admin route
    /// bypass the navbar's absence of it reflects.
    #[test]
    fn the_clause_library_reaches_admin_tiers_only() {
        for role in [ViewerRole::Client, ViewerRole::Clerk, ViewerRole::Lawyer] {
            let hrefs: Vec<String> = palette_destinations(role)
                .into_iter()
                .map(|link| link.href)
                .collect();
            assert!(
                !hrefs.iter().any(|href| href.starts_with("/app/admin")),
                "rank {} palette carries an admin destination: {hrefs:?}",
                role.authority_rank()
            );
        }
        for role in [ViewerRole::Admin, ViewerRole::Owner] {
            let hrefs: Vec<String> = palette_destinations(role)
                .into_iter()
                .map(|link| link.href)
                .collect();
            assert!(
                hrefs.contains(&crate::clause_library::CLAUSES_PATH.to_string()),
                "rank {} palette misses the clause library: {hrefs:?}",
                role.authority_rank()
            );
        }
    }

    const FIRM: uuid::Uuid = uuid::Uuid::from_u128(1);
    const OTHER_FIRM: uuid::Uuid = uuid::Uuid::from_u128(2);
    const CLONE_URL: &str = "https://forge.example.test/example-firm/library.git";

    /// A provisioned Firm Library links to the repository's root page on its Forgejo, not the clone URL.
    #[test]
    fn a_provisioned_firm_library_links_to_the_repository_root() {
        for role in [
            ViewerRole::Clerk,
            ViewerRole::Lawyer,
            ViewerRole::Admin,
            ViewerRole::Owner,
        ] {
            assert_eq!(
                firm_library_link(role, &[(FIRM, Some(CLONE_URL.into()))], None),
                Some(FirmLibraryLink {
                    href: Some("https://forge.example.test/example-firm/library".into())
                }),
                "{role:?}"
            );
        }
    }

    /// A Firm with no Forgejo organization is shown as not provisioned, with no link that would 404.
    #[test]
    fn an_unprovisioned_firm_library_carries_no_link() {
        assert_eq!(
            firm_library_link(ViewerRole::Lawyer, &[(FIRM, None)], None),
            Some(FirmLibraryLink { href: None })
        );
        assert_eq!(
            firm_library_link(ViewerRole::Lawyer, &[], None),
            Some(FirmLibraryLink { href: None })
        );
    }

    /// A client belongs to no Firm, so even a Firm it holds a matter with lists no library for it.
    #[test]
    fn a_client_has_no_firm_library_link() {
        assert_eq!(
            firm_library_link(ViewerRole::Client, &[(FIRM, Some(CLONE_URL.into()))], None),
            None
        );
    }

    /// The selected Firm's library wins; with none selected, the first provisioned one does.
    #[test]
    fn the_firm_library_link_follows_the_selected_firm() {
        let libraries = [(FIRM, None), (OTHER_FIRM, Some(CLONE_URL.into()))];
        assert_eq!(
            firm_library_link(ViewerRole::Owner, &libraries, Some(FIRM)),
            Some(FirmLibraryLink { href: None })
        );
        assert_eq!(
            firm_library_link(ViewerRole::Owner, &libraries, None)
                .and_then(|link| link.href)
                .as_deref(),
            Some("https://forge.example.test/example-firm/library")
        );
    }

    /// Sign out is never a palette destination at any tier.
    #[test]
    fn sign_out_is_never_a_palette_destination() {
        for role in [
            ViewerRole::Client,
            ViewerRole::Clerk,
            ViewerRole::Lawyer,
            ViewerRole::Admin,
            ViewerRole::Owner,
        ] {
            let hrefs: Vec<String> = palette_destinations(role)
                .into_iter()
                .map(|link| link.href)
                .collect();
            assert!(
                !hrefs.contains(&APP_SIGN_OUT_HREF.to_string()),
                "{role:?} palette offers Sign out: {hrefs:?}"
            );
        }
    }

    /// `firm_brand_mark` resolves the tokens href for whichever brand the
    /// `views::brand` task-local currently scopes, matching
    /// `brand_style::brand_tokens_href`'s own per-key resolution — the same
    /// property `firm_app_logo`/`firm_name_from_context` already hold for the
    /// mark and the name.
    #[tokio::test]
    async fn firm_brand_mark_resolves_the_scoped_brands_tokens_href() {
        use views::brand::{scope, DEFAULT_BRANDING, DELETE_YOUR_DATA_BRANDING};

        scope(&DEFAULT_BRANDING, async {
            assert_eq!(
                firm_brand_mark().tokens_href,
                "/public/css/brand-neon-tokens.css"
            );
        })
        .await;

        scope(&DELETE_YOUR_DATA_BRANDING, async {
            assert_eq!(
                firm_brand_mark().tokens_href,
                "/public/css/brand-delete-your-data-tokens.css"
            );
        })
        .await;
    }

    /// With no request-extension middleware in the way (the direct-call test
    /// path every other `_from_context` accessor here already exercises),
    /// `app_tokens_href_from_context` falls back to resolving the href
    /// directly from the scoped brand, never an empty string.
    #[tokio::test]
    async fn app_tokens_href_from_context_falls_back_to_the_scoped_brand() {
        use views::brand::{scope, DELETE_YOUR_DATA_BRANDING};

        scope(&DELETE_YOUR_DATA_BRANDING, async {
            assert_eq!(
                app_tokens_href_from_context().await,
                "/public/css/brand-delete-your-data-tokens.css"
            );
        })
        .await;
    }
}
