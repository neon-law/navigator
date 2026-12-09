//! The public site header, as a Dioxus component (issue #641, Phase 2).
//!
//! The successor to the public marketing navbar in the `views::layout` —
//! the brand mark (logo + site name, linked home) and the primary navigation
//! every public page carries, plus an optional utility group for the
//! auth-aware links (Sign in, or Portal/Lawyer/Sign out) the server resolves per
//! request. It is the public counterpart to [`crate::components::NavigatorNavbar`],
//! which is the *authenticated* application chrome (#792).
//!
//! Prop-driven like [`crate::components::SiteFooterLegal`]: the process brand
//! (`views::brand`) and the request's auth state map onto its props server-side,
//! so the wasm client never links the view layer and a white-label deploy
//! emits its own identity and destinations.
//!
//! **The mobile menu carries no JavaScript.** Public pages are server-rendered
//! and ship no hydration bundle, so a toggle held in a signal would render as an
//! inert button. The disclosure is therefore a hidden checkbox the burger label
//! flips, and CSS reveals the link rows from `:checked` — the one mechanism that
//! needs no script and no `::details-content` support. Above the breakpoint the
//! burger is `display: none` and the rows are always shown, so the checkbox
//! state cannot strand a desktop visitor's navigation.

#![allow(clippy::doc_markdown)]

use dioxus::prelude::*;

use crate::components::ExternalLink;

/// Hoist a public brand's mark into the document head as its browser-tab icon.
///
/// Header-bearing pages render this through [`SiteHeader`]. Bare holding pages
/// render it directly, so choosing a quieter page frame never drops the brand
/// identity from the browser tab.
#[component]
pub(crate) fn BrandFavicon(logo_href: String) -> Element {
    if logo_href.is_empty() {
        return rsx! {};
    }

    let mime_type = if std::path::Path::new(&logo_href)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"))
    {
        "image/svg+xml"
    } else {
        "image/png"
    };

    rsx! {
        document::Link {
            rel: "icon",
            r#type: mime_type,
            href: "{logo_href}",
        }
    }
}

/// One navigation destination. `current` marks the active page so the anchor
/// carries `aria-current="page"` and the active-link styling.
#[derive(Clone, PartialEq, Eq)]
pub struct SiteNavLink {
    pub label: String,
    pub href: String,
    pub current: bool,
}

impl SiteNavLink {
    /// A non-current destination.
    #[must_use]
    pub fn new(label: impl Into<String>, href: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            href: href.into(),
            current: false,
        }
    }

    /// Mark this destination as the active page.
    #[must_use]
    pub fn current(mut self) -> Self {
        self.current = true;
        self
    }
}

/// The public site header.
///
/// - `brand_name` / `home_href` / `logo_href`: the brand mark, linked home. The
///   logo is decorative (`alt=""`) — the brand name follows in text and the
///   anchor is labelled, so the mark would otherwise be announced twice.
/// - `destinations`: the primary marketing nav, in order.
/// - `utility`: the auth-aware links (empty for an anonymous reader),
///   rendered as a trailing group set off from the primary nav.
/// - `menu_id`: the id tying the narrow-viewport burger label to its checkbox.
///   A page renders one header and wants the default; the `/design` gallery
///   renders two, and a repeated id would make the second burger toggle the
///   first header's menu.
#[component]
pub fn SiteHeader(
    brand_name: String,
    home_href: String,
    logo_href: String,
    destinations: Vec<SiteNavLink>,
    #[props(default)] utility: Vec<SiteNavLink>,
    #[props(default = "site-menu".to_string())] menu_id: String,
    #[props(default)] phone: String,
    #[props(default)] sticky: bool,
    /// Lead with "Star this Repo" instead of the voice line; the inner value
    /// is the star count when one is known.
    #[props(default)]
    star_repo: Option<Option<u64>>,
) -> Element {
    rsx! {
        // The browser-tab icon is the same mark the header paints two lines
        // below, so it cannot drift from it and a white-label deploy's tab
        // carries its own logo rather than someone else's. It rides with the
        // header rather than sitting in each page's own `<head>` block because
        // every page that renders a header wants it and none wants a different
        // one; `document::Link` hoists it into `<head>` from here.
        //
        // The MIME type is derived from the mark rather than hardcoded: the
        // built-in mark is a PNG and a white-label bundle may mount an SVG, and
        // a `type` that disagrees with the bytes is a tab icon the browser
        // declines to draw. A browser that cannot use it falls back to
        // requesting `/favicon.ico`, which this deployment does not serve — one
        // 404 for a tab icon, not a broken page.
        BrandFavicon { logo_href: logo_href.clone() }
        // Without this a phone lays the page out in a 980px imaginary window and
        // scales the result down, so every `max-width` breakpoint in the
        // stylesheet is measured against a viewport the device does not have —
        // the burger below never appears, and the whole site renders as a
        // shrunken desktop. It rides here for the same reason the icon does:
        // every page that renders a header needs it and none needs a different
        // one.
        document::Meta {
            name: "viewport",
            content: "width=device-width, initial-scale=1",
        }
        header { class: if sticky { "site-header site-header--sticky" } else { "site-header" },
            nav { class: "site-header__nav", "aria-label": "Primary",
                a {
                    class: "site-header__brand",
                    href: "{home_href}",
                    "aria-label": "{brand_name} home",
                    if !logo_href.is_empty() {
                        img {
                            class: "site-header__logo",
                            src: "{logo_href}",
                            alt: "",
                            width: "32",
                            height: "32",
                        }
                    }
                    strong { "{brand_name}" }
                }
                // The brand's own voice line is the page's first call to
                // action. It sits before the disclosure, so a phone shows it
                // with the menu closed; each brand dials its own number, which
                // is how an inbound call reaches that brand's call script.
                if let Some(stars) = star_repo {
                    super::StarRepoButton {
                        class: "site-header__call nav-btn nav-btn--primary".to_string(),
                        stars,
                    }
                } else if !phone.is_empty() {
                    a {
                        class: "site-header__call nav-btn nav-btn--primary",
                        href: "{super::site_footer::tel_href(&phone)}",
                        svg {
                            class: "site-header__call-icon",
                            xmlns: "http://www.w3.org/2000/svg",
                            "viewBox": "0 0 16 16",
                            width: "16",
                            height: "16",
                            "aria-hidden": "true",
                            path { fill: "currentColor", d: "M3.65 1.33a1 1 0 0 1 1.48.1l1.7 2.18c.32.4.43.93.3 1.42l-.52 2.08a.5.5 0 0 0 .13.48l2.32 2.32a.5.5 0 0 0 .48.13l2.08-.52a1.6 1.6 0 0 1 1.42.3l2.18 1.7c.5.38.55 1.12.1 1.57l-.98.98c-.7.7-1.75 1.01-2.73.66a17.6 17.6 0 0 1-6.62-4.17A17.6 17.6 0 0 1 .82 4.04c-.35-.98-.04-2.03.66-2.73z" }
                        }
                        span { class: "site-header__call-verb", "Call " }
                        span { class: "site-header__call-number", "{phone}" }
                    }
                }
                // The narrow-viewport disclosure. The input holds the state and
                // the accessible name; the label is the visual burger and is
                // hidden from assistive technology because the input it drives
                // is already announced. Both are inert above the breakpoint,
                // where the rows below render unconditionally.
                input {
                    class: "site-header__toggle",
                    r#type: "checkbox",
                    id: "{menu_id}",
                    "aria-label": "Menu",
                }
                label {
                    class: "site-header__burger",
                    r#for: "{menu_id}",
                    "aria-hidden": "true",
                    span { class: "site-header__burger-bar" }
                    span { class: "site-header__burger-bar" }
                    span { class: "site-header__burger-bar" }
                }
                ul { class: "site-header__links",
                    for link in destinations.iter() {
                        SiteHeaderLink { link: link.clone() }
                    }
                }
                if !utility.is_empty() {
                    ul { class: "site-header__utility",
                        for link in utility.iter() {
                            SiteHeaderLink { link: link.clone() }
                        }
                    }
                }
            }
        }
    }
}

/// One rendered nav `<li>`. The active page carries `aria-current="page"` and
/// the `--active` modifier; the rest are plain links.
///
/// A destination that leaves our domains — GitHub, the docs, a portal on a
/// different origin — renders through [`ExternalLink`] instead of a plain
/// anchor, so it opens in a new tab, carries the OWASP `rel` pair, and shows
/// the off-site glyph, exactly like an off-site footer link.
#[component]
fn SiteHeaderLink(link: SiteNavLink) -> Element {
    let class = if link.current {
        "site-header__link site-header__link--active"
    } else {
        "site-header__link"
    };
    rsx! {
        li {
            if link.href.starts_with("http") {
                ExternalLink { class: class.to_string(), href: link.href.clone(), current: link.current, "{link.label}" }
            } else {
                a {
                    class: "{class}",
                    href: "{link.href}",
                    "aria-current": if link.current { Some("page") } else { None },
                    "{link.label}"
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

    /// The anonymous public header: brand + primary nav, no utility group.
    fn anonymous_html() -> String {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: "/public/img/logo.svg".to_string(),
                    destinations: vec![
                        SiteNavLink::new("Services", "/#services"),
                        SiteNavLink::new("Blog", "/blog").current(),
                        SiteNavLink::new("Team", "/team"),
                        SiteNavLink::new("Notations", "/notations"),
                    ],
                }
            }
        }
        ssr(app)
    }

    /// The signed-in header: the same nav plus a utility group.
    fn signed_in_html() -> String {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: "/public/img/logo.svg".to_string(),
                    destinations: vec![SiteNavLink::new("Services", "/#services")],
                    utility: vec![SiteNavLink::new("Portal", "/app/projects")],
                }
            }
        }
        ssr(app)
    }

    #[test]
    fn renders_the_brand_mark_linked_home() {
        let out = anonymous_html();
        assert!(out.contains(r#"href="/""#), "brand links home: {out}");
        assert!(
            out.contains("Daybridge Divorce home"),
            "brand anchor is labelled"
        );
        // The logo is decorative — the brand text and label carry the name.
        assert!(out.contains(r#"alt="""#), "logo is decorative: {out}");
    }

    #[test]
    fn a_text_wordmark_does_not_emit_an_empty_image() {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: String::new(),
                    destinations: vec![SiteNavLink::new("Services", "/services")],
                }
            }
        }
        let out = ssr(app);
        assert!(
            out.contains("Daybridge Divorce"),
            "text wordmark remains: {out}"
        );
        assert!(!out.contains("site-header__logo"), "no empty logo: {out}");
        assert!(!out.contains("rel=\"icon\""), "no empty favicon: {out}");
    }

    #[test]
    fn lists_every_destination_in_order() {
        let out = anonymous_html();
        let services = out.find("Services").expect("Services present");
        let blog = out.find("Blog").expect("Blog present");
        let team = out.find("Team").expect("Team present");
        let notations = out.find("Notations").expect("Notations present");
        assert!(
            services < blog && blog < team && team < notations,
            "in order: {out}"
        );
    }

    #[test]
    fn marks_the_current_page() {
        let out = anonymous_html();
        assert!(
            out.contains(r#"aria-current="page""#),
            "the active page carries aria-current: {out}",
        );
        assert!(
            out.contains("site-header__link--active"),
            "the active page carries the active modifier",
        );
    }

    #[test]
    fn renders_the_utility_group_only_when_present() {
        // An anonymous reader passes no utility links, so the group is absent.
        assert!(!anonymous_html().contains("site-header__utility"));
        // A signed-in reader gets the utility group with their links.
        let out = signed_in_html();
        assert!(out.contains("site-header__utility"));
        assert!(out.contains("Portal"));
    }

    /// The mobile menu is a checkbox the burger label flips, and it has to be
    /// exactly that: public pages ship no hydration bundle, so a toggle held in
    /// a signal would render as a button that does nothing.
    ///
    /// Three things make it usable, and each is asserted because each is easy to
    /// lose in a refactor: the input carries the accessible name, the label
    /// points at the input by `for` (a click target that is not nested inside
    /// it), and the burger's own bars are hidden from assistive technology so it
    /// is announced once rather than four times.
    #[test]
    fn the_mobile_menu_toggles_without_javascript() {
        let out = anonymous_html();
        assert!(
            out.contains(r#"type="checkbox""#) && out.contains(r#"id="site-menu""#),
            "the disclosure is a checkbox: {out}"
        );
        assert!(
            out.contains(r#"aria-label="Menu""#),
            "the input carries the accessible name: {out}"
        );
        assert!(
            out.contains(r#"for="site-menu""#),
            "the burger label drives it: {out}"
        );
        assert!(
            out.contains(r#"class="site-header__burger" for="site-menu" aria-hidden="true""#),
            "the burger is hidden from assistive technology: {out}"
        );
        assert_eq!(
            out.matches("site-header__burger-bar").count(),
            3,
            "three bars: {out}"
        );
        // No script, on a page that could not run one.
        assert!(!out.contains("<script"), "no script: {out}");
        assert!(!out.contains("onclick"), "no inline handler: {out}");
    }

    /// An off-site utility destination (e.g. Source, on GitHub) opens in a new
    /// tab, carries the OWASP `rel` pair, and shows the off-site glyph — the
    /// same treatment every other off-site link on the site already carries.
    #[test]
    fn an_off_site_destination_gets_the_external_link_treatment() {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: "/public/img/logo.svg".to_string(),
                    destinations: vec![SiteNavLink::new("Blog", "/blog")],
                    utility: vec![SiteNavLink::new(
                        "Source",
                        "https://github.com/neon-law/navigator",
                    )],
                }
            }
        }
        let out = ssr(app);
        assert!(
            out.contains(r#"href="https://github.com/neon-law/navigator""#),
            "the off-site destination renders: {out}"
        );
        assert!(out.contains(r#"target="_blank""#), "opens a new tab: {out}");
        assert!(
            out.contains(r#"rel="noopener noreferrer""#),
            "carries the OWASP rel pair: {out}"
        );
        assert!(
            out.contains("<title>opens in a new tab</title>"),
            "shows the off-site glyph's accessible name: {out}"
        );
        // The internal destination beside it carries none of that.
        let blog = out.find("/blog").expect("the internal link renders");
        assert!(
            !out[..blog + 20].contains("target=\"_blank\""),
            "the internal destination is a plain link: {out}"
        );
    }

    /// An off-site destination can still be the active page, carrying
    /// `aria-current="page"` alongside its off-site treatment.
    #[test]
    fn an_off_site_destination_can_be_the_current_page() {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: "/public/img/logo.svg".to_string(),
                    destinations: vec![
                        SiteNavLink::new("Docs", "https://docs.example.com/")
                            .current(),
                    ],
                }
            }
        }
        let out = ssr(app);
        assert!(out.contains(r#"aria-current="page""#), "{out}");
        assert!(
            out.contains("site-header__link site-header__link--active"),
            "the active modifier still applies: {out}"
        );
        assert!(out.contains(r#"target="_blank""#), "{out}");
    }

    /// The brand's voice line is the header's call to action: a `tel:` link
    /// that dials digits, placed before the burger so a phone shows it with
    /// the menu closed, and named by its visible text.
    #[test]
    fn the_brand_phone_is_a_click_to_call_link_outside_the_menu() {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: String::new(),
                    destinations: vec![SiteNavLink::new("Blog", "/blog")],
                    phone: "+1 510 800 2090".to_string(),
                }
            }
        }
        let out = ssr(app);
        let call = out
            .find(r#"class="site-header__call nav-btn nav-btn--primary" href="tel:+15108002090""#)
            .unwrap_or_else(|| panic!("the call link dials digits: {out}"));
        let burger = out.find("site-header__toggle").expect("burger renders");
        assert!(call < burger, "the call link sits outside the menu: {out}");
        assert!(
            out.contains("+1 510 800 2090"),
            "the number is visible: {out}"
        );
        assert!(
            !out.contains("aria-label=\"Call"),
            "named by its text: {out}"
        );
    }

    /// A brand that stars the repository shows that button in the call's place.
    #[test]
    fn star_repo_replaces_the_call_link() {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Neon Law".to_string(),
                    home_href: "/".to_string(),
                    logo_href: String::new(),
                    destinations: vec![SiteNavLink::new("Blog", "/blog")],
                    phone: "+1 510 800 2090".to_string(),
                    star_repo: Some(Some(7)),
                }
            }
        }
        let out = ssr(app);
        assert!(
            out.contains("Star this Repo") && out.contains(" 7"),
            "{out}"
        );
        assert!(!out.contains("tel:"), "{out}");
    }

    #[test]
    fn no_phone_renders_no_call_link() {
        assert!(!anonymous_html().contains("site-header__call"));
    }

    /// Two headers on one page carry two distinct menu ids.
    ///
    /// Only the `/design` gallery renders more than one header, and it used to
    /// render both with the hard-coded `site-menu`: a duplicate id in an ARIA
    /// and label relationship (axe's `duplicate-id-aria`), which also pointed
    /// the second burger at the first header's checkbox.
    #[test]
    fn a_second_header_on_the_page_gets_its_own_menu_id() {
        fn app() -> Element {
            rsx! {
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: "/public/img/logo.svg".to_string(),
                    destinations: vec![SiteNavLink::new("Blog", "/blog")],
                }
                SiteHeader {
                    brand_name: "Daybridge Divorce".to_string(),
                    home_href: "/".to_string(),
                    logo_href: "/public/img/logo.svg".to_string(),
                    destinations: vec![SiteNavLink::new("Blog", "/blog")],
                    menu_id: "shell-menu".to_string(),
                }
            }
        }
        let out = ssr(app);
        assert_eq!(
            out.matches(r#"id="site-menu""#).count(),
            1,
            "the default id is used once: {out}"
        );
        assert_eq!(
            out.matches(r#"id="shell-menu""#).count(),
            1,
            "the second header holds its own state: {out}"
        );
        assert_eq!(
            out.matches(r#"for="shell-menu""#).count(),
            1,
            "and its burger drives that checkbox, not the first one: {out}"
        );
    }
}
