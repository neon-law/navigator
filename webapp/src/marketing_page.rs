//! The band vocabulary every marketing page is built from, and the one
//! renderer that draws it.
//!
//! **Why one module for several pages.** The firm's marketing pages are the
//! same handful of shapes in a different order: a hero, prose bands, card
//! grids, a numbered walk, and a closing call to action. Modelling those shapes
//! once ([`Band`]) and letting each page order them is what keeps a new page a
//! data change rather than a new component tree.
//!
//! Firm marketing copy lives in the brand crate's English catalog
//! (`neon/locales/en/*.yaml`). This module renders the injected page data; it
//! does not look up keys itself. The portal router resolves each page's content
//! at router-build time and injects it, so no page here resolves per-request
//! data.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::components::pricing::{DayRateBadge, PricingCard, PricingSection};
use crate::components::stage_graph::{StageGraph, StageNode};
use crate::components::{
    is_external_href, BillMarkGlyph, ExternalLink, PlainCodeBlock, PlatformMark, PlatformMarkGlyph,
    PracticeMark, PracticeMarkGlyph, PublicShell, SocialMeta, StatEntry, StatGrid, TestimonialCard,
    TestimonialSection,
};
use crate::lead_capture::{LeadCaptureContext, LeadCaptureCopy, LeadCaptureForm};
use crate::litigation_page::HeroWord;
use crate::public_chrome::{PublicChrome, PublicFooter, PublicHeader};
use crate::services_search::{ServicesBand, ServicesSearch};

/// The marketing-page stylesheet, hoisted alongside `theme.css` and the shared
/// token layer.
pub const MARKETING_STYLESHEET_HREF: &str = "/public/css/marketing-page.css";

/// One run of prose. `emphasis` renders it as `<strong>`.
///
/// Marketing copy leans on a bolded clause per paragraph — "the lawyer is
/// responsible, and the lawyer signs" — so a paragraph is a sequence of runs
/// rather than a string. Modelling it as data keeps the copy wasm-safe and
/// keeps markup out of the content.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct Run {
    pub text: String,
    pub emphasis: bool,
    #[serde(default)]
    pub code: bool,
    /// When set, the run renders as an `<a>` to this href rather than as text.
    pub href: Option<String>,
}

impl Run {
    /// Plain prose.
    #[must_use]
    pub fn plain(text: &str) -> Self {
        Self {
            text: text.to_string(),
            emphasis: false,
            code: false,
            href: None,
        }
    }

    /// Prose the page bolds.
    #[must_use]
    pub fn strong(text: &str) -> Self {
        Self {
            text: text.to_string(),
            emphasis: true,
            code: false,
            href: None,
        }
    }

    /// An inline link — prose that navigates to `href`.
    #[must_use]
    pub fn link(text: &str, href: &str) -> Self {
        Self {
            text: text.to_string(),
            emphasis: false,
            code: false,
            href: Some(href.to_string()),
        }
    }
}

/// A paragraph: the runs that compose it.
pub type Paragraph = Vec<Run>;

/// One card in a card band — a program on the home page, or a commitment on an
/// audience page.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct Card {
    pub title: String,
    /// Resolved public logo for a brand directory card.
    #[serde(default)]
    pub logo_href: Option<String>,
    /// Short labels rendered as a chip row. Empty renders no row.
    pub chips: Vec<String>,
    pub body: Vec<Paragraph>,
    /// Optional deep link to the page that expands this card. In the
    /// pricing-card style this is the call to action instead.
    pub href: Option<String>,
    pub href_label: Option<String>,
    /// The billing cadence, read only in the pricing-card style.
    pub cadence: Option<String>,
    /// Bullet features, read only in the pricing-card style.
    pub features: Vec<String>,
    /// The flat fee's published day rate, read only in the pricing-card
    /// style. See [`crate::components::pricing::PricingCard::day_rate`].
    pub day_rate: Option<DayRateBadge>,
}

/// One labelled step list behind a [`Band::Steps`] toggle.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct StepsTab {
    pub label: String,
    pub items: Vec<Step>,
}

/// One entry in a numbered walk.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct Step {
    pub title: String,
    pub body: Vec<Paragraph>,
    /// A screenshot under the body, as a resolved `src` and its alt text.
    #[serde(default)]
    pub image: Option<StepImage>,
    /// What this stage costs, e.g. "$5,000". A band with any priced step
    /// renders as a path of stages, each carrying its price tag.
    #[serde(default)]
    pub price: Option<String>,
    /// What the price buys or how it is charged: "flat fee", "each".
    #[serde(default)]
    pub cadence: Option<String>,
    /// A short name other steps use in `after`.
    #[serde(default)]
    pub id: Option<String>,
    /// The ids of the steps this one can follow. Any step with `after` draws
    /// the band's stages as a graph above the list.
    #[serde(default)]
    pub after: Vec<String>,
    /// Short lines naming what the stage's fee covers, what it leaves out,
    /// and which hearings come after. Rendered in the ordered list and in
    /// the graph's hover detail panel.
    #[serde(default)]
    pub details: Vec<String>,
}

/// A step's screenshot.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct StepImage {
    pub src: String,
    pub alt: String,
}

/// One labeled link in the steps band's on-ramp panel.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct OnRampEntry {
    pub label: String,
    pub href: String,
}

/// The optional hope-first panel above a steps band's graph. The band
/// carrying `None` renders no panel markup, so a page without an on-ramp
/// — Vesta — is unchanged by construction.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct OnRamp {
    pub title: String,
    pub lead: Vec<Paragraph>,
    pub entries: Vec<OnRampEntry>,
    pub safety: String,
}

/// One labeled place in a Project's connected-work diagram.
///
/// The public diagram names the work surface, not a particular account, URL,
/// or matter. That keeps the visual useful without publishing a client or a
/// provider credential.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct ProjectNetworkNode {
    pub label: String,
    pub detail: String,
}

/// One platform's download box.
///
/// Resolved server-side by the page that mounts the band — the href carries a
/// version, and only the server knows which release it is running — so this
/// struct holds finished strings rather than the coordinates to build them.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct Download {
    /// The platform's own word, for the box's `data-download-platform` hook.
    pub platform: String,
    /// The box's heading: `macOS` or `Linux`.
    pub label: String,
    /// Which machine the archive runs on, under the heading.
    pub detail: String,
    /// The archive's filename, shown so a reader can match what lands in their
    /// downloads folder to the box they clicked.
    pub filename: String,
    /// The absolute URL of the archive on the public GitHub Release.
    pub href: String,
    /// The line mark the box opens on.
    pub mark: PlatformMark,
}

/// The package-manager route, published beside the boxes.
///
/// Not a fourth box: it installs on one platform, it upgrades in place, and a
/// box that ran a shell command rather than downloading a file would lie about
/// what clicking it does.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct PackageInstall {
    pub heading: String,
    pub body: Vec<Paragraph>,
    /// The commands a reader copies. Homebrew is two lines: `brew trust` of
    /// the tap, then `brew install` of the tap-qualified formula, which also
    /// upgrades in place.
    pub commands: Vec<String>,
}

/// One attributed client review in a [`Band::Testimonials`] run.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct TestimonialEntry {
    /// Who said it, as published. Rendered as the card's attribution row.
    pub author: String,
    /// When the review is from — the engagement it came out of, or the date
    /// it was left.
    pub when: String,
    /// The review itself.
    pub body: String,
}

/// One horizontal band of a marketing page.
///
/// A page is an ordered list of these. Adding a band shape here is the only
/// way a page grows a new kind of section, which is what stops four pages from
/// drifting into four private layouts.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub enum Band {
    Photos(Vec<StepImage>),
    /// A centred statement: a large lead line over supporting prose. The
    /// mission band on the home page, and the opening argument on each
    /// audience page.
    Statement {
        /// Screen-reader heading for the band. Rendered visually hidden when
        /// `lead` is doing the visible work.
        heading: String,
        lead: String,
        body: Vec<Paragraph>,
    },
    /// A titled grid of cards.
    Cards {
        anchor: String,
        overline: String,
        heading: String,
        description: Option<String>,
        items: Vec<Card>,
        /// Render with the shared "Navigator-UX" pricing-card treatment
        /// instead of the plain grid.
        pricing_style: bool,
    },
    /// A titled run of statistics: the value, what it measures, and the
    /// qualifier that keeps the claim honest. Each entry renders as a
    /// [`crate::components::StatGrid`] card, and a stat never renders
    /// without its qualifier — see [`StatEntry::note`].
    Stats {
        anchor: String,
        overline: String,
        heading: String,
        description: Option<String>,
        items: Vec<StatEntry>,
    },
    /// A titled run of client testimonials, rendering the shared
    /// [`crate::components::TestimonialSection`] component.
    Testimonials {
        anchor: String,
        overline: String,
        heading: String,
        description: Option<String>,
        items: Vec<TestimonialEntry>,
    },
    /// A user-controlled public presentation video.
    Video {
        anchor: String,
        overline: String,
        heading: String,
        description: Option<String>,
        label: String,
        src: String,
    },
    /// A titled, numbered walk.
    Steps {
        anchor: String,
        overline: String,
        heading: String,
        description: Option<String>,
        items: Vec<Step>,
        /// The optional hope-first panel above the graph. Absent on Vesta.
        on_ramp: Option<OnRamp>,
        /// Alternate step lists behind a toggle, one per tab, shown instead
        /// of `items` when present, such as one per chat assistant.
        tabs: Vec<StepsTab>,
    },
    /// A Project-centered map of the work surfaces that meet around Navigator.
    ProjectNetwork {
        anchor: String,
        overline: String,
        heading: String,
        description: Option<String>,
        center_eyebrow: String,
        center_heading: String,
        center_detail: String,
        left_lane_label: String,
        right_lane_label: String,
        left: Vec<ProjectNetworkNode>,
        right: Vec<ProjectNetworkNode>,
        mcp_tools: Vec<String>,
        agentic_coding_tools: Vec<String>,
        saas_tools: Vec<String>,
    },
    /// The three CLI download boxes, and the package-manager route beside
    /// them.
    ///
    /// Its boxes wear `home.css`'s `.home-practice` treatment — the same object
    /// the firm's home page ends on, hover wash and all — so a reader who has
    /// been to the front page meets something they already know how to use.
    /// [`MarketingShell`] hoists that sheet for any page carrying this band.
    Downloads {
        anchor: String,
        overline: String,
        heading: String,
        description: Option<String>,
        /// The release every href in `items` names. Printed once, above the
        /// boxes, rather than three times inside them.
        version: String,
        /// Where a reader goes for an older release or the notes.
        archive_href: String,
        archive_label: String,
        items: Vec<Download>,
        package: Option<PackageInstall>,
    },
    /// The firm's individual services, as a searchable schedule.
    ///
    /// Unlike every other band, this one is interactive: it is the public
    /// site's first hydrated surface. It is boxed because a `ServicesBand`
    /// carries the whole schedule, which would otherwise make every `Band` —
    /// and so every `Vec<Band>` — as large as the largest one.
    Services(Box<ServicesBand>),
    /// The closing call to action: an explicit action, or the firm's inquiry form.
    Cta {
        heading: String,
        body: Option<String>,
        #[serde(default)]
        body_runs: Paragraph,
        email: String,
        #[serde(default)]
        action: Option<HeroCta>,
    },
}

impl Band {
    /// Whether this band renders the CLI download boxes.
    ///
    /// A page asks so it can hoist `home.css`, whose `.home-practice` rules the
    /// boxes are written against. A Dioxus page loads only the sheets it names,
    /// so a band whose stylesheet nobody hoists renders as unstyled anchors —
    /// visible, clickable, and wrong.
    #[must_use]
    pub const fn is_downloads(&self) -> bool {
        matches!(self, Self::Downloads { .. })
    }

    /// The services schedule this band carries, if it is one.
    ///
    /// The firm's published-copy guards read the schedule through this rather
    /// than scraping the rendered band's text, so a regulated claim is checked
    /// against the field it was authored in.
    #[must_use]
    pub const fn services(&self) -> Option<&ServicesBand> {
        match self {
            Self::Services(band) => Some(band),
            _ => None,
        }
    }
}

/// Everything one marketing page renders.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct PageContent {
    pub head_title: String,
    pub meta_description: String,
    /// The `og:description` override; `None` previews `meta_description`.
    #[serde(default)]
    pub og_description: Option<String>,
    /// The page's `<h1>`.
    pub title: String,
    /// The first-party line mark above the title. Practice and product pages
    /// use the same SVGs as the four-card slide; audience pages omit it.
    pub hero_mark: Option<PracticeMark>,
    /// Optional decorative artwork beside the hero statement.
    #[serde(default)]
    pub hero_artwork: Option<String>,
    /// The line under the title.
    pub tagline: String,
    /// The `<h1>` as lines of words: the outer `Vec` is the line breaks the
    /// statement sets for itself, the inner one the words on that line, so the
    /// practice skin can set the opening ones in the firm's own colour the way
    /// `/disputes` does.
    ///
    /// Lines are data rather than a `<br>` in a string, because where a
    /// statement breaks is a typographic decision the copy makes — leaving it to
    /// the viewport gives a different reading at every width. Empty renders
    /// `tagline` as one plain run instead, which is what the marketing skin and
    /// any page that has not been given an accent split still do.
    pub hero_lines: Vec<Vec<HeroWord>>,
    /// The paragraph under the hero statement. Empty renders none.
    pub hero_lead: String,
    /// Linked or emphasized opening prose. Empty uses `hero_lead`.
    #[serde(default)]
    pub hero_lead_runs: Paragraph,
    /// The one call to action in the hero. `None` renders none — the closing
    /// [`Band::Cta`] is still where a page's address lives.
    pub hero_cta: Option<HeroCta>,
    pub bands: Vec<Band>,
    #[serde(default)]
    pub lead_capture: LeadCaptureCopy,
    /// Which visual language the page wears.
    pub skin: PageSkin,
}

/// The hero's one call to action: where it goes and what it says.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct HeroCta {
    pub href: String,
    pub label: String,
}

/// Which visual language a marketing page wears.
///
/// One renderer serves every marketing page, and they want different
/// typography: a campaign page and a practice page read differently. Rather
/// than fork the renderer, a page names its skin and the stylesheet keys off a
/// modifier class.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
pub enum PageSkin {
    /// The campaign look the `/lawyers` platform page wears.
    #[default]
    Marketing,
    /// The firm's practice look — the serif statement, the glow, and the carded
    /// body the `/disputes` and `/business` pages wear.
    Practice,
    /// Neon's home: the practice components on the light surface, with a short
    /// hero so the first band sits under the question it asks.
    Home,
}

impl PageSkin {
    /// The modifier class this skin puts on the page root, if any.
    #[must_use]
    pub const fn modifier(self) -> &'static str {
        match self {
            Self::Marketing => "",
            Self::Practice => " fm-page--practice",
            Self::Home => " fm-page--practice fm-page--home",
        }
    }
}

/// The [`PageContent`] — and the request path it publishes at — that the
/// portal router injects for one marketing page. The path is what `og:url`
/// and the canonical link are built from: the router knows it statically,
/// so the page never parses its own request string.
#[derive(Clone, Default)]
pub struct InjectedMarketingPage {
    pub content: PageContent,
    /// The path this router serves the content at (`/services`). Empty in
    /// tests that construct the injection directly.
    pub path: String,
}

/// A marketing page's resolved view.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq, Default)]
pub struct MarketingPageView {
    pub chrome: PublicChrome,
    pub content: PageContent,
    pub lead_capture: LeadCaptureContext,
    /// The `?q=` the request carried, for the searchable services band. Empty
    /// on every page that has no such band, and on an absent or unreadable
    /// query string.
    pub query: String,
    /// The request path the router publishes this page at, for `og:url` and
    /// the canonical link. Empty in direct constructions (tests), which then
    /// publish no canonical URL.
    pub path: String,
}

/// The one query parameter a marketing page reads.
#[cfg(feature = "server")]
#[derive(Deserialize, Default)]
struct MarketingQuery {
    #[serde(default)]
    q: String,
}

/// Resolve the public chrome and one marketing page's static copy.
#[server]
pub async fn marketing_page_view() -> Result<MarketingPageView, ServerFnError> {
    let injected = crate::public_chrome::copy_from_request_or_context(
        consume_context::<InjectedMarketingPage>,
    )
    .await;
    let InjectedMarketingPage { content, path } = injected;
    Ok(MarketingPageView {
        chrome: crate::public_chrome::firm_public_chrome_from_context().await,
        content,
        lead_capture: crate::public_chrome::copy_from_request_or_context(
            consume_context::<LeadCaptureContext>,
        )
        .await,
        query: search_query().await,
        path,
    })
}

/// The request's `?q=`, cut to the search's cap, or an empty needle.
///
/// A malformed query string is an empty needle rather than an error: the
/// services band answers it by showing everything, which is a better page than
/// a 500 for a URL a reader most likely did not type by hand. The cap is
/// applied here, at the edge, so no unbounded needle reaches the matcher — see
/// [`crate::services_search::MAX_QUERY_LEN`].
#[cfg(feature = "server")]
pub(crate) async fn search_query() -> String {
    dioxus_fullstack_core::FullstackContext::extract::<axum::extract::Query<MarketingQuery>, _>()
        .await
        .map(|axum::extract::Query(query)| crate::services_search::clamp_query(&query.q))
        .unwrap_or_default()
}

/// A marketing page's route entry.
#[component]
pub fn MarketingPageEntry() -> Element {
    crate::loaded_page(marketing_page_view, |view| {
        rsx! {
            MarketingPage {
                chrome: view.chrome,
                content: view.content,
                lead_capture: view.lead_capture,
                query: view.query,
                path: view.path,
            }
        }
    })
}

/// The chrome both page components wrap their bands in.
///
/// Taken as rendered `Element`s for the same reason [`PublicShell`] does: the
/// brand is resolved server-side, and the shell never branches on it.
#[component]
fn MarketingShell(
    chrome: PublicChrome,
    title: String,
    description: String,
    /// The page's YAML `og_description`, previewed in place of `description`.
    #[props(default)]
    og_description: Option<String>,
    /// The request path the router publishes this page at, for `og:url` and
    /// the canonical link. Empty in direct constructions (tests), which then
    /// publish no canonical URL.
    #[props(default)]
    path: String,
    /// Hoist the firm's component layer (`brand-firm.css`) alongside this
    /// page's own rules. The practice skin is written against that layer's
    /// vocabulary — the card, the glow, the eyebrow — so a page wearing it
    /// needs the sheet that defines them. Marketing-skin pages do not.
    firm_components: bool,
    /// Hoist the shared recurring-commitment treatment after the page-specific
    /// layers. Practice pages use the same hero and benefit-row vocabulary.
    commitment_components: bool,
    /// Hoist the home page's sheet (`home.css`). A page carrying a downloads
    /// band reuses that sheet's `.home-practice` box wholesale, and this is the
    /// only place in the render tree that can put it in the document head:
    /// `document::Stylesheet` is collected by the head collector rather than
    /// emitted as body markup, so it has to be named by the component that owns
    /// the page and not by the band deep inside it.
    home_components: bool,
    children: Element,
) -> Element {
    let header = rsx! {
        PublicHeader { chrome: chrome.clone() }
    };
    let footer = rsx! {
        PublicFooter { chrome: chrome.clone() }
    };
    rsx! {
        document::Title { "{title}" }
        document::Meta { name: "description", content: "{description}" }
        SocialMeta {
            title: title.clone(),
            description: description.clone(),
            og_description,
            site_name: chrome.brand_name.clone(),
            image: chrome.social_image.clone(),
            url: crate::components::canonical_url(&chrome.canonical_origin, &path),
        }
        // The palette comes from the shared token layer `PublicShell` hoists.
        // A practice-skin page also needs the firm's component layer, whose
        // card, glow, and eyebrow the skin styles against; it is hoisted first
        // so this page's own rules order after it.
        if firm_components {
            document::Stylesheet { href: crate::brand_style::BRAND_STYLESHEET_HREF }
        }
        document::Stylesheet { href: MARKETING_STYLESHEET_HREF }
        if commitment_components {
            document::Stylesheet { href: crate::components::COMMITMENT_STYLESHEET_HREF }
        }
        // After the marketing layer, because the download boxes take their
        // whole treatment from `home.css` and this page's own rules only
        // position them.
        if home_components {
            document::Stylesheet { href: crate::home::HOME_STYLESHEET_HREF }
        }
        PublicShell { header, footer, {children} }
    }
}

/// One marketing page. Prop-driven, so it server-renders and unit-tests
/// without a server future.
#[component]
pub fn MarketingPage(
    chrome: PublicChrome,
    content: PageContent,
    lead_capture: LeadCaptureContext,
    query: String,
    /// The request path the router publishes this page at, for `og:url` and
    /// the canonical link. Empty in direct constructions (tests), which then
    /// publish no canonical URL.
    #[props(default)]
    path: String,
    /// The brand's voice line when this page is a brand's home: the hero
    /// leads with a click-to-call action unless its own call to action
    /// already dials. Empty on every other marketing page.
    #[props(default)]
    hero_phone: String,
) -> Element {
    // Neon Law's home leads with the source repository instead of the phone.
    let hero_stars = chrome.star_repo && !hero_phone.is_empty();
    let hero_calls = !hero_stars
        && !hero_phone.is_empty()
        && !content
            .hero_cta
            .as_ref()
            .is_some_and(|cta| cta.href.starts_with("tel:"));
    let hero_tel = crate::components::site_footer::tel_href(&hero_phone);
    let hero_day_rate = content.bands.iter().find_map(|band| match band {
        Band::Cards {
            items,
            pricing_style: true,
            ..
        } => items.first().and_then(|card| card.day_rate.clone()),
        _ => None,
    });
    rsx! {
        MarketingShell {
            chrome: chrome.clone(),
            title: content.head_title.clone(),
            description: content.meta_description.clone(),
            og_description: content.og_description.clone(),
            path: path.clone(),
            firm_components: !matches!(content.skin, PageSkin::Marketing) || content.hero_mark.is_some(),
            commitment_components: !matches!(content.skin, PageSkin::Marketing),
            home_components: content.bands.iter().any(Band::is_downloads),
            div { class: "fm-page{content.skin.modifier()}",
                section { class: "fm-hero fm-hero--page commitment-hero",
                    // The practice skin leads with the eyebrow and sets the
                    // tagline as the `<h1>`, the way `/disputes` does: on a
                    // practice page the statement is the headline and the
                    // practice name is the label above it. The marketing skin
                    // keeps the title as the headline.
                    if !matches!(content.skin, PageSkin::Marketing) {
                        div { class: "firm-glow fm-hero__glow", "aria-hidden": "true" }
                        div { class: "fm-hero__inner commitment-hero__statement",
                            if let Some(mark) = content.hero_mark {
                                PracticeMarkGlyph {
                                    mark,
                                    class: "fm-hero__mark commitment-hero__mark".to_string(),
                                }
                            }
                            if content.skin != PageSkin::Home && !content.title.is_empty() {
                                p { class: "firm-eyebrow", "{content.title}" }
                            }
                            h1 { class: "fm-hero__title commitment-hero__heading",
                                if content.hero_lines.is_empty() {
                                    "{content.tagline}"
                                } else {
                                    for line in content.hero_lines.iter() {
                                        span { class: "fm-hero__line",
                                            for word in line.iter() {
                                                // No trailing space: the word gap
                                                // is a margin in the stylesheet.
                                                // Each word is its own
                                                // inline-block, which collapses
                                                // the whitespace at its own end,
                                                // so a space here would render as
                                                // nothing and run the words
                                                // together.
                                                span {
                                                    class: if word.accent { "fm-word fm-word--accent" } else { "fm-word" },
                                                    "{word.text}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                            if !content.hero_lead_runs.is_empty() {
                                div { class: "fm-hero__lead commitment-hero__lead",
                                    Prose { runs: content.hero_lead_runs.clone() }
                                }
                            } else if !content.hero_lead.is_empty() {
                                p { class: "fm-hero__lead commitment-hero__lead", "{content.hero_lead}" }
                            }
                            if hero_calls {
                                a { class: "nav-btn nav-btn--primary fm-hero__cta home-call", href: "{hero_tel}", "Call {hero_phone}" }
                            } else if hero_stars {
                                crate::components::StarRepoButton {
                                    class: "nav-btn nav-btn--primary fm-hero__cta".to_string(),
                                    stars: chrome.github_stars,
                                }
                            }
                            if let Some(cta) = content.hero_cta.as_ref() {
                                a {
                                    class: if hero_calls || hero_stars {
                                        "nav-btn nav-btn--secondary fm-hero__cta commitment-hero__cta"
                                    } else {
                                        "nav-btn nav-btn--primary fm-hero__cta commitment-hero__cta"
                                    },
                                    href: "{cta.href}",
                                    "{cta.label}"
                                }
                            }
                        }
                        if let Some(badge) = hero_day_rate {
                            div { class: "commitment-hero__rate",
                                BillMarkGlyph {
                                    src: badge.image_src.clone(),
                                    class: "commitment-hero__rate-mark".to_string(),
                                }
                                p { class: "commitment-hero__rate-caption", "${badge.amount} a day" }
                            }
                        }
                    } else {
                        div { class: "fm-hero__inner",
                            if let Some(mark) = content.hero_mark {
                                PracticeMarkGlyph {
                                    mark,
                                    class: "fm-hero__mark".to_string(),
                                }
                            }
                            h1 { class: "fm-hero__title", "{content.title}" }
                            p { class: "fm-hero__tagline", "{content.tagline}" }
                            if !content.hero_lead.is_empty() {
                                p { class: "fm-hero__lead", "{content.hero_lead}" }
                            }
                            if hero_calls {
                                a { class: "nav-btn nav-btn--primary fm-hero__cta home-call", href: "{hero_tel}", "Call {hero_phone}" }
                            } else if hero_stars {
                                crate::components::StarRepoButton {
                                    class: "nav-btn nav-btn--primary fm-hero__cta".to_string(),
                                    stars: chrome.github_stars,
                                }
                            }
                            if let Some(cta) = content.hero_cta.as_ref() {
                                a {
                                    class: if hero_calls || hero_stars {
                                        "nav-btn nav-btn--secondary fm-hero__cta"
                                    } else {
                                        "nav-btn nav-btn--primary fm-hero__cta"
                                    },
                                    href: "{cta.href}",
                                    "{cta.label}"
                                }
                            }
                        }
                    }
                    if let Some(artwork) = &content.hero_artwork {
                        img { class: "fm-hero__artwork", src: "{artwork}", alt: "" }
                    }
                }
                Bands {
                    items: content.bands.clone(),
                    query,
                    signed_in: chrome.utility.iter().any(|link| link.href == "/auth/logout"),
                    lead_copy: content.lead_capture.clone(),
                    lead_context: lead_capture.clone(),
                }
            }
        }
    }
}

/// Render a page's bands in order.
#[component]
pub(crate) fn Bands(
    items: Vec<Band>,
    #[props(default)] signed_in: bool,
    #[props(default)] notation_mark: bool,
    #[props(default)] query: String,
    #[props(default)] lead_copy: LeadCaptureCopy,
    #[props(default)] lead_context: LeadCaptureContext,
) -> Element {
    rsx! {
        for band in items.iter() {
            match band {
                Band::Photos(items) => rsx! {
                    div { class: "fm-photos",
                        for photo in items.iter() {
                            figure {
                                img { src: "{photo.src}", alt: "{photo.alt}" }
                                if items.len() > 1 {
                                    figcaption { "{photo.alt}" }
                                }
                            }
                        }
                    }
                },
                Band::Statement { heading, lead, body } => rsx! {
                    section { class: "fm-band fm-band--statement",
                        div { class: "fm-band__inner",
                            h2 { class: "fm-visually-hidden", "{heading}" }
                            if !lead.is_empty() {
                                p { class: "fm-statement__lead", "{lead}" }
                            }
                            div { class: "fm-statement__body",
                                for paragraph in body.iter() {
                                    Prose { runs: paragraph.clone() }
                                }
                            }
                        }
                    }
                },
                Band::Cards { anchor, overline, heading, description, items, pricing_style } => rsx! {
                    section { class: "fm-band fm-band--cards", id: "{anchor}",
                        div { class: "fm-band__inner",
                            BandHeading {
                                overline: overline.clone(),
                                heading: heading.clone(),
                                description: description.clone(),
                            }
                            if *pricing_style {
                                {
                                    let cards: Vec<PricingCard> = items
                                        .iter()
                                        .map(|card| PricingCard {
                                            title: card.title.clone(),
                                            price: card.chips.first().cloned().unwrap_or_default(),
                                            cadence: card.cadence.clone(),
                                            blurb: card
                                                .body
                                                .iter()
                                                .flat_map(|p| p.iter().map(|r| r.text.clone()))
                                                .collect::<Vec<_>>()
                                                .join(" "),
                                            features: card.features.clone(),
                                            cta_label: card.href_label.clone().unwrap_or_default(),
                                            cta_href: card.href.clone().unwrap_or_default(),
                                            featured_label: None,
                                            day_rate: card.day_rate.clone(),
                                        })
                                        .collect();
                                    rsx! {
                                        PricingSection {
                                            cols_lg: u8::try_from(cards.len()).unwrap_or(4),
                                            cards,
                                        }
                                    }
                                }
                            } else {
                                ul { class: "fm-cards commitment-benefit-grid",
                                    for card in items.iter() {
                                        li { class: "fm-card commitment-benefit-card",
                                            if let Some(logo) = &card.logo_href {
                                                img { class: "fm-card__logo", src: logo.clone(), alt: "", loading: "lazy", width: "96", height: "72" }
                                            }
                                            h3 { class: "fm-card__title", "{card.title}" }
                                            if !card.chips.is_empty() {
                                                ul { class: "fm-chips",
                                                    for chip in card.chips.iter() {
                                                        li { class: "fm-chip", "{chip}" }
                                                    }
                                                }
                                            }
                                            div { class: "fm-card__body",
                                                for paragraph in card.body.iter() {
                                                    Prose { runs: paragraph.clone() }
                                                }
                                            }
                                            if let (Some(href), Some(label)) =
                                                (card.href.as_ref(), card.href_label.as_ref())
                                            {
                                                if is_external_href(href) {
                                                    ExternalLink {
                                                        href: href.clone(),
                                                        class: "fm-card__link".to_string(),
                                                        "{label}"
                                                    }
                                                } else {
                                                    a { class: "fm-card__link", href: "{href}", "{label}" }
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                Band::Stats { anchor, overline, heading, description, items } => {
                    if items.is_empty() {
                        rsx! {}
                    } else {
                        rsx! {
                            section { class: "fm-band fm-band--stats", id: "{anchor}",
                                div { class: "fm-band__inner",
                                    BandHeading {
                                        overline: overline.clone(),
                                        heading: heading.clone(),
                                        description: description.clone(),
                                    }
                                    StatGrid { items: items.clone() }
                                }
                            }
                        }
                    }
                },
                Band::Testimonials { anchor, overline, heading, description, items } => {
                    if items.is_empty() {
                        rsx! {}
                    } else {
                        let cards: Vec<TestimonialCard> = items
                            .iter()
                            .map(|entry| TestimonialCard {
                                quote: entry.body.clone(),
                                attribution: entry.author.clone(),
                                detail: Some(entry.when.clone()),
                                profile_image_url: None,
                                product_label: None,
                            })
                            .collect();
                        rsx! {
                            section { class: "fm-band fm-band--testimonials", id: "{anchor}",
                                div { class: "fm-band__inner",
                                    if !overline.is_empty() {
                                        p { class: "fm-overline", "{overline}" }
                                    }
                                    TestimonialSection {
                                        heading: heading.clone(),
                                        lead: description.clone().unwrap_or_default(),
                                        cards,
                                    }
                                }
                            }
                        }
                    }
                },
                Band::Services(services) => rsx! {
                    ServicesSearch {
                        band: (**services).clone(),
                        query: query.clone(),
                    }
                },
                Band::Video { anchor, overline, heading, description, label, src } => rsx! {
                    section { class: "fm-band fm-band--video", id: "{anchor}",
                        div { class: "fm-band__inner",
                            BandHeading {
                                overline: overline.clone(),
                                heading: heading.clone(),
                                description: description.clone(),
                            }
                            video { class: "fm-video", controls: true, preload: "metadata", playsinline: true,
                                "aria-label": "{label}",
                                source { src: "{src}", r#type: "video/mp4" }
                                a { href: "{src}", "{label}" }
                            }
                        }
                    }
                },
                Band::Steps { anchor, overline, heading, description, items, on_ramp, tabs } => {
                    let has_graph = items.iter().any(|step| !step.after.is_empty());
                    // The graph is the band's widest element: when it renders,
                    // the band opts into the shell's widened column. The list
                    // below stays the accessible reading either way.
                    let wide = has_graph;
                    rsx! {
                        section {
                            class: if wide { "fm-band fm-band--steps fm-band--steps--wide" } else { "fm-band fm-band--steps" },
                            id: "{anchor}",
                            div { class: "fm-band__inner",
                                BandHeading {
                                    overline: overline.clone(),
                                    heading: heading.clone(),
                                    description: description.clone(),
                                }
                                if let Some(ramp) = on_ramp.as_ref() {
                                    aside { class: "fm-onramp",
                                        h3 { class: "fm-onramp__title", "{ramp.title}" }
                                        div { class: "fm-onramp__lead",
                                            for paragraph in ramp.lead.iter() {
                                                Prose { runs: paragraph.clone() }
                                            }
                                        }
                                        ul { class: "fm-onramp__entries",
                                            for entry in ramp.entries.iter() {
                                                li { class: "fm-onramp__entry",
                                                    a { href: "{entry.href}", "{entry.label}" }
                                                }
                                            }
                                        }
                                        p { class: "fm-onramp__safety", "{ramp.safety}" }
                                    }
                                }
                                if !tabs.is_empty() {
                                    StepTabs { anchor: anchor.clone(), label: heading.clone(), tabs: tabs.clone() }
                                } else if has_graph {
                                    div { class: "fm-stages", "aria-live": "polite",
                                        div { class: "fm-stages__graph",
                                            p { class: "fm-stages__hint", "Select a stage to see its price and what it covers." }
                                            StageGraph {
                                                id_prefix: anchor.clone(),
                                                nodes: items
                                                    .iter()
                                                    .filter_map(|step| {
                                                        step.id.as_ref().map(|id| StageNode {
                                                            id: id.clone(),
                                                            title: step.title.clone(),
                                                            price: step.price.clone(),
                                                            cadence: step.cadence.clone(),
                                                            after: step.after.clone(),
                                                        })
                                                    })
                                                    .collect::<Vec<_>>(),
                                            }
                                            ul { class: "fm-stages__chips fm-stages__chips--stages",
                                                for (index, step) in items.iter().enumerate().filter(|(_, step)| step.id.is_some()) {
                                                    li {
                                                        a {
                                                            class: "fm-chip",
                                                            href: "#{card_id(anchor, items, index)}",
                                                            "{step.title}"
                                                            if let Some(price) = step.price.as_ref() {
                                                                " · "
                                                                b { "{price}" }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        div { class: "fm-stages__cards",
                                            for (index, step) in items.iter().enumerate() {
                                                article {
                                                    class: "fm-stage-card",
                                                    id: "{card_id(anchor, items, index)}",
                                                    tabindex: "-1",
                                                    div { class: "fm-stage-card__bar",
                                                        a {
                                                            class: "fm-stage-card__close",
                                                            href: "#{anchor}",
                                                            "aria-label": "Close",
                                                            "×"
                                                        }
                                                    }
                                                    h3 { class: "fm-stage-card__title", "{step.title}" }
                                                    if let Some(price) = step.price.as_ref() {
                                                        p { class: "fm-stage-card__price",
                                                            span { class: "fm-stage-card__amount", "{price}" }
                                                            if let Some(cadence) = step.cadence.as_ref() {
                                                                " "
                                                                span { class: "fm-stage-card__cadence", "{cadence}" }
                                                            }
                                                        }
                                                    }
                                                    div { class: "fm-stage-card__body",
                                                        for paragraph in step.body.iter() {
                                                            Prose { runs: paragraph.clone() }
                                                        }
                                                    }
                                                    if !step.details.is_empty() {
                                                        ul { class: "fm-stage-card__details",
                                                            for detail in step.details.iter() {
                                                                li { "{detail}" }
                                                            }
                                                        }
                                                    }
                                                    if let Some(nexts) = step.id.as_deref().map(|id| next_stages(items, id)).filter(|nexts| !nexts.is_empty()) {
                                                        h4 { class: "fm-stage-card__next-title", "What can come next" }
                                                        div { class: "fm-stage-card__next",
                                                            for next in nexts {
                                                                a {
                                                                    href: "#{card_id(anchor, items, next)}",
                                                                    "{items[next].title}"
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        if items.iter().any(|step| step.id.is_none()) {
                                            div { class: "fm-stages__extras",
                                                h3 { class: "fm-stages__extras-title", "Added when your case needs them" }
                                                ul { class: "fm-stages__chips",
                                                    for (index, step) in items.iter().enumerate().filter(|(_, step)| step.id.is_none()) {
                                                        li {
                                                            a {
                                                                class: "fm-chip",
                                                                href: "#{card_id(anchor, items, index)}",
                                                                "{step.title}"
                                                                if let Some(price) = step.price.as_ref() {
                                                                    " · "
                                                                    b { "{price}" }
                                                                }
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                    }
                                } else {
                                    StepList { items: items.clone() }
                                }
                            }
                        }
                    }
                },
                Band::ProjectNetwork {
                    anchor,
                    overline,
                    heading,
                    description,
                    center_eyebrow,
                    center_heading,
                    center_detail,
                    left_lane_label,
                    right_lane_label,
                    left,
                    right,
                    mcp_tools,
                    agentic_coding_tools,
                    saas_tools,
                } => rsx! {
                    section { class: "fm-band fm-band--project-network", id: "{anchor}",
                        div { class: "fm-band__inner",
                            BandHeading {
                                overline: overline.clone(),
                                heading: heading.clone(),
                                description: description.clone(),
                            }
                            figure { class: "fm-project-network",
                                div { class: "fm-project-network__map",
                                    ul { class: "fm-project-network__lane fm-project-network__lane--left",
                                        "aria-label": "{left_lane_label}",
                                        for node in left.iter() {
                                            li { class: "fm-project-network__node fm-project-network__node--left",
                                                h3 { "{node.label}" }
                                                p { "{node.detail}" }
                                            }
                                        }
                                    }
                                    div { class: "fm-project-network__core",
                                        img {
                                            class: "fm-project-network__wheel",
                                            src: if notation_mark { "/public/notation-pen.svg" } else { "/public/navigator-wheel.svg" },
                                            alt: if notation_mark { "Notation pen" } else { "Neon Law Navigator wheel" },
                                        }
                                        p { class: "fm-project-network__eyebrow", "{center_eyebrow}" }
                                        h3 { "{center_heading}" }
                                        if !center_detail.is_empty() {
                                            p { "{center_detail}" }
                                        }
                                    }
                                    ul { class: "fm-project-network__lane fm-project-network__lane--right",
                                        "aria-label": "{right_lane_label}",
                                        for node in right.iter() {
                                            li { class: "fm-project-network__node fm-project-network__node--right",
                                                h3 { "{node.label}" }
                                                p { "{node.detail}" }
                                            }
                                        }
                                    }
                                }
                                if !mcp_tools.is_empty() || !agentic_coding_tools.is_empty() || !saas_tools.is_empty() {
                                    div { class: "fm-project-network__tool-panels",
                                    if !mcp_tools.is_empty() {
                                        div { class: "fm-project-network__external",
                                        p { class: "fm-project-network__external-label", "MCPs" }
                                        ul { class: "fm-project-network__tools", "aria-label": "MCPs",
                                            for tool in mcp_tools.iter() {
                                                li { class: "fm-project-network__tool", "{tool}" }
                                            }
                                        }
                                    }
                                    }
                                    if !agentic_coding_tools.is_empty() {
                                        div { class: "fm-project-network__external",
                                        p { class: "fm-project-network__external-label", "Models" }
                                        ul { class: "fm-project-network__tools", "aria-label": "Models",
                                            for tool in agentic_coding_tools.iter() {
                                                li { class: "fm-project-network__tool", "{tool}" }
                                            }
                                        }
                                    }
                                    }
                                    if !saas_tools.is_empty() {
                                        div { class: "fm-project-network__external fm-project-network__external--saas",
                                        p { class: "fm-project-network__external-label", "SaaS" }
                                        ul { class: "fm-project-network__tools", "aria-label": "SaaS tools",
                                            for tool in saas_tools.iter() {
                                                li { class: "fm-project-network__tool", "{tool}" }
                                            }
                                        }
                                    }
                                    }
                                }
                                }
                            }
                        }
                    }
                },
                Band::Downloads {
                    anchor,
                    overline,
                    heading,
                    description,
                    version,
                    archive_href,
                    archive_label,
                    items,
                    package,
                } => rsx! {
                    section { class: "fm-band fm-band--downloads", id: "{anchor}",
                        div { class: "fm-band__inner",
                            BandHeading {
                                overline: overline.clone(),
                                heading: heading.clone(),
                                description: description.clone(),
                            }
                            p { class: "fm-downloads__version",
                                "Version "
                                // The version is the one string on this band a
                                // reader might retype into an issue or a shell,
                                // so it is set as code rather than as prose.
                                code { class: "fm-downloads__tag", "{version}" }
                                " · "
                                a { href: "{archive_href}", "{archive_label}" }
                            }
                            // `home-practices__grid` is the home page's own
                            // grid, reused rather than reproduced: it carries
                            // the explicit columns AND the clipping
                            // context the hover wash needs, and its child
                            // selector is what arms `.home-practice`. A private
                            // copy under a download-flavoured name would be the
                            // same rules with a second place to forget.
                            div { class: "home-practices__grid fm-downloads__grid",
                                for item in items.iter() {
                                    a {
                                        key: "{item.platform}",
                                        class: "neon-card home-practice fm-download",
                                        href: "{item.href}",
                                        "data-download-platform": "{item.platform}",
                                        // The accessible name, written out.
                                        //
                                        // The home page labels its boxes by
                                        // their heading alone, because each one
                                        // carries a full sentence a reader does
                                        // not need read out to know where the
                                        // link goes. A download is the opposite
                                        // case: "Linux" does not say what
                                        // arrives, and the visible detail is
                                        // punctuation-separated fragments that
                                        // announce badly. So the name is a
                                        // sentence, and it names the release —
                                        // which the boxes themselves never
                                        // repeat, and which is the one fact a
                                        // reader wants confirmed before they
                                        // download anything.
                                        "aria-label": "Download Neon Law Navigator {version} for {item.label} — {item.detail}",
                                        // The archive is a file, not a page.
                                        // Without this a browser that can
                                        // preview the type navigates instead of
                                        // saving, and the reader loses the page.
                                        download: "{item.filename}",
                                        PlatformMarkGlyph {
                                            mark: item.mark,
                                            class: "home-practice__mark".to_string(),
                                        }
                                        h3 { class: "home-practice__heading", "{item.label}" }
                                        p { class: "home-practice__body", "{item.detail}" }
                                        // The filename, so what lands in the
                                        // downloads folder matches the box that
                                        // was clicked.
                                        p { class: "fm-download__file", "{item.filename}" }
                                    }
                                }
                            }
                            if let Some(package) = package.as_ref() {
                                div { class: "fm-package",
                                    h3 { class: "fm-package__heading", "{package.heading}" }
                                    div { class: "fm-package__body",
                                        for paragraph in package.body.iter() {
                                            Prose { runs: paragraph.clone() }
                                        }
                                    }
                                    if !package.commands.is_empty() {
                                        PlainCodeBlock {
                                            code: package.commands.join("\n"),
                                            class: "fm-package__command".to_string(),
                                        }
                                    }
                                }
                            }
                        }
                    }
                },
                Band::Cta { heading, body, body_runs, email, action } => rsx! {
                    section { class: "fm-band fm-band--cta",
                        div { class: "fm-band__inner",
                            h2 { class: "fm-cta__heading", "{heading}" }
                            if !body_runs.is_empty() {
                                Prose { runs: body_runs.clone(), class: "fm-cta__body".to_string() }
                            } else if let Some(body) = body.as_ref() {
                                p { class: "fm-cta__body", "{body}" }
                            }
                            if let Some(action) = action {
                                a {
                                    class: "nav-btn nav-btn--primary fm-cta__action",
                                    href: "{action.href}",
                                    "{action.label}"
                                }
                            } else {
                                ContactAddress { email: email.clone() }
                                LeadCaptureForm {
                                    copy: lead_copy.clone(),
                                    context: lead_context.clone(),
                                }
                            }
                        }
                    }
                },
            }
        }
    }
}

/// A band's overline, heading, and optional standfirst.
#[component]
pub(crate) fn BandHeading(
    overline: String,
    heading: String,
    description: Option<String>,
) -> Element {
    rsx! {
        div { class: "fm-band__heading",
            if !overline.is_empty() {
                p { class: "fm-overline", "{overline}" }
            }
            h2 { class: "fm-band__title", "{heading}" }
            if let Some(description) = description.as_ref() {
                p { class: "fm-band__description", "{description}" }
            }
        }
    }
}

/// A plain numbered walk. A band with any priced step renders as a path of
/// stages, each carrying its price tag.
#[component]
fn StepList(items: Vec<Step>) -> Element {
    rsx! {
        ol {
            class: if items.iter().any(|step| step.price.is_some()) {
                "fm-steps fm-steps--path"
            } else {
                "fm-steps"
            },
            for step in items.iter() {
                li {
                    class: "fm-step",
                    h3 { class: "fm-step__title", "{step.title}" }
                    if let Some(price) = step.price.as_ref() {
                        p { class: "fm-step__price",
                            span { class: "fm-step__amount", "{price}" }
                            if let Some(cadence) = step.cadence.as_ref() {
                                " "
                                span { class: "fm-step__cadence", "{cadence}" }
                            }
                        }
                    }
                    div { class: "fm-step__body",
                        for paragraph in step.body.iter() {
                            Prose { runs: paragraph.clone() }
                        }
                    }
                    if let Some(image) = step.image.as_ref() {
                        figure { class: "fm-step__figure",
                            img {
                                src: "{image.src}",
                                alt: "{image.alt}",
                                loading: "lazy",
                                width: "1440",
                                height: "920",
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Step lists behind a toggle. Radio inputs carry the choice, so it works
/// without script and with the arrow keys; `marketing-page.css` shows the
/// panel whose input is checked.
#[component]
fn StepTabs(anchor: String, label: String, tabs: Vec<StepsTab>) -> Element {
    rsx! {
        div { class: "fm-tabs",
            div { class: "fm-tabs__toggle", role: "radiogroup", "aria-label": "{label}",
                for (index, tab) in tabs.iter().enumerate() {
                    input {
                        class: "nav-radio__input fm-tabs__input",
                        r#type: "radio",
                        name: "{anchor}-tab",
                        id: "{anchor}-tab-{index}",
                        checked: index == 0,
                    }
                    label { class: "fm-tabs__button", r#for: "{anchor}-tab-{index}", "{tab.label}" }
                }
            }
            for tab in tabs.iter() {
                div { class: "fm-tabs__panel",
                    StepList { items: tab.items.clone() }
                }
            }
        }
    }
}

/// One paragraph of runs.
///
/// A linked run renders as a **classless** `<a>`, and that is load-bearing
/// rather than incidental. `theme.css` gives every inline prose link its
/// non-colour cue through `.nav-theme :is(p, li) > a:not([class])` — keyed on
/// the absence of a class precisely so no new prose page has to be remembered
/// into an allow-list. A class here, even a decorative one, opts these links
/// out of that rule and leaves them distinguishable by colour alone, which is
/// the `link-in-text-block` violation axe reports.
///
/// Classes such as `fm-card__link` belong on controls with their own visual
/// affordance. A run inside a sentence is prose.
#[component]
pub(crate) fn Prose(runs: Paragraph, #[props(default)] class: Option<String>) -> Element {
    rsx! {
        p { class: class,
            for run in runs.iter() {
                if let Some(href) = run.href.as_ref() {
                    if is_external_href(href) {
                        ExternalLink { href: href.clone(), "{run.text}" }
                    } else {
                        a { href: "{href}", "{run.text}" }
                    }
                } else if run.emphasis {
                    strong { "{run.text}" }
                } else if run.code {
                    code { "{run.text}" }
                } else {
                    "{run.text}"
                }
            }
        }
    }
}

/// The published address beside the lead form, available for copying.
#[component]
fn ContactAddress(email: String) -> Element {
    rsx! {
        p { class: "fm-action",
            span { class: "fm-action__address", "{email}" }
        }
    }
}

/// The element id of a steps band's card for `items[index]`: the stage's id
/// when it has one, otherwise its position among the band's add-ons.
fn card_id(anchor: &str, items: &[Step], index: usize) -> String {
    match items[index].id.as_ref() {
        Some(id) => format!("{anchor}-{id}"),
        None => format!("{anchor}-extra-{index}"),
    }
}

/// The positions of the steps that name `id` in their `after`: the stages
/// that can come next, plus any add-on attached to it.
fn next_stages(items: &[Step], id: &str) -> Vec<usize> {
    (0..items.len())
        .filter(|&i| items[i].after.iter().any(|from| from == id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chrome() -> PublicChrome {
        PublicChrome {
            brand_name: "Neon Law".to_string(),
            disclaimer: "Attorney advertisement.".to_string(),
            home_href: "/".to_string(),
            logo_href: "/public/logo.svg".to_string(),
            social_image: "https://example.test/og.png".to_string(),
            ..PublicChrome::default()
        }
    }

    fn render(app: fn() -> Element) -> String {
        let mut dom = VirtualDom::new(app);
        dom.rebuild_in_place();
        dioxus_ssr::render(&dom)
    }

    /// A downloads band with all three boxes and the package route.
    fn sample_downloads() -> Band {
        Band::Downloads {
            anchor: "download".to_string(),
            overline: "Download".to_string(),
            heading: "Run Navigator yourself".to_string(),
            description: Some("Pick your platform.".to_string()),
            version: "26.8.20".to_string(),
            archive_href: "https://github.com/neon-law/navigator/releases".to_string(),
            archive_label: "every release".to_string(),
            items: crate::cli_release::PLATFORMS
                .iter()
                .map(|platform| Download {
                    platform: platform.slug.to_string(),
                    label: platform.label.to_string(),
                    detail: platform.detail.to_string(),
                    filename: crate::cli_release::asset_filename("26.8.20", platform),
                    href: crate::cli_release::asset_href("26.8.20", platform),
                    mark: platform.mark,
                })
                .collect(),
            package: Some(PackageInstall {
                heading: "Install with Homebrew".to_string(),
                body: vec![vec![Run::plain("On a Mac this is the route we recommend.")]],
                commands: crate::cli_release::HOMEBREW_COMMANDS
                    .map(str::to_string)
                    .to_vec(),
            }),
        }
    }

    fn downloads_html() -> String {
        fn app() -> Element {
            rsx! {
                Bands { items: vec![sample_downloads()] }
            }
        }
        render(app)
    }

    /// Each box is one anchor at the version's real GitHub Release asset, in
    /// the order the page lays them out: macOS, then Linux.
    ///
    /// The whole box being the anchor is what makes the hover wash mean
    /// something — `home.css` arms `.home-practice` on `a:hover`, so a box with
    /// a link *inside* it would light up nowhere.
    #[test]
    fn each_box_is_one_anchor_at_the_release_asset_for_its_platform() {
        let out = downloads_html();
        let positions: Vec<usize> = ["macos", "linux"]
            .iter()
            .map(|slug| {
                let href = format!(
                    "https://github.com/neon-law/navigator/releases/download/26.8.20/\
                     navigator-26.8.20-{slug}."
                )
                .replace(char::is_whitespace, "");
                crate::test_text::position(&out, &href)
            })
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "macOS, then Linux: {out}"
        );
        assert_eq!(
            out.matches(r#"class="neon-card home-practice fm-download""#)
                .count(),
            2,
            "two boxes, each one anchor: {out}"
        );
    }

    /// The boxes wear the home page's own classes.
    ///
    /// `home.css` puts the border, the lift, and the radial wash that swells
    /// across the whole box on `.home-practice`, and arms them through
    /// `.home-practices__grid > .home-practice` — the grid class is what
    /// establishes the clipping context, so a box outside that grid keeps the
    /// colours and loses the illumination. Both class names are therefore
    /// load-bearing rather than cosmetic, and a well-meaning rename to
    /// `fm-download__grid` alone would silently flatten the hover.
    #[test]
    fn the_boxes_wear_the_home_pages_illuminated_card() {
        let out = downloads_html();
        assert!(
            out.contains(r#"class="home-practices__grid fm-downloads__grid""#),
            "the grid is the home page's, which arms the hover wash: {out}"
        );
        for class in [
            "home-practice__mark",
            "home-practice__heading",
            "home-practice__body",
        ] {
            assert!(out.contains(class), "{class} renders: {out}");
        }
    }

    /// Each box's accessible name is a sentence that names the release and the
    /// platform, so a screen-reader user hears what arrives before they choose.
    ///
    /// The visible detail is punctuation-separated fragments (`x86_64 · glibc ·
    /// tar.gz`), which is right for the eye and wrong for the ear — an explicit
    /// label is what keeps the two audiences from having to share one string.
    #[test]
    fn each_box_announces_the_release_and_the_platform_it_is_for() {
        let out = downloads_html();
        for label in ["macOS", "Linux"] {
            assert!(
                out.contains(&format!(
                    r#"aria-label="Download Neon Law Navigator 26.8.20 for {label} — "#
                )),
                "the {label} box names the release it hands over: {out}"
            );
        }
    }

    /// Every box carries `download` with the archive's filename, so the browser
    /// saves the file instead of navigating away from the page — and the
    /// filename is shown, so what lands in the downloads folder matches the box
    /// that was clicked.
    #[test]
    fn a_box_saves_the_archive_rather_than_navigating_to_it() {
        let out = downloads_html();
        for filename in [
            "navigator-26.8.20-macos.tar.gz",
            "navigator-26.8.20-linux.tar.gz",
        ] {
            assert!(
                out.contains(&format!(r#"download="{filename}""#)),
                "{filename} is saved, not opened: {out}"
            );
            assert!(
                out.contains(&format!(r#"class="fm-download__file">{filename}<"#)),
                "{filename} is shown on its box: {out}"
            );
        }
    }

    /// The version is printed once, above the boxes, and every href carries it.
    /// A page that named one release and linked another would be worse than one
    /// that named none.
    #[test]
    fn the_version_the_band_prints_is_the_version_every_href_carries() {
        let out = downloads_html();
        assert!(
            out.contains(r#"class="fm-downloads__tag">26.8.20<"#),
            "the version is set as the string it is: {out}"
        );
        assert_eq!(
            out.matches("/releases/download/26.8.20/").count(),
            2,
            "both hrefs name that release: {out}"
        );
    }

    #[test]
    fn homebrew_commands_share_one_code_block() {
        let out = downloads_html();
        assert_eq!(out.matches(r#"class="fm-package__command""#).count(), 1);
        assert_eq!(out.matches(r#"class="nav-code""#).count(), 1);
        assert!(
            out.contains(&crate::cli_release::HOMEBREW_COMMANDS.join("\n")),
            "the trust and install commands appear on consecutive lines: {out}"
        );
        assert!(
            !out.contains("brew upgrade "),
            "a second upgrade line would be a second spelling of the same formula: {out}"
        );
    }

    /// A page with no downloads band asks for no `home.css`, and one with a
    /// band asks for it.
    ///
    /// Asserted on the band data rather than on the rendered head: a
    /// `document::Stylesheet` is collected by the fullstack head collector and
    /// never appears in `dioxus_ssr::render` output. The covering assertion
    /// that the sheet actually reaches the document lives in
    /// `server/tests/firm_routes.rs`, against the real `/lawyers` route.
    #[test]
    fn only_a_page_with_downloads_asks_for_the_home_stylesheet() {
        assert!(sample_downloads().is_downloads());
        assert!(!Band::Statement {
            heading: "Our mission".to_string(),
            lead: "A shortage of hours.".to_string(),
            body: vec![],
        }
        .is_downloads());
        assert!(sample_page().bands.iter().all(|band| !band.is_downloads()));
    }

    /// A page exercising every band shape in the vocabulary, in order.
    fn sample_page() -> PageContent {
        PageContent {
            head_title: "Sample Practice — Neon Law".to_string(),
            meta_description: "The technology function, run by the firm.".to_string(),
            title: "Sample Practice".to_string(),
            hero_mark: None,
            tagline: "The technology function, run by the firm.".to_string(),
            skin: PageSkin::Marketing,
            lead_capture: LeadCaptureCopy {
                consent_sentence: "By sending this, you agree that Neon Law may email you about this inquiry. Sending it does not make you a client, and nothing on this page is legal advice. See our Privacy Policy.".to_string(),
                phone_helper: "Optional. Message frequency varies. Message and data rates may apply. Reply STOP to opt out or HELP for help. Our Privacy Policy and texting terms explain how we text and what we keep.".to_string(),
                sms_label: "Yes, Neon Law may send me text messages about this inquiry at this number, including automated texts. Texting is not a condition of hiring the firm.".to_string(),
                call_label: "Yes, Neon Law may call me at this number about this inquiry.".to_string(),
            },
            bands: vec![
                Band::Statement {
                    heading: "Our mission".to_string(),
                    lead: "Not a shortage of law. A shortage of hours.".to_string(),
                    body: vec![vec![
                        Run::plain("Routine matters should cost "),
                        Run::strong("very little to run"),
                    ]],
                },
                stats_band(),
                Band::Cards {
                    anchor: "what-we-do".to_string(),
                    overline: "The programs".to_string(),
                    heading: "What we do".to_string(),
                    description: None,
                    items: vec![Card {
                        title: "Company counsel".to_string(),
                        chips: vec!["Flat monthly fee".to_string()],
                        body: vec![vec![Run::plain("Cap table and employee agreements.")]],
                        href: Some("/business".to_string()),
                        href_label: Some("See the practice".to_string()),
                        cadence: None,
                        features: Vec::new(),
                        day_rate: None,
                        logo_href: None,
                    }],
                    pricing_style: false,
                },
                Band::Steps {
                    anchor: "how-it-works".to_string(),
                    overline: "The engagement".to_string(),
                    heading: "How it works".to_string(),
                    description: Some("From a first email to a signed retainer.".to_string()),
                    on_ramp: None,
                    tabs: Vec::new(),
                    items: vec![Step {
                        title: "You tell us about the matter".to_string(),
                        body: vec![vec![Run::plain("In your own words.")]],
                        image: None,
                        price: None,
                        cadence: None,
                        id: None,
                        after: Vec::new(),
                        details: Vec::new(),
                    }],
                },
                project_network_band(),
                testimonials_band(),
                Band::Cta {
                    heading: "Tell us about the matter.".to_string(),
                    body: None,
                    body_runs: Vec::new(),
                    email: "support@neonlaw.com".to_string(),
                    action: None,
                },
            ],
            ..PageContent::default()
        }
    }

    fn page_html() -> String {
        fn app() -> Element {
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content: sample_page(),
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        render(app)
    }

    #[test]
    fn closing_booking_action_replaces_the_inquiry_form() {
        fn app() -> Element {
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content: PageContent {
                        bands: vec![Band::Cta {
                            heading: "Start with a conversation".into(),
                            body: None,
                            body_runs: Vec::new(),
                            email: "public@example.com".into(),
                            action: Some(HeroCta {
                                href: views::brand::consultation_url().into(),
                                label: "Book Consultation".into(),
                            }),
                        }],
                        ..PageContent::default()
                    },
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(out.contains("fm-cta__action"));
        assert!(out.contains(views::brand::consultation_url()));
        assert!(!out.contains("public@example.com"));
        assert!(!out.contains("<form"));
    }

    #[test]
    fn a_page_bolds_the_runs_marked_for_emphasis() {
        let out = page_html();
        assert!(
            out.contains("<strong>very little to run</strong>"),
            "an emphasised run renders as <strong>: {out}"
        );
    }

    #[test]
    fn linked_runs_render_as_inline_anchors_and_empty_leads_are_skipped() {
        fn app() -> Element {
            rsx! {
                Bands {
                    items: vec![Band::Statement {
                        heading: "Business filings".to_string(),
                        lead: String::new(),
                        body: vec![vec![
                            Run::plain("Business filings included in our "),
                            Run::link("fractional GC", "/business"),
                            Run::plain(" projects."),
                        ]],
                    }],
                }
            }
        }
        let out = render(app);
        assert!(
            out.contains(r#"href="/business""#),
            "an inline link run renders as an anchor: {out}"
        );
        assert!(
            out.contains("fractional GC</a>"),
            "the anchor carries the run's text: {out}"
        );
        // The anchor must be classless, or `theme.css`'s
        // `.nav-theme :is(p, li) > a:not([class])` stops matching it and the
        // link loses its non-colour cue — axe's `link-in-text-block`, which is
        // how `/services` failed the public accessibility gate.
        assert!(
            !out.contains(r"<a class="),
            "an inline prose link must carry no class, or it opts out of the \
             WCAG 1.4.1 underline rule: {out}"
        );
        assert!(
            !out.contains(r#"class="fm-statement__lead""#),
            "an empty lead renders no paragraph: {out}"
        );
    }

    #[test]
    fn a_page_renders_every_band_in_order() {
        let out = page_html();
        let statement = out.find("shortage of hours").expect("statement band");
        let stats = out.find("Outcomes you can check").expect("stats band");
        let cards = out.find("What we do").expect("cards band");
        let steps = out.find("How it works").expect("steps band");
        let network = out.find("One Project").expect("connected Project band");
        let testimonials = out.find("What clients say").expect("testimonials band");
        let cta = out.find("Tell us about the matter.").expect("cta band");
        assert!(
            statement < stats
                && stats < cards
                && cards < steps
                && steps < network
                && network < testimonials
                && testimonials < cta,
            "bands render in the order the content lists them: {out}"
        );
    }

    /// The Project network band, extracted to keep `sample_page` a band list.
    fn project_network_band() -> Band {
        Band::ProjectNetwork {
            anchor: "connected-project".to_string(),
            overline: "The map".to_string(),
            heading: "One Project".to_string(),
            description: Some("The work, in one view.".to_string()),
            center_eyebrow: "The Project center".to_string(),
            center_heading: "Navigator".to_string(),
            center_detail: "Web API MCP CLI".to_string(),
            left_lane_label: "Project resources to the left of Navigator".to_string(),
            right_lane_label: "Project resources to the right of Navigator".to_string(),
            left: vec![ProjectNetworkNode {
                label: "Internal Slack".to_string(),
                detail: "Firm conversation.".to_string(),
            }],
            right: vec![ProjectNetworkNode {
                label: "Client portal".to_string(),
                detail: "Client experience.".to_string(),
            }],
            mcp_tools: vec![
                "Court Listener".to_string(),
                "Descrybe".to_string(),
                "Exa".to_string(),
                "Midpage".to_string(),
            ],
            agentic_coding_tools: vec![
                "Gemini".to_string(),
                "Claude".to_string(),
                "ChatGPT".to_string(),
                "Grok".to_string(),
                "JEV".to_string(),
            ],
            saas_tools: vec![
                "Descript".to_string(),
                "DocuSign".to_string(),
                "Google Workspace".to_string(),
                "Highlight".to_string(),
                "Linear".to_string(),
                "Mercury".to_string(),
                "Stripe".to_string(),
            ],
        }
    }

    fn stats_band() -> Band {
        Band::Stats {
            anchor: "results".to_string(),
            overline: "The record".to_string(),
            heading: "Outcomes you can check".to_string(),
            description: Some("Every figure carries its qualifier.".to_string()),
            items: vec![
                StatEntry {
                    value: "99%".to_string(),
                    label: "of cases won".to_string(),
                    note: "for many qualifying due process matters".to_string(),
                },
                StatEntry {
                    value: "7 weeks".to_string(),
                    label: "average time to a filing".to_string(),
                    note: "across matters opened in the last year".to_string(),
                },
            ],
        }
    }

    fn testimonials_band() -> Band {
        Band::Testimonials {
            anchor: "clients".to_string(),
            overline: "Client words".to_string(),
            heading: "What clients say".to_string(),
            description: Some("In their own words.".to_string()),
            items: vec![
                TestimonialEntry {
                    author: "Aries Ram".to_string(),
                    when: "LLC formation".to_string(),
                    body: "They opened my matter in a day.".to_string(),
                },
                TestimonialEntry {
                    author: "Taurus Bull".to_string(),
                    when: "Due process filing".to_string(),
                    body: "They read the file before we met.".to_string(),
                },
            ],
        }
    }

    /// The empty bands, for the no-section convention: a heading over
    /// nothing must not render.
    fn empty_stats_band() -> Band {
        Band::Stats {
            anchor: "results".to_string(),
            overline: "The record".to_string(),
            heading: "Outcomes you can check".to_string(),
            description: None,
            items: Vec::new(),
        }
    }

    fn empty_testimonials_band() -> Band {
        Band::Testimonials {
            anchor: "clients".to_string(),
            overline: "Client words".to_string(),
            heading: "What clients say".to_string(),
            description: None,
            items: Vec::new(),
        }
    }

    /// A stat never renders without its qualifier: the value, the label, and
    /// the note are one claim, and the band carries all three.
    #[test]
    fn a_stats_band_renders_the_value_label_and_qualifier() {
        fn app() -> Element {
            rsx! { Bands { items: vec![stats_band()] } }
        }
        let out = render(app);
        assert!(out.contains(r#"class="fm-band fm-band--stats""#), "{out}");
        assert!(out.contains(r#"id="results""#), "the nav's anchor: {out}");
        assert!(
            out.contains(r#"<p class="nav-stat__value">99%</p>"#),
            "the figure: {out}"
        );
        assert!(out.contains("of cases won"), "the label: {out}");
        assert!(
            out.contains("for many qualifying due process matters"),
            "the qualifier renders with the stat: {out}"
        );
        assert_eq!(
            out.matches(r#"class="nav-stat""#).count(),
            2,
            "one card per entry: {out}"
        );
        assert!(
            out.contains(r#"<h2 class="fm-band__title">Outcomes you can check</h2>"#),
            "the band heading: {out}"
        );
    }

    /// The empty band is the `practices` convention: no section markup at
    /// all, not a heading over an empty grid.
    #[test]
    fn an_empty_stats_band_renders_no_section() {
        fn app() -> Element {
            rsx! { Bands { items: vec![empty_stats_band()] } }
        }
        let out = render(app);
        assert!(
            !out.contains("fm-band--stats"),
            "an empty stats band renders nothing: {out}"
        );
        assert!(!out.contains("nav-stat"), "{out}");
    }

    /// Each review renders attributed — author and timing beside the quote —
    /// under the band's own heading.
    #[test]
    fn a_testimonials_band_renders_attributed_reviews_under_its_heading() {
        fn app() -> Element {
            rsx! { Bands { items: vec![testimonials_band()] } }
        }
        let out = render(app);
        assert!(
            out.contains(r#"class="fm-band fm-band--testimonials""#),
            "{out}"
        );
        assert!(out.contains(r#"id="clients""#), "the nav's anchor: {out}");
        assert!(
            out.contains(r"<h2>What clients say</h2>"),
            "the section's own heading: {out}"
        );
        assert!(out.contains(r#"class="fm-overline">Client words"#), "{out}");
        assert!(out.contains("They opened my matter in a day."), "{out}");
        assert!(out.contains("They read the file before we met."), "{out}");
        assert!(
            out.contains(r#"testimonial-card__name">Aries Ram"#),
            "{out}"
        );
        assert!(
            out.contains(r#"testimonial-card__detail">LLC formation"#),
            "the timing renders as the attribution detail: {out}"
        );
    }

    #[test]
    fn an_empty_testimonials_band_renders_no_section() {
        fn app() -> Element {
            rsx! { Bands { items: vec![empty_testimonials_band()] } }
        }
        let out = render(app);
        assert!(
            !out.contains("fm-band--testimonials"),
            "an empty testimonials band renders nothing: {out}"
        );
        assert!(!out.contains("testimonial-card"), "{out}");
    }

    #[test]
    fn renders_the_lead_form_after_the_contact_address() {
        let out = page_html();
        let mail = out.find("support@neonlaw.com").expect("contact address");
        let form = out.find(r#"action="/leads""#).expect("lead form");
        assert!(mail < form, "mail action stays beside the form: {out}");
        assert!(out.contains(r#"href="/privacy""#), "privacy link: {out}");
        assert!(
            out.contains(r#"href="/privacy#text-messaging-sms""#),
            "sms policy link: {out}"
        );
        assert!(
            out.contains("Attorney advertisement"),
            "advertising notice: {out}"
        );
    }

    #[test]
    fn a_project_network_renders_the_wheel_and_accessible_resource_lanes() {
        let out = page_html();
        assert!(
            out.contains(r#"id="connected-project""#),
            "network anchor: {out}"
        );
        assert!(
            out.contains(r#"src="/public/navigator-wheel.svg""#),
            "the diagram uses Navigator's own wheel: {out}"
        );
        assert!(
            out.contains(r#"aria-label="Project resources to the left of Navigator""#)
                && out.contains(r#"aria-label="Project resources to the right of Navigator""#),
            "the two resource lanes are named: {out}"
        );
        for label in [
            "Internal Slack",
            "Client portal",
            "Navigator",
            "Web API MCP CLI",
            "MCPs",
            "Court Listener",
            "Models",
            "Gemini",
            "Claude",
            "ChatGPT",
            "Grok",
            "JEV",
            "SaaS",
            "DocuSign",
            "Google Workspace",
            "Descript",
            "Highlight",
            "Linear",
            "Mercury",
            "Stripe",
        ] {
            assert!(out.contains(label), "missing diagram label {label}: {out}");
        }
    }

    #[test]
    fn a_project_network_uses_its_own_labels_and_skips_empty_tool_panels() {
        fn app() -> Element {
            rsx! {
                Bands {
                    items: vec![Band::ProjectNetwork {
                        anchor: "notation-flow".to_string(),
                        overline: "From sources to a Notation".to_string(),
                        heading: "Many conversations. One Notation.".to_string(),
                        description: None,
                        center_eyebrow: "Navigator".to_string(),
                        center_heading: "One Notation".to_string(),
                        center_detail: "Confirmed facts · selected templates · lawyer review".to_string(),
                        left_lane_label: "Information entering a Notation".to_string(),
                        right_lane_label: "Documents within a Notation".to_string(),
                        left: vec![ProjectNetworkNode {
                            label: "Email".to_string(),
                            detail: "Messages filed to the work.".to_string(),
                        }],
                        right: vec![ProjectNetworkNode {
                            label: "Estate package".to_string(),
                            detail: "Several documents in one Notation.".to_string(),
                        }],
                        mcp_tools: Vec::new(),
                        agentic_coding_tools: Vec::new(),
                        saas_tools: Vec::new(),
                    }]
                }
            }
        }

        let out = render(app);
        for label in [
            "Information entering a Notation",
            "Documents within a Notation",
            "Navigator",
            "One Notation",
            "Confirmed facts · selected templates · lawyer review",
            "Email",
            "Estate package",
        ] {
            assert!(
                out.contains(label),
                "missing notation-flow label {label}: {out}"
            );
        }
        for absent in ["fm-project-network__tool-panels", "MCPs", "Models", "SaaS"] {
            assert!(
                !out.contains(absent),
                "a source-to-Notation map has no tool panel {absent}: {out}"
            );
        }
    }

    #[test]
    fn card_bands_carry_their_anchor_so_the_nav_can_link_them() {
        // A page's own nav links `#what-we-do` and `#how-it-works`. A band
        // that renders no id turns both into no-ops that scroll nowhere.
        let out = page_html();
        assert!(out.contains(r#"id="what-we-do""#), "cards anchor: {out}");
        assert!(out.contains(r#"id="how-it-works""#), "steps anchor: {out}");
    }

    #[test]
    fn a_card_deep_links_to_the_page_that_expands_it() {
        let out = page_html();
        assert!(
            out.contains(r#"href="/business""#),
            "the card links the page that expands it: {out}"
        );
        assert!(out.contains("See the practice"), "link label: {out}");
    }

    #[test]
    fn the_call_to_action_offers_the_lead_form_and_address() {
        let out = page_html();
        assert!(out.contains("support@neonlaw.com"), "address: {out}");
        assert!(out.contains(r#"action="/leads""#), "lead form: {out}");
        assert!(!out.contains("mailto:"), "no email draft link: {out}");
    }

    #[test]
    fn a_call_to_action_keeps_the_address_copyable() {
        fn app() -> Element {
            rsx! { ContactAddress {
                email: "contact@example.com".to_string(),
            } }
        }

        let out = render(app);
        assert!(out.contains("contact@example.com"), "address: {out}");
        assert!(!out.contains("mailto:"), "no email draft link: {out}");
    }

    #[test]
    fn a_tabbed_steps_band_toggles_its_lists_without_script() {
        fn tab(label: &str, title: &str) -> StepsTab {
            StepsTab {
                label: label.to_string(),
                items: vec![Step {
                    title: title.to_string(),
                    ..Step::default()
                }],
            }
        }
        fn app() -> Element {
            let mut content = sample_page();
            content.bands = vec![Band::Steps {
                anchor: "connect".to_string(),
                overline: "MCP".to_string(),
                heading: "Connect".to_string(),
                description: None,
                on_ramp: None,
                items: Vec::new(),
                tabs: vec![
                    tab("ChatGPT", "Add a plugin"),
                    tab("Claude", "Add a connector"),
                ],
            }];
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content,
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(
            out.contains(r#"role="radiogroup" aria-label="Connect""#),
            "group: {out}"
        );
        assert!(
            out.contains(r#"name="connect-tab" id="connect-tab-0" checked"#),
            "first tab chosen: {out}"
        );
        assert!(
            out.contains(r#"for="connect-tab-1">Claude</label>"#),
            "second tab: {out}"
        );
        assert_eq!(out.matches(r#"class="fm-tabs__panel""#).count(), 2, "{out}");
        assert!(
            out.contains("Add a plugin") && out.contains("Add a connector"),
            "{out}"
        );
    }

    #[test]
    fn a_priced_step_turns_the_band_into_a_path_with_price_tags() {
        fn app() -> Element {
            let mut content = sample_page();
            content.bands = vec![Band::Steps {
                anchor: "prices".to_string(),
                overline: "2027 prices".to_string(),
                heading: "Each stage, priced".to_string(),
                description: None,
                on_ramp: None,
                tabs: Vec::new(),
                items: vec![
                    Step {
                        title: "If you agree".to_string(),
                        body: Vec::new(),
                        image: None,
                        price: Some("$500".to_string()),
                        cadence: Some("flat fee".to_string()),
                        id: Some("agree".to_string()),
                        after: Vec::new(),
                        details: vec!["Covers your agreement and the court papers.".to_string()],
                    },
                    Step {
                        title: "Final judgment".to_string(),
                        body: Vec::new(),
                        image: None,
                        price: None,
                        cadence: None,
                        id: Some("judgment".to_string()),
                        after: vec!["agree".to_string()],
                        details: Vec::new(),
                    },
                ],
            }];
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content,
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(out.contains(r#"class="stage-graph""#), "graph: {out}");
        assert!(out.contains("url(#prices-arrow)"), "edge: {out}");
        assert!(
            out.contains(r##"href="#prices-agree""##),
            "graph link: {out}"
        );
        assert!(
            out.contains(r#"<article class="fm-stage-card" id="prices-agree""#),
            "stage card: {out}"
        );
        assert!(
            out.contains(r#"<span class="fm-stage-card__amount">$500</span>"#),
            "{out}"
        );
        assert!(out.contains("flat fee"), "{out}");
        assert!(
            out.contains("Covers your agreement and the court papers."),
            "detail: {out}"
        );
        assert!(
            out.contains(r##"href="#prices-judgment""##),
            "next stage: {out}"
        );
        assert!(
            !out.contains("fm-steps"),
            "no numbered list under the graph: {out}"
        );
    }

    #[test]
    fn the_steps_band_is_an_ordered_list() {
        // "How it works" is a sequence, and a screen reader should hear it as
        // one. `<ul>` would drop the ordering the copy depends on.
        let out = page_html();
        assert!(out.contains(r#"<ol class="fm-steps""#), "ordered: {out}");
    }

    /// The on-ramp panel the spec proposes for Daybridge, as band data.
    fn sample_onramp() -> OnRamp {
        OnRamp {
            title: "The best case is the one that never gets filed.".to_string(),
            lead: vec![vec![Run::plain("We hope you never need us.")]],
            entries: vec![
                OnRampEntry {
                    label: "Work it out together".to_string(),
                    href: "/contact".to_string(),
                },
                OnRampEntry {
                    label: "If divorce happens: the agreed path".to_string(),
                    href: "#prices-agree".to_string(),
                },
            ],
            safety: "If working it out together is not safe, talk to a lawyer on your own side."
                .to_string(),
        }
    }

    /// A priced steps band — the shape Daybridge's services page authors —
    /// with the panel on or off.
    fn priced_steps_page(on_ramp: Option<OnRamp>) -> PageContent {
        let mut content = sample_page();
        content.bands = vec![Band::Steps {
            anchor: "prices".to_string(),
            overline: "2027 prices".to_string(),
            heading: "Each stage, priced".to_string(),
            description: None,
            on_ramp,
            tabs: Vec::new(),
            items: vec![
                Step {
                    title: "If you agree".to_string(),
                    body: Vec::new(),
                    image: None,
                    price: Some("$500".to_string()),
                    cadence: Some("flat fee".to_string()),
                    id: Some("agree".to_string()),
                    after: Vec::new(),
                    details: vec!["Covers your agreement and the court papers.".to_string()],
                },
                Step {
                    title: "Final judgment".to_string(),
                    body: Vec::new(),
                    image: None,
                    price: None,
                    cadence: None,
                    id: Some("judgment".to_string()),
                    after: vec!["agree".to_string()],
                    details: Vec::new(),
                },
            ],
        }];
        content
    }

    #[test]
    fn an_onramp_panel_renders_above_the_graph_when_the_band_authors_one() {
        fn app() -> Element {
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content: priced_steps_page(Some(sample_onramp())),
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(out.contains(r#"class="fm-onramp""#), "{out}");
        assert!(
            out.contains("The best case is the one that never gets filed."),
            "{out}"
        );
        assert!(out.contains(r#"href="/contact""#), "entry: {out}");
        assert!(
            out.contains(r##"href="#prices-agree""##),
            "anchored entry: {out}"
        );
        assert!(
            out.contains("talk to a lawyer on your own side"),
            "safety: {out}"
        );
    }

    #[test]
    fn a_steps_band_without_an_onramp_renders_none_of_its_markup() {
        // Vesta authors no `on_ramp`; the panel must be absent by
        // construction, not an empty shell.
        fn app() -> Element {
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content: priced_steps_page(None),
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(!out.contains("fm-onramp"), "{out}");
    }

    #[test]
    fn a_graph_bearing_steps_band_marks_itself_wide_for_the_shell() {
        // The CSS keys the widened column on this modifier class, not on the
        // page anchor, so the class is the renderer's contract with the sheet.
        fn app() -> Element {
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content: priced_steps_page(None),
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(
            out.contains("fm-band fm-band--steps fm-band--steps--wide"),
            "{out}"
        );
        // A steps band with no graph — sample_page's "How it works" — stays
        // at the ordinary column width.
        let plain = page_html();
        assert!(
            !plain.contains("fm-band--steps--wide"),
            "no graph, no widening: {plain}"
        );
    }

    #[test]
    fn a_step_without_an_id_is_an_add_on_chip_and_hangs_off_the_stage_it_names() {
        // An add-on has no graph node. It is a chip under the graph with its
        // own card, and the stage it names in `after` links to it.
        fn app() -> Element {
            let mut content = priced_steps_page(None);
            if let Some(Band::Steps { items, .. }) = content.bands.first_mut() {
                items.push(Step {
                    title: "More remote hearings".to_string(),
                    body: Vec::new(),
                    image: None,
                    price: Some("$500".to_string()),
                    cadence: Some("each".to_string()),
                    id: None,
                    after: vec!["agree".to_string()],
                    details: Vec::new(),
                });
            }
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content,
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(out.contains("Added when your case needs them"), "{out}");
        assert!(out.contains(r#"id="prices-extra-2""#), "add-on card: {out}");
        assert_eq!(
            out.matches(r##"href="#prices-extra-2""##).count(),
            2,
            "the chip and the stage's next link: {out}"
        );
        assert!(out.contains("What can come next"), "{out}");
    }

    /// The two skins put the page's `<h1>` in different places, and that is the
    /// whole point of the flag.
    ///
    /// A campaign page reads as a campaign: the title is the headline. A
    /// practice page reads as a practice: the practice name is the label and
    /// the statement is the headline, the way `/disputes` reads. One renderer
    /// serves both, so this is what keeps a change to one from silently
    /// restyling the other.
    /// Neon Law's home hero leads with "Star this Repo" where a practice
    /// brand's home leads with its voice line.
    #[test]
    fn the_neon_hero_stars_the_repository_instead_of_calling() {
        fn page(star_repo: bool) -> String {
            let content = PageContent {
                hero_lines: Vec::new(),
                hero_lead: String::new(),
                hero_lead_runs: Vec::new(),
                hero_cta: None,
                head_title: "T".to_string(),
                meta_description: "D".to_string(),
                og_description: None,
                title: "Navigator".to_string(),
                hero_mark: None,
                hero_artwork: None,
                tagline: "Tagline".to_string(),
                bands: vec![],
                skin: PageSkin::Marketing,
                lead_capture: LeadCaptureCopy::default(),
            };
            let mut dom = VirtualDom::new_with_props(
                MarketingPage,
                MarketingPageProps {
                    chrome: PublicChrome {
                        star_repo,
                        github_stars: Some(42),
                        ..chrome()
                    },
                    content,
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                    path: String::new(),
                    hero_phone: "+1 510 800 2090".to_string(),
                },
            );
            dom.rebuild_in_place();
            dioxus_ssr::render(&dom)
        }

        let neon = page(true);
        assert!(
            neon.contains("Star this Repo") && neon.contains(" 42"),
            "{neon}"
        );
        assert!(!neon.contains("home-call"), "{neon}");
        let practice = page(false);
        assert!(practice.contains("Call +1 510 800 2090"), "{practice}");
        assert!(!practice.contains("Star this Repo"), "{practice}");
    }

    #[test]
    fn the_practice_skin_leads_with_the_eyebrow_and_the_marketing_skin_with_the_title() {
        fn page(skin: PageSkin) -> String {
            let content = PageContent {
                hero_lines: Vec::new(),
                hero_lead: String::new(),
                hero_lead_runs: Vec::new(),
                hero_cta: None,
                head_title: "T".to_string(),
                meta_description: "D".to_string(),
                og_description: None,
                title: "Sample Practice".to_string(),
                hero_mark: Some(PracticeMark::Technology),
                hero_artwork: None,
                tagline: "We run the technology function for law firms.".to_string(),
                bands: vec![],
                skin,
                lead_capture: LeadCaptureCopy::default(),
            };
            let mut dom = VirtualDom::new_with_props(
                MarketingPage,
                MarketingPageProps {
                    chrome: chrome(),
                    content,
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                    path: String::new(),
                    hero_phone: String::new(),
                },
            );
            dom.rebuild_in_place();
            dioxus_ssr::render(&dom)
        }

        let practice = page(PageSkin::Practice);
        assert!(
            practice.contains("fm-page--practice"),
            "the practice skin marks the page root: {practice}"
        );
        assert!(
            practice.contains(r#"<p class="firm-eyebrow">Sample Practice</p>"#),
            "the practice name is the eyebrow: {practice}"
        );
        assert!(
            practice.contains("We run the technology function for law firms."),
            "the statement is on the page: {practice}"
        );
        assert!(
            practice.contains("firm-glow"),
            "the practice skin carries the glow the practice pages wear: {practice}"
        );
        assert!(
            practice.contains("commitment-hero"),
            "the practice skin carries the shared recurring-commitment hero: {practice}"
        );
        assert!(
            practice.contains(r#"data-practice-mark="technology""#),
            "the practice page carries the same technology mark as the product card: {practice}"
        );

        let marketing = page(PageSkin::Marketing);
        assert!(
            !marketing.contains("fm-page--practice"),
            "the marketing skin does not mark the root: {marketing}"
        );
        assert!(
            !marketing.contains("firm-eyebrow"),
            "the marketing skin renders no eyebrow: {marketing}"
        );
        assert!(
            !marketing.contains("firm-glow"),
            "the marketing skin carries no glow: {marketing}"
        );
        assert!(
            marketing.contains(r#"class="fm-hero__tagline""#),
            "the marketing skin keeps the tagline under the title: {marketing}"
        );
    }

    #[test]
    fn a_marketing_page_renders_its_title_lead_action_and_bands_without_a_badge() {
        fn app() -> Element {
            let content = PageContent {
                hero_lines: Vec::new(),
                hero_lead: "Counsel for the company, not the deal.".to_string(),
                hero_lead_runs: Vec::new(),
                hero_cta: Some(HeroCta {
                    href: "https://github.com/neon-law/navigator".to_string(),
                    label: "Star the repo".to_string(),
                }),
                head_title: "Fractional General Counsel — Neon Law".to_string(),
                meta_description: "Company counsel on a flat monthly fee.".to_string(),
                og_description: None,
                title: "Fractional General Counsel".to_string(),
                hero_mark: None,
                hero_artwork: None,
                tagline: "Work that arrives scoped.".to_string(),
                bands: vec![Band::Cta {
                    heading: "Tell us about the company.".to_string(),
                    body: Some("What you are building, and who is on the cap table.".to_string()),
                    body_runs: Vec::new(),
                    email: "support@neonlaw.com".to_string(),
                    action: None,
                }],
                skin: PageSkin::Marketing,
                lead_capture: LeadCaptureCopy::default(),
            };
            rsx! {
                MarketingPage {
                    chrome: chrome(),
                    content,
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                }
            }
        }
        let out = render(app);
        assert!(out.contains("Fractional General Counsel"), "title: {out}");
        assert!(out.contains("Work that arrives scoped."), "tagline: {out}");
        assert!(out.contains("Tell us about the company."), "cta: {out}");
        assert!(
            out.contains(r#"<p class="fm-hero__lead">Counsel for the company, not the deal.</p>"#),
            "the marketing hero renders its lead: {out}"
        );
        assert!(
            out.contains(
                r#"class="nav-btn nav-btn--primary fm-hero__cta" href="https://github.com/neon-law/navigator">Star the repo</a>"#
            ),
            "the marketing hero renders its call to action: {out}"
        );
        assert!(
            !out.contains("fm-badge"),
            "a marketing page opens on its argument, and no page carries a badge \
             now that the renderer draws no hero badge at all: {out}"
        );
    }

    /// A pricing-style Cards band maps each card's `day_rate` onto the shared
    /// `PricingCard`, the same field `/business` publishes through — one
    /// bill photo for both surfaces rather than a second drawing.
    #[test]
    fn a_pricing_style_card_carries_its_day_rate_through() {
        fn app() -> Element {
            rsx! {
                Bands {
                    items: vec![Band::Cards {
                        anchor: "plan".to_string(),
                        overline: "Personal Legal Plan".to_string(),
                        heading: "One flat annual fee".to_string(),
                        description: None,
                        items: vec![Card {
                            title: "Personal Legal Plan".to_string(),
                            chips: vec!["$365".to_string()],
                            body: vec![vec![Run::plain(
                                "That's just $1 a day — and every leap day is free.",
                            )]],
                            href: Some("mailto:contact@neonlaw.com".to_string()),
                            href_label: Some("Contact us".to_string()),
                            cadence: Some("/year".to_string()),
                            features: vec!["Tax filing and preparation".to_string()],
                            logo_href: None,
                            day_rate: Some(DayRateBadge {
                                amount: 1,
                                image_src: "/public/img/one-dollar-bill/one-dollar-bill.jpg"
                                    .to_string(),
                            }),
                        }],
                        pricing_style: true,
                    }],
                }
            }
        }
        let out = render(app);
        assert!(out.contains("pricing-card__day-rate"), "{out}");
        assert!(out.contains("one-dollar-bill.jpg"), "{out}");
        assert!(out.contains("just $1 a day"), "{out}");
    }

    /// One photograph stands alone, several are captioned, and a video names itself to every reader.
    #[test]
    fn photos_are_captioned_only_beside_another_and_a_video_is_labelled() {
        let bands = |items: Vec<Band>| dioxus_ssr::render_element(rsx! { Bands { items } });
        let photo = |alt: &str| StepImage {
            src: "/public/img/example.jpg".to_string(),
            alt: alt.to_string(),
        };
        let one = bands(vec![Band::Photos(vec![photo("A courthouse")])]);
        assert!(one.contains(r#"alt="A courthouse""#) && !one.contains("figcaption"));
        let two = bands(vec![Band::Photos(vec![
            photo("A courthouse"),
            photo("A library"),
        ])]);
        assert!(two.contains("<figcaption>A library</figcaption>"), "{two}");
        let video = bands(vec![Band::Video {
            anchor: "tour".to_string(),
            overline: String::new(),
            heading: "A tour".to_string(),
            description: None,
            label: "Synthetic tour".to_string(),
            src: "/public/tour.mp4".to_string(),
        }]);
        assert!(video.contains(r#"aria-label="Synthetic tour""#), "{video}");
    }

    /// A home that already dials from its own button shows no second call.
    #[test]
    fn a_home_hero_that_already_dials_is_not_given_a_second_call() {
        fn page(href: &str) -> String {
            let content = PageContent {
                skin: PageSkin::Home,
                title: "Sample Firm".to_string(),
                hero_cta: Some(HeroCta {
                    label: "Reach us".to_string(),
                    href: href.to_string(),
                }),
                bands: vec![Band::Cards {
                    anchor: "plan".to_string(),
                    overline: String::new(),
                    heading: "One flat fee".to_string(),
                    description: None,
                    items: vec![Card {
                        title: "Sample plan".to_string(),
                        chips: Vec::new(),
                        body: Vec::new(),
                        href: None,
                        href_label: None,
                        cadence: None,
                        features: Vec::new(),
                        logo_href: None,
                        day_rate: Some(DayRateBadge {
                            amount: 1,
                            image_src: "/public/img/one-dollar-bill/one-dollar-bill.jpg"
                                .to_string(),
                        }),
                    }],
                    pricing_style: true,
                }],
                ..PageContent::default()
            };
            let mut dom = VirtualDom::new_with_props(
                MarketingPage,
                MarketingPageProps {
                    chrome: chrome(),
                    content,
                    lead_capture: LeadCaptureContext::default(),
                    query: String::new(),
                    path: String::new(),
                    hero_phone: "+1 510 800 2090".to_string(),
                },
            );
            dom.rebuild_in_place();
            dioxus_ssr::render(&dom)
        }
        let dials = page("tel:+15108002090");
        assert!(dials.contains("fm-page--home"));
        assert!(!dials.contains("Call +1 510 800 2090"));
        assert!(page("/contact").contains("Call +1 510 800 2090"));
    }
}
